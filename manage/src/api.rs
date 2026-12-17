//! 总控 HTTP API + WebSocket 端点（移植 api.py / auth_api.py / ws.py）。
use std::sync::Arc;

use axum::extract::ws::{Message, WebSocket};
use axum::extract::{Path, Query, State, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use axum::Router;
use serde_json::{json, Value};

use crate::common::*;
use crate::db::{self, Db};
use crate::scheduler::{create_task, Scheduler};
use crate::users;
use rand::RngCore;

pub struct AppState {
    pub db: Db,
    pub sched: Arc<Scheduler>,
    pub http: reqwest::Client,
}

fn bad(msg: &str, code: u16) -> Response {
    (StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_REQUEST),
     Json(json!({"ok": false, "error": msg}))).into_response()
}

fn ok_json(v: Value) -> Response {
    Json(v).into_response()
}

// ---------------------------------------------------------------------------
// 鉴权
// ---------------------------------------------------------------------------
fn current_user(state: &AppState, headers: &HeaderMap) -> Option<Value> {
    let token = headers.get("authorization").and_then(|auth| auth.to_str().ok())
        .and_then(|auth| auth.strip_prefix("Bearer ").or_else(|| auth.strip_prefix("bearer ")))
        .or_else(|| headers.get("cookie").and_then(|cookie| cookie.to_str().ok())
            .and_then(|cookie| cookie.split(';').find_map(|item| {
                let (key, value) = item.trim().split_once('=')?;
                (key == "sjsj_token").then_some(value)
            })))?;
    let payload = verify_jwt(token)?;
    let username = payload.get("sub")?.as_str()?;
    let user = users::get_user(&state.db, username)?;
    let expired = user["expired_at"].as_i64().unwrap_or(0);
    if expired > 0 && expired < now_ts() {
        return None;
    }
    Some(user)
}

fn is_default(user: &Value) -> bool {
    user["is_default"].as_i64().unwrap_or(0) != 0
}

fn can_send_to_worker(state: &AppState, user: &Value) -> bool {
    user["username"].as_str().is_some_and(|name| users::has_active_term(&state.db, name))
}

fn worker_term_required(state: &AppState, user: &Value) -> Option<Response> {
    (!can_send_to_worker(state, user)).then(||
        bad("账号没有有效期限，不能绑定 worker 或发送指令", 403))
}

async fn api_worker_registration_key(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some(user) = current_user(&state, &headers) else { return bad("未登录", 401) };
    let username = user["username"].as_str().unwrap_or("");
    if !users::has_active_term(&state.db, username) {
        return bad("账号没有有效期限，不能注册 worker", 403);
    }
    if db::fetch_one(&state.db, "SELECT executor_id FROM executor_bindings WHERE username=?", &[&username]).is_some() {
        return bad("该 manage 账号已经绑定 worker；一个账号只能绑定一个 worker", 409);
    }
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    let key: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let hash = sha256_hex(key.as_bytes());
    let expires_at = now_ts() + 600;
    db::execute(&state.db,
        "INSERT INTO worker_registration_keys(key_hash, username, expires_at) VALUES(?,?,?)",
        &[&hash, &username, &expires_at]);
    ok_json(json!({"ok": true, "key": key, "expires_at": expires_at}))
}

fn sha256_hex(input: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(input).iter().map(|b| format!("{b:02x}")).collect()
}

fn can_access(user: &Value, owner: Option<&str>) -> bool {
    match owner {
        None => true,
        Some(o) => o == user["username"].as_str().unwrap_or("") || is_default(user),
    }
}

