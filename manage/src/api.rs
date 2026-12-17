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

async fn api_executors_bind(State(state): State<Arc<AppState>>, headers: HeaderMap,
                            axum::Json(body): axum::Json<Value>) -> Response {
    let Some(user) = current_user(&state, &headers) else { return bad("未登录", 401) };
    if let Some(response) = worker_term_required(&state, &user) { return response; }
    let eid = body["executor_id"].as_str().unwrap_or("").trim();
    if eid.is_empty() {
        return bad("executor_id 不能为空", 400);
    }
    match users::bind_executor(&state.db, user["username"].as_str().unwrap_or(""), eid) {
        Ok(()) => ok_json(json!({"ok": true, "executor_id": eid,
                                  "username": user["username"]})),
        Err(e) => bad(&e, 400),
    }
}

async fn api_executors_unbind(State(state): State<Arc<AppState>>, headers: HeaderMap,
                              Path(eid): Path<String>) -> Response {
    let Some(user) = current_user(&state, &headers) else { return bad("未登录", 401) };
    users::unbind_executor(&state.db, user["username"].as_str().unwrap_or(""), &eid);
    ok_json(json!({"ok": true, "executor_id": eid}))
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
        "SELECT a.*, (SELECT COUNT(*) FROM inventory_items i WHERE i.account_id=a.id) item_count \
         FROM accounts a ORDER BY a.id"
    } else {
        "SELECT a.*, (SELECT COUNT(*) FROM inventory_items i WHERE i.account_id=a.id) item_count \
         FROM accounts a WHERE a.owner=? ORDER BY a.id"
    };
    let rows = if is_default(&user) {
        db::fetch_all(&state.db, sql, &[])
    } else {
        let u = user["username"].as_str().unwrap_or("").to_string();
        db::fetch_all(&state.db, sql, &[&u])
    };
    let rows: Vec<Value> = rows.into_iter().map(|mut r| {
        r.as_object_mut().map(|o| o.remove("gameser_token"));
        r
    }).collect();
    ok_json(json!({"ok": true, "accounts": rows}))
}

async fn api_account_create(State(state): State<Arc<AppState>>, headers: HeaderMap,
                            axum::Json(data): axum::Json<Value>) -> Response {
    let Some(user) = current_user(&state, &headers) else { return bad("未登录", 401) };
    if !can_send_to_worker(&state, &user)
        && (data["password"].as_str().is_some_and(|p| !p.is_empty())
            || data["executor_id"].as_str().is_some_and(|id| !id.is_empty())) {
        return bad("账号没有有效期限，不能向 worker 下发凭据或绑定执行者", 403);
    }
    let username = data["username"].as_str().unwrap_or("").trim().to_string();
    if username.is_empty() {
        return bad("游戏账号不能为空", 400);
    }
    let owner = user["username"].as_str().unwrap_or("").to_string();
    if db::fetch_one(&state.db, "SELECT id FROM accounts WHERE username=? AND owner=?",
                     &[&username, &owner]).is_some() {
        return bad("该用户下已有此游戏账号", 400);
    }
    let remark = data["remark"].as_str().unwrap_or("").to_string();
    let server_id = data["server_id"].as_i64().unwrap_or(1);
    let executor_id = data["executor_id"].as_str().unwrap_or("").to_string();
    db::execute(&state.db,
        "INSERT INTO accounts(username, remark, server_id, owner, executor_id) VALUES(?,?,?,?,?)",
        &[&username, &remark, &server_id, &owner, &executor_id]);
    let account_id = db::fetch_one(&state.db, "SELECT id FROM accounts WHERE username=? AND owner=?",
                                    &[&username, &owner])
        .and_then(|r| r["id"].as_i64()).unwrap_or(0);
    if let Some(password) = data["password"].as_str().filter(|p| !p.is_empty()) {
        state.sched.account_passwords.lock().unwrap().insert(account_id, password.to_string());
        state.sched.push_account_config(account_id, &username, Some(password),
                                        Some(&owner), Some(&executor_id), false);
    }
    db::add_log(&state.db, None, Some(&username), "account", "success",
                &format!("添加游戏账号（{owner}）"));
    ok_json(json!({"ok": true}))
}