// ---------------------------------------------------------------------------
// 路由处理
// ---------------------------------------------------------------------------
async fn api_login(State(state): State<Arc<AppState>>, axum::Json(body): axum::Json<Value>) -> Response {
    let username = body["username"].as_str().unwrap_or("").trim().to_string();
    let password = body["password"].as_str().unwrap_or("");
    if username.is_empty() || password.is_empty() {
        return bad("用户名/密码不能为空", 400);
    }
    let Some(user) = users::authenticate(&state.db, &username, password) else {
        return bad("用户名或密码错误", 401);
    };
    let ttl = if is_default(&user) { DEFAULT_JWT_TTL_FOR_DEFAULT_USER } else { DEFAULT_JWT_TTL };
    let token = sign_jwt(&json!({"sub": username, "exp": now_ts() + ttl}));
    ok_json(json!({
        "ok": true, "token": token, "username": username,
        "is_default": is_default(&user),
        "expired_at": user["expired_at"].as_i64().unwrap_or(0),
        "token_ttl": ttl,
    }))
}

async fn api_me(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some(user) = current_user(&state, &headers) else {
        return bad("未登录", 401);
    };
    let expired_at = user["expired_at"].as_i64().unwrap_or(0);
    ok_json(json!({
        "ok": true, "username": user["username"],
        "is_default": is_default(&user), "expired_at": expired_at,
        "expired": expired_at > 0 && expired_at < now_ts(),
    }))
}

async fn api_register(State(state): State<Arc<AppState>>,
                       axum::Json(body): axum::Json<Value>) -> Response {
    let username = body["username"].as_str().unwrap_or("").trim().to_string();
    let password = body["password"].as_str().unwrap_or("").to_string();
    let confirm = body["confirm_password"].as_str().unwrap_or("");
    if password != confirm {
        return bad("两次输入的密码不一致", 400);
    }
    // 注册账号使用有限期限；default 测试账号单独永久有效。
    let expired_at = now_ts() + 7 * 86400;
    match users::create_user(&state.db, &username, &password, Some(expired_at)) {
        Ok(u) => ok_json(json!({"ok": true, "user": {
            "username": u["username"], "expired_at": u["expired_at"].as_i64().unwrap_or(0),
            "is_default": is_default(&u)}})),
        Err(e) => bad(&e, 400),
    }
}

async fn api_users_list(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some(user) = current_user(&state, &headers) else { return bad("未登录", 401) };
    if !is_default(&user) {
        return bad("仅 default 账号可操作", 403);
    }
    let rows = db::fetch_all(&state.db,
        "SELECT id, username, expired_at, is_default, created_at FROM users ORDER BY id", &[]);
    ok_json(json!({"ok": true, "users": rows}))
}

async fn api_user_create_admin(State(state): State<Arc<AppState>>, headers: HeaderMap,
                               axum::Json(body): axum::Json<Value>) -> Response {
    let Some(user) = current_user(&state, &headers) else { return bad("未登录", 401) };
    if !is_default(&user) { return bad("仅 default 账号可操作", 403); }
    let username = body["username"].as_str().unwrap_or("").trim().to_string();
    let password = body["password"].as_str().unwrap_or("").to_string();
    let expired_at = body["expired_at"].as_i64().filter(|t| *t > now_ts())
        .unwrap_or_else(|| now_ts() + 7 * 86400);
    match users::create_user(&state.db, &username, &password, Some(expired_at)) {
        Ok(created) => ok_json(json!({"ok": true, "user": {
            "username": created["username"],
            "expired_at": created["expired_at"].as_i64().unwrap_or(0),
        }})),
        Err(e) => bad(&e, 400),
    }
}

async fn api_user_expire(State(state): State<Arc<AppState>>, headers: HeaderMap,
                         Path(name): Path<String>, axum::Json(body): axum::Json<Value>) -> Response {
    let Some(user) = current_user(&state, &headers) else { return bad("未登录", 401) };
    if !is_default(&user) {
        return bad("仅 default 账号可操作", 403);
    }
    if name == DEFAULT_USERNAME {
        return bad("default 测试账号永久有效，不能设置期限", 400);
    }
    let expired_at = body["expired_at"].as_i64().unwrap_or(0);
    match users::update_expiration(&state.db, &name, expired_at) {
        Some(u) => {
            if !users::has_active_term(&state.db, &name) {
                state.sched.revoke_user(&name);
            }
            ok_json(json!({"ok": true, "user": {
                "username": u["username"], "expired_at": u["expired_at"].as_i64().unwrap_or(0),
                "is_default": is_default(&u)}}))
        }
        None => bad("用户不存在", 404),
    }
}

async fn api_executors_list(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some(user) = current_user(&state, &headers) else { return bad("未登录", 401) };
    let rows = users::list_executors_for_user(&state.db, user["username"].as_str().unwrap_or(""));
    ok_json(json!({"ok": true, "executors": rows}))
}

async fn api_status(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some(user) = current_user(&state, &headers) else { return bad("未登录", 401) };
    let mut visible = Vec::new();
    for c in state.sched.online_executors() {
        let owner = users::user_of_executor(&state.db, &c.executor_id);
        if let Some(ref o) = owner {
            if o != user["username"].as_str().unwrap_or("") && !is_default(&user) {
                continue;
            }
        }
        let accounts: Vec<i64> = c.accounts.lock().unwrap().iter().copied().collect();
        visible.push(json!({
            "executor_id": c.executor_id, "name": c.name,
            "accounts": accounts, "online_since": c.connected_at,
            "owner": owner.unwrap_or_default(),
        }));
    }
    let pending = db::fetch_one(&state.db,
        "SELECT COUNT(*) c FROM tasks WHERE status='pending'", &[])
        .and_then(|r| r["c"].as_i64()).unwrap_or(0);
    ok_json(json!({"ok": true, "executors": visible, "pending_tasks": pending}))
}

// ---------------------------------------------------------------------------
// 账号 CRUD
// ---------------------------------------------------------------------------
async fn api_accounts_list(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some(user) = current_user(&state, &headers) else { return bad("未登录", 401) };
    let sql = if is_default(&user) {
        "SELECT a.id, a.username, a.remark, a.server_id, a.owner, a.executor_id, a.enabled, a.status, \
         a.last_error, a.created_at, a.updated_at, (SELECT COUNT(*) FROM inventory_items i WHERE i.account_id=a.id) item_count \
         FROM accounts a WHERE a.external_id<>'' AND a.enabled=1 ORDER BY a.id"
    } else {
        "SELECT a.id, a.username, a.remark, a.server_id, a.owner, a.executor_id, a.enabled, a.status, \
         a.last_error, a.created_at, a.updated_at, (SELECT COUNT(*) FROM inventory_items i WHERE i.account_id=a.id) item_count \
         FROM accounts a WHERE a.owner=? AND a.external_id<>'' AND a.enabled=1 ORDER BY a.id"
    };
    let rows = if is_default(&user) {
        db::fetch_all(&state.db, sql, &[])
    } else {
        let u = user["username"].as_str().unwrap_or("").to_string();
        db::fetch_all(&state.db, sql, &[&u])
    };
    let rows = rows;
    ok_json(json!({"ok": true, "accounts": rows}))
}

async fn api_account_create(State(state): State<Arc<AppState>>, headers: HeaderMap,
                            axum::Json(_data): axum::Json<Value>) -> Response {
    let Some(user) = current_user(&state, &headers) else { return bad("未登录", 401) };
    let _ = user;
    bad("游戏账号请在 worker 本机管理页添加", 410)
}

async fn api_account_update(State(state): State<Arc<AppState>>, headers: HeaderMap,
                            Path(_id): Path<i64>, axum::Json(_data): axum::Json<Value>) -> Response {
    let Some(user) = current_user(&state, &headers) else { return bad("未登录", 401) };
    let _ = user;
    bad("游戏账号请在 worker 本机管理页修改", 410)
}