async fn api_account_update(State(state): State<Arc<AppState>>, headers: HeaderMap,
                            Path(id): Path<i64>, axum::Json(data): axum::Json<Value>) -> Response {
    let Some(user) = current_user(&state, &headers) else { return bad("未登录", 401) };
    let Some(acc) = db::fetch_one(&state.db, "SELECT * FROM accounts WHERE id=?", &[&id]) else {
        return bad("账号不存在", 404);
    };
    if !can_access(&user, acc["owner"].as_str()) {
        return bad("不是你的账号", 403);
    }
    if !can_send_to_worker(&state, &user)
        && (data["password"].as_str().is_some_and(|p| !p.is_empty())
            || data["executor_id"].as_str().is_some_and(|id| !id.is_empty())) {
        return bad("账号没有有效期限，不能向 worker 下发凭据或绑定执行者", 403);
    }
    let mut sets: Vec<String> = Vec::new();
    let mut params: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
    let mut push = |sets: &mut Vec<String>, params: &mut Vec<Box<dyn rusqlite::ToSql>>,
                    key: &str, val: Box<dyn rusqlite::ToSql>| {
        sets.push(format!("{key}=?"));
        params.push(val);
    };
    if let Some(r) = data.get("remark").and_then(|v| v.as_str()) {
        push(&mut sets, &mut params, "remark", Box::new(r.to_string()));
    }
    if let Some(sid) = data.get("server_id").and_then(|v| v.as_i64()) {
        push(&mut sets, &mut params, "server_id", Box::new(sid));
        db::execute(&state.db, "UPDATE accounts SET gameser_token=NULL WHERE id=?", &[&id]);
    }
    if let Some(e) = data.get("executor_id").and_then(|v| v.as_str()) {
        push(&mut sets, &mut params, "executor_id", Box::new(e.to_string()));
    }
    if let Some(pwd) = data["password"].as_str().filter(|p| !p.is_empty()) {
        state.sched.account_passwords.lock().unwrap().insert(id, pwd.to_string());
        state.sched.push_account_config(id, acc["username"].as_str().unwrap_or(""),
                                        Some(pwd), user["username"].as_str(),
                                        data["executor_id"].as_str()
                                            .or_else(|| acc["executor_id"].as_str())
                                            .filter(|s| !s.is_empty()), false);
    }
    if let Some(en) = data.get("enabled").and_then(|v| v.as_bool()) {
        push(&mut sets, &mut params, "enabled", Box::new(if en { 1i64 } else { 0i64 }));
    }
    if !sets.is_empty() {
        sets.push("updated_at=datetime('now','localtime')".into());
        let sql = format!("UPDATE accounts SET {} WHERE id={}", sets.join(","), id);
        let refs: Vec<&dyn rusqlite::ToSql> = params.iter().map(|p| p.as_ref()).collect();
        db::execute(&state.db, &sql, &refs);
    }
    ok_json(json!({"ok": true}))
}

async fn api_account_delete(State(state): State<Arc<AppState>>, headers: HeaderMap,
                            Path(id): Path<i64>) -> Response {
    let Some(user) = current_user(&state, &headers) else { return bad("未登录", 401) };
    let Some(acc) = db::fetch_one(&state.db,
        "SELECT username, owner, executor_id FROM accounts WHERE id=?", &[&id]) else {
        return bad("账号不存在", 404);
    };
    if !can_access(&user, acc["owner"].as_str()) {
        return bad("不是你的账号", 403);
    }
    db::execute(&state.db, "DELETE FROM accounts WHERE id=?", &[&id]);
    db::execute(&state.db, "DELETE FROM inventory_items WHERE account_id=?", &[&id]);
    db::execute(&state.db, "DELETE FROM tasks WHERE account_id=?", &[&id]);
    state.sched.account_passwords.lock().unwrap().remove(&id);
    state.sched.push_account_config(id, acc["username"].as_str().unwrap_or(""), None,
                                    user["username"].as_str(),
                                    acc["executor_id"].as_str().filter(|s| !s.is_empty()), true);
    db::add_log(&state.db, None, acc["username"].as_str(), "account", "info", "删除账号及关联数据");
    ok_json(json!({"ok": true}))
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
    let sent_token = msg["token"].as_str().unwrap_or("");
    if !const_eq(sent_token, &worker_token()) {
        log::warn!("拒绝未授权执行者连接（token 缺失/错误）");
        let _ = sink.send(Message::Text(json!({
            "type": "error", "message": "unauthorized"}).to_string().into())).await;
        return;
    }
    let executor_id = msg["executor_id"].as_str().unwrap_or("").to_string();
    let name = msg["name"].as_str().unwrap_or("").to_string();
    if executor_id.is_empty() {
        return;
    }
    // 出站通道：调度器 → WS
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
    state.sched.register(tx, &executor_id, &name);
    let _ = sink.send(Message::Text(json!({
        "type": MSG_REGISTERED, "executor_id": executor_id}).to_string().into())).await;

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

fn const_eq(a: &str, b: &str) -> bool {
    a.as_bytes().len() == b.as_bytes().len()
        && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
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
        .route("/api/executors/bind", post(api_executors_bind))
        .route("/api/executors/{eid}/unbind", post(api_executors_unbind))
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