async fn api_account_delete(State(state): State<Arc<AppState>>, headers: HeaderMap,
                            Path(_id): Path<i64>) -> Response {
    let Some(user) = current_user(&state, &headers) else { return bad("未登录", 401) };
    let _ = user;
    bad("游戏账号请在 worker 本机管理页删除", 410)
}

// ---------------------------------------------------------------------------
// 任务
// ---------------------------------------------------------------------------
async fn api_task_create(State(state): State<Arc<AppState>>, headers: HeaderMap,
                         axum::Json(data): axum::Json<Value>) -> Response {
    let Some(user) = current_user(&state, &headers) else { return bad("未登录", 401) };
    if let Some(response) = worker_term_required(&state, &user) { return response; }
    let account_id = data["account_id"].as_i64().unwrap_or(0);
    let action = data["action"].as_str().unwrap_or("");
    let Some(acc) = db::fetch_one(&state.db, "SELECT * FROM accounts WHERE id=?", &[&account_id]) else {
        return bad("账号不存在", 404);
    };
    if !can_access(&user, acc["owner"].as_str()) {
        return bad("不是你的账号", 403);
    }
    if acc["enabled"].as_i64().unwrap_or(0) == 0
        || acc["executor_id"].as_str().is_none_or(|s| s.is_empty()) {
        return bad("该账号尚未绑定 worker，请先在 worker 本机添加账号并完成注册", 409);
    }
    if !all_actions().contains(&action) {
        return bad(&format!("未知动作 {action}，支持：{:?}", all_actions()), 400);
    }
    let params = data.get("params").cloned().unwrap_or(json!({}));
    let preferred = acc["executor_id"].as_str().filter(|s| !s.is_empty());
    let task_id = create_task(&state.sched, account_id, action, &params,
                              preferred, user["username"].as_str().unwrap_or("")).await;
    let task = db::fetch_one(&state.db,
        "SELECT id, account_id, action, params, status, message, executor_id, created_at \
         FROM tasks WHERE id=?", &[&task_id]);
    ok_json(json!({"ok": true, "task": task}))
}

async fn api_tasks_list(State(state): State<Arc<AppState>>, headers: HeaderMap,
                        Query(q): Query<std::collections::HashMap<String, String>>) -> Response {
    let Some(user) = current_user(&state, &headers) else { return bad("未登录", 401) };
    let mut sql = String::from(
        "SELECT t.*, a.username game_username FROM tasks t \
         LEFT JOIN accounts a ON a.id=t.account_id");
    let mut conds: Vec<String> = Vec::new();
    let mut params: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
    if let Some(aid) = q.get("account_id").and_then(|v| v.parse::<i64>().ok()).filter(|v| *v > 0) {
        conds.push("t.account_id=?".into());
        params.push(Box::new(aid));
    }
    if let Some(st) = q.get("status").filter(|s| !s.is_empty()) {
        conds.push("t.status=?".into());
        params.push(Box::new(st.clone()));
    }
    if !is_default(&user) {
        conds.push("a.owner=?".into());
        params.push(Box::new(user["username"].as_str().unwrap_or("").to_string()));
    }
    if !conds.is_empty() {
        sql.push_str(" WHERE ");
        sql.push_str(&conds.join(" AND "));
    }
    let limit: i64 = q.get("limit").and_then(|v| v.parse().ok()).unwrap_or(50).min(200);
    sql.push_str(&format!(" ORDER BY t.id DESC LIMIT {limit}"));
    let refs: Vec<&dyn rusqlite::ToSql> = params.iter().map(|p| p.as_ref()).collect();
    let rows = db::fetch_all(&state.db, &sql, &refs);
    ok_json(json!({"ok": true, "tasks": rows}))
}

async fn api_task_get(State(state): State<Arc<AppState>>, headers: HeaderMap,
                     Path(id): Path<i64>) -> Response {
    let Some(user) = current_user(&state, &headers) else { return bad("未登录", 401) };
    let Some(task) = db::fetch_one(&state.db,
        "SELECT t.*, a.username game_username, a.owner FROM tasks t \
         LEFT JOIN accounts a ON a.id=t.account_id WHERE t.id=?", &[&id]) else {
        return bad("任务不存在", 404);
    };
    if !can_access(&user, task["owner"].as_str()) {
        return bad("不是你的任务", 403);
    }
    ok_json(json!({"ok": true, "task": task}))
}

async fn api_account_login(State(state): State<Arc<AppState>>, headers: HeaderMap,
                           Path(id): Path<i64>, axum::Json(body): axum::Json<Value>) -> Response {
    let Some(user) = current_user(&state, &headers) else { return bad("未登录", 401) };
    if let Some(response) = worker_term_required(&state, &user) { return response; }
    let Some(acc) = db::fetch_one(&state.db, "SELECT * FROM accounts WHERE id=?", &[&id]) else {
        return bad("账号不存在", 404);
    };
    if !can_access(&user, acc["owner"].as_str()) {
        return bad("不是你的账号", 403);
    }
    if acc["enabled"].as_i64().unwrap_or(0) == 0
        || acc["executor_id"].as_str().is_none_or(|s| s.is_empty()) {
        return bad("该账号尚未绑定 worker，请先在 worker 本机添加账号并完成注册", 409);
    }
    let mut params = json!({});
    if let Some(c) = body.get("captcha") {
        params["captcha"] = c.clone();
    }
    let preferred = acc["executor_id"].as_str().filter(|s| !s.is_empty());
    let task_id = create_task(&state.sched, id, "login", &params, preferred,
                              user["username"].as_str().unwrap_or("")).await;
    let task = db::fetch_one(&state.db, "SELECT id, status FROM tasks WHERE id=?", &[&task_id]);
    ok_json(json!({"ok": true, "task": task}))
}

// ---------------------------------------------------------------------------
// Web 数据查询 API（背包明细 / 操作日志，供 web 管理平台拉取）
// ---------------------------------------------------------------------------
async fn api_inventory(State(state): State<Arc<AppState>>, headers: HeaderMap,
                       Query(q): Query<std::collections::HashMap<String, String>>) -> Response {
    let Some(user) = current_user(&state, &headers) else { return bad("未登录", 401) };
    let Some(account_id) = q.get("account_id").and_then(|v| v.parse::<i64>().ok()) else {
        return bad("缺少 account_id", 400);
    };
    // 归属校验
    let Some(acc) = db::fetch_one(&state.db, "SELECT owner FROM accounts WHERE id=?", &[&account_id]) else {
        return bad("账号不存在", 404);
    };
    if !can_access(&user, acc["owner"].as_str()) {
        return bad("不是你的账号", 403);
    }
    let items = db::fetch_all(&state.db,
        "SELECT i.account_id, i.spec_id, i.item_id, i.name, i.res_id, i.category, \
         i.num, i.index_slot, i.quality, i.extra, i.updated_at \
         FROM inventory_items i WHERE i.account_id=? ORDER BY i.category, i.index_slot, i.id",
        &[&account_id]);
    ok_json(json!({"ok": true, "items": items}))
}

async fn api_logs(State(state): State<Arc<AppState>>, headers: HeaderMap,
                  Query(q): Query<std::collections::HashMap<String, String>>) -> Response {
    let Some(user) = current_user(&state, &headers) else { return bad("未登录", 401) };
    let mut conds: Vec<String> = Vec::new();
    let mut params: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
    if let Some(aid) = q.get("account_id").and_then(|v| v.parse::<i64>().ok()).filter(|v| *v > 0) {
        conds.push("account_id=?".into());
        params.push(Box::new(aid));
    }
    if let Some(lv) = q.get("level").filter(|s| !s.is_empty()) {
        conds.push("level=?".into());
        params.push(Box::new(lv.clone()));
    }
    if !is_default(&user) {
        conds.push("username IN (SELECT username FROM accounts WHERE owner=?)".into());
        params.push(Box::new(user["username"].as_str().unwrap_or("").to_string()));
    }
    let limit: i64 = q.get("limit").and_then(|v| v.parse().ok()).unwrap_or(300).min(500);
    let sql = if conds.is_empty() {
        format!("SELECT * FROM op_logs ORDER BY id DESC LIMIT {limit}")
    } else {
        format!("SELECT * FROM op_logs WHERE {} ORDER BY id DESC LIMIT {limit}", conds.join(" AND "))
    };
    let refs: Vec<&dyn rusqlite::ToSql> = params.iter().map(|p| p.as_ref()).collect();
    let logs = db::fetch_all(&state.db, &sql, &refs);
    ok_json(json!({"ok": true, "logs": logs}))
}

// ---------------------------------------------------------------------------
// WebSocket：执行者接入
// ---------------------------------------------------------------------------
async fn ws_endpoint(State(state): State<Arc<AppState>>, ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(move |socket| handle_ws(state, socket))
}

async fn handle_ws(state: Arc<AppState>, socket: WebSocket) {
    let (mut sink, mut stream) = socket.split();
    use futures_util::{SinkExt, StreamExt};

    // 第一条消息必须是 register
    let Some(Ok(Message::Text(first))) = stream.next().await else { return };
    let Ok(msg) = serde_json::from_str::<Value>(&first) else { return };
    if msg["type"].as_str() != Some(MSG_REGISTER) {
        let _ = sink.send(Message::Text(json!({
            "type": "error", "message": "先发送 register"}).to_string().into())).await;
        return;
    }
    let executor_id = msg["executor_id"].as_str().unwrap_or("").to_string();
    let name = msg["name"].as_str().unwrap_or("").to_string();
    if executor_id.is_empty() {
        return;
    }
    let worker_token = if let Some(key) = msg["registration_key"].as_str().filter(|s| !s.is_empty()) {
        let key_hash = sha256_hex(key.as_bytes());
        let Some(reg) = db::fetch_one(&state.db,
            "SELECT username FROM worker_registration_keys WHERE key_hash=? AND used_at IS NULL AND expires_at>?",
            &[&key_hash, &now_ts()]) else {
                let _ = sink.send(Message::Text(json!({"type":"error","message":"注册密钥无效或已过期"}).to_string().into())).await;
                return;
            };
        let username = reg["username"].as_str().unwrap_or("").to_string();
        if !users::has_active_term(&state.db, &username) {
            let _ = sink.send(Message::Text(json!({"type":"error","message":"manage 账号已过期"}).to_string().into())).await;
            return;
        }
        if db::fetch_one(&state.db,
            "SELECT executor_id FROM executor_bindings WHERE username=? OR executor_id=?",
            &[&username, &executor_id]).is_some() {
            let _ = sink.send(Message::Text(json!({"type":"error","message":"manage 账号或 worker 已经完成绑定"}).to_string().into())).await;
            return;
        }
        let mut bytes = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut bytes);
        let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let token_hash = sha256_hex(token.as_bytes());
        let registered = (|| -> Result<(), ()> {
            let conn = state.db.lock().unwrap();
            let tx = conn.unchecked_transaction().map_err(|_| ())?;
            let consumed = tx.execute("UPDATE worker_registration_keys SET used_at=? WHERE key_hash=? AND used_at IS NULL AND expires_at>?",
                rusqlite::params![now_ts(), key_hash, now_ts()]).map_err(|_| ())?;
            if consumed != 1 { return Err(()); }
            tx.execute("INSERT INTO executor_bindings(executor_id,username,token_hash) VALUES(?,?,?)",
                rusqlite::params![executor_id, username, token_hash]).map_err(|_| ())?;
            tx.commit().map_err(|_| ())
        })();
        if registered.is_err() {
            let _ = sink.send(Message::Text(json!({"type":"error","message":"注册密钥已使用，或 worker ID 冲突"}).to_string().into())).await;
            return;
        }
        Some(token)
    } else {
        let token = msg["token"].as_str().unwrap_or("");
        let token_hash = sha256_hex(token.as_bytes());
        let binding = db::fetch_one(&state.db,
            "SELECT username FROM executor_bindings WHERE executor_id=? AND token_hash=?",
            &[&executor_id, &token_hash]);
        if token.is_empty() || binding.as_ref().is_none_or(|b| !users::has_active_term(&state.db, b["username"].as_str().unwrap_or(""))) {
            log::warn!("拒绝未授权或账号已过期的 worker {executor_id}");
            let _ = sink.send(Message::Text(json!({"type":"error","message":"unauthorized"}).to_string().into())).await;
            return;
        }
        None
    };
    // 出站通道：调度器 → WS
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
    state.sched.register(tx, &executor_id, &name);
    let mut registered = json!({"type": MSG_REGISTERED, "executor_id": executor_id});
    if let Some(token) = worker_token { registered["token"] = json!(token); }
    let _ = sink.send(Message::Text(registered.to_string().into())).await;

    // 合并：收消息 + 发消息
    let sched = state.sched.clone();
    let eid = executor_id.clone();
    loop {
        tokio::select! {
            out = rx.recv() => {
                match out {
                    Some(v) => {
                        if sink.send(Message::Text(v.to_string().into())).await.is_err() {
                            break;
                        }
                    }
                    None => break,
                }
            }
            inc = stream.next() => {
                match inc {
                    Some(Ok(Message::Text(text))) => {
                        if let Ok(v) = serde_json::from_str::<Value>(&text) {
                            sched.handle_message(&eid, &v);
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Ok(_)) => {}
                    Some(Err(_)) => break,
                }
            }
        }
    }
    state.sched.unregister(&executor_id);
}

// ---------------------------------------------------------------------------
// Router / 启动
// ---------------------------------------------------------------------------
pub async fn run_server() {
    let db = db::connect();
    db::init_db(&db);
    users::ensure_default_user(&db);
    let state = Arc::new(AppState {
        db: db.clone(),
        sched: Scheduler::new(db),
        http: reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(20)).build().unwrap(),
    });
    // 后台循环
    tokio::spawn(state.sched.clone().background_loop());

    let api = Router::new()
        .route("/ws", get(ws_endpoint))
        .route("/api/auth/login", post(api_login))
        .route("/api/auth/me", get(api_me))
        .route("/api/auth/register", post(api_register))
        .route("/api/users", get(api_users_list).post(api_user_create_admin))
        .route("/api/users/{name}/expire", post(api_user_expire))
        .route("/api/executors", get(api_executors_list))
        .route("/api/workers/registration-key", post(api_worker_registration_key))
        .route("/api/status", get(api_status))
        .route("/api/accounts", get(api_accounts_list).post(api_account_create))
        .route("/api/accounts/{id}", post(api_account_update).delete(api_account_delete))
        .route("/api/accounts/{id}/login", post(api_account_login))
        .route("/api/tasks", get(api_tasks_list).post(api_task_create))
        .route("/api/tasks/{id}", get(api_task_get))
        .route("/api/inventory", get(api_inventory))
        .route("/api/logs", get(api_logs))
        .with_state(state.clone());
    let app = api.merge(crate::frontend::router(state.clone()));

    let host = master_host();
    let port = master_port();
    let listener = tokio::net::TcpListener::bind((host.as_str(), port)).await.unwrap();
    log::info!("总控服务就绪 http://{host}:{port} (HTTP + WS /ws)");
    if host != "127.0.0.1" && host != "localhost" && host != "::1" {
        log::warn!("总控监听 {host}（非本机）：WS 令牌为明文传输，远程部署必须置于 TLS 反向代理之后（wss）");
    }
    let _ = axum::serve(listener, app).await;
}
