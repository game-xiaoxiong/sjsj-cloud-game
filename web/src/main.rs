//! Web 管理平台主服务：页面渲染（数据全部来自 manage HTTP API）+ API 转发。
//! 独立项目：不依赖 manage/worker 代码，仅通过 HTTP API 对接。
use std::collections::HashMap;
use std::sync::Mutex;

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get as route_get, post as route_post};
use axum::{Json, Router};
use minijinja::{context, Environment};
use serde_json::{json, Value};

mod common;

// ---------------------------------------------------------------------------
// 模板与静态资源（编译期内嵌：单二进制部署零文件依赖）
// ---------------------------------------------------------------------------
macro_rules! tpl { ($f:expr) => { include_str!(concat!("../assets/templates/", $f)) } }

fn templates() -> Environment<'static> {
    let mut env = Environment::new();
    env.add_template("base.html", tpl!("base.html")).unwrap();
    env.add_template("login.html", tpl!("login.html")).unwrap();
    env.add_template("console.html", tpl!("console.html")).unwrap();
    env.add_template("accounts.html", tpl!("accounts.html")).unwrap();
    env.add_template("inventory.html", tpl!("inventory.html")).unwrap();
    env.add_template("soulcatch.html", tpl!("soulcatch.html")).unwrap();
    env.add_template("star.html", tpl!("star.html")).unwrap();
    env.add_template("logs.html", tpl!("logs.html")).unwrap();
    env
}

static STYLE_CSS: &str = include_str!("../assets/static/style.css");
static APP_JS: &str = include_str!("../assets/static/app.js");

#[cfg(test)]
mod kingdom_tests {
    use super::*;
    #[test]
    fn console_renders_background_maintenance_controls() {
        let env = templates();
        let html = env.get_template("console.html").unwrap().render(context! {
            accounts => json!([]), executors => json!([]), soul_options => json!([]),
        }).unwrap();
        assert!(html.contains("停止维护"));
        assert!(html.contains("120次保底"));
        assert!(html.contains("关闭页面后仍由 worker 继续运行"));
    }
}

#[derive(Clone)]
pub struct WebState {
    pub http: reqwest::Client,
}

// ---------------------------------------------------------------------------
// 请求上下文：cookie + manage 地址
// ---------------------------------------------------------------------------
fn cookie(headers: &HeaderMap, name: &str) -> String {
    for v in headers.get_all("cookie") {
        if let Ok(s) = v.to_str() {
            for kv in s.split(';') {
                if let Some((k, v)) = kv.trim().split_once('=') {
                    if k == name {
                        return v.to_string();
                    }
                }
            }
        }
    }
    String::new()
}

fn manage_base(headers: &HeaderMap) -> String {
    let m = cookie(headers, "sjsj_manage");
    if m.is_empty() { common::master_base_url() } else { m.trim_end_matches('/').to_string() }
}

fn check_auth(headers: &HeaderMap) -> bool {
    common::verify_jwt(&cookie(headers, "sjsj_token")).is_some()
}

fn render(name: &str, ctx: minijinja::Value) -> Response {
    let env = templates();
    match env.get_template(name).and_then(|t| t.render(ctx)) {
        Ok(html) => Html(html).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, format!("模板渲染失败: {e}")).into_response(),
    }
}

// ---------------------------------------------------------------------------
// manage API 客户端（页面渲染数据 + 转发共用）
// ---------------------------------------------------------------------------
async fn api_get(state: &WebState, headers: &HeaderMap, path: &str) -> Value {
    let token = cookie(headers, "sjsj_token");
    let url = format!("{}{}", manage_base(headers), path);
    let mut req = state.http.get(&url);
    if !token.is_empty() {
        req = req.bearer_auth(token);
    }
    match req.send().await {
        Ok(r) => r.json::<Value>().await.unwrap_or(json!({"ok": false, "error": "总控响应异常"})),
        Err(e) => json!({"ok": false, "error": format!("无法连接总控服务: {e}")}),
    }
}

async fn api_call(state: &WebState, headers: &HeaderMap, method: &str,
                  path: &str, body: Option<Value>) -> Response {
    let token = cookie(headers, "sjsj_token");
    let url = format!("{}{}", manage_base(headers), path);
    let mut req = state.http.request(
        reqwest::Method::from_bytes(method.as_bytes()).unwrap(), &url);
    if !token.is_empty() {
        req = req.bearer_auth(token);
    }
    if let Some(b) = body {
        req = req.json(&b);
    }
    match req.send().await {
        Ok(r) => {
            let status = StatusCode::from_u16(r.status().as_u16()).unwrap_or(StatusCode::OK);
            match r.json::<Value>().await {
                Ok(v) => (status, Json(v)).into_response(),
                Err(_) => (status, Json(json!({"ok": false, "error": "总控响应异常"}))).into_response(),
            }
        }
        Err(e) => (StatusCode::BAD_GATEWAY,
                   Json(json!({"ok": false, "error": format!("无法连接总控服务: {e}")}))).into_response(),
    }
}

// ---------------------------------------------------------------------------
// 本地静态数据（武魂表 / 服务器列表缓存）
// ---------------------------------------------------------------------------
fn catch_souls() -> Vec<Value> {
    let path = common::data_dir().join("catch_souls.json");
    std::fs::read_to_string(path).ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default()
}

fn server_list() -> Vec<Value> {
    let path = common::data_dir().join("servers.json");
    std::fs::read_to_string(path).ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.get("game").and_then(|g| g.as_array().cloned()))
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// 页面（数据全部来自 manage API）
// ---------------------------------------------------------------------------
fn page_login(headers: &HeaderMap) -> Response {
    if !cookie(headers, "sjsj_token").is_empty() {
        return Redirect::to("/").into_response();
    }
    render("login.html", context! {
        default_manage => common::master_base_url(),
        nav => "login",
        title => "登录",
    })
}

fn page_console() -> Response {
    let soul_options: Vec<Value> = catch_souls().iter().map(|s| json!({
        "value": s["soul_id"],
        "label": format!("{} - {}", s["soul_id"].as_i64().unwrap_or(0),
                         s["name"].as_str().unwrap_or(""))
            + if s["out_of_print"].as_bool().unwrap_or(false) { "（绝版）" } else { "" },
    })).collect();
    render("console.html", context! {
        soul_options => soul_options,
        nav => "console",
        title => "任务控制台",
    })
}

async fn page_accounts(state: &WebState, headers: &HeaderMap) -> Response {
    let r = api_get(state, headers, "/api/accounts").await;
    let accounts = r.get("accounts").cloned().unwrap_or(json!([]));
    render("accounts.html", context! {
        accounts => accounts,
        servers => server_list(),
        nav => "accounts",
        title => "账号管理",
    })
}

/// 图标内存缓存：res_id -> (name, quality)（inventory 页面填充，icon 路由使用）
static ICONS: Mutex<Option<HashMap<i64, (String, i64)>>> = Mutex::new(None);

async fn page_inventory(state: &WebState, headers: &HeaderMap, account_id: Option<i64>) -> Response {
    let accounts_r = api_get(state, headers, "/api/accounts").await;
    let accounts = accounts_r.get("accounts").cloned().unwrap_or(json!([]));
    let mut items: Vec<Value> = Vec::new();
    if let Some(aid) = account_id {
        let r = api_get(state, headers, &format!("/api/inventory?account_id={aid}")).await;
        if let Some(arr) = r.get("items").and_then(|v| v.as_array()).cloned() {
            {
                let mut icons = ICONS.lock().unwrap();
                let m = icons.get_or_insert_with(HashMap::new);
                for it in &arr {
                    if let (Some(rid), name) =
                        (it["res_id"].as_i64(), it["name"].as_str().unwrap_or(""))
                    {
                        m.entry(rid).or_insert_with(|| (
                            name.to_string(), it["quality"].as_i64().unwrap_or(0)));
                    }
                }
            }
            items = arr;
        }
    }
    render("inventory.html", context! {
        accounts => accounts,
        items => items,
        selected => account_id.unwrap_or(0),
        nav => "inventory",
        title => "背包材料",
    })
}

async fn page_soulcatch(state: &WebState, headers: &HeaderMap) -> Response {
    let r = api_get(state, headers, "/api/accounts").await;
    let accounts = r.get("accounts").cloned().unwrap_or(json!([]));
    let soul_options: Vec<Value> = catch_souls().iter().map(|s| json!({
        "value": s["soul_id"],
        "label": format!("{} - {} [{}]", s["soul_id"].as_i64().unwrap_or(0),
                         s["name"].as_str().unwrap_or(""), s["scene"].as_str().unwrap_or(""))
            + if s["out_of_print"].as_bool().unwrap_or(false) { "（已绝版）" } else { "" },
    })).collect();
    render("soulcatch.html", context! {
        accounts => accounts,
        soul_options => soul_options,
        nav => "soulcatch",
        title => "魂器捕捉",
    })
}

async fn page_star(state: &WebState, headers: &HeaderMap) -> Response {
    let r = api_get(state, headers, "/api/accounts").await;
    let accounts = r.get("accounts").cloned().unwrap_or(json!([]));
    render("star.html", context! {
        accounts => accounts,
        nav => "star",
        title => "星魂石",
    })
}

async fn page_logs(state: &WebState, headers: &HeaderMap, q: &HashMap<String, String>) -> Response {
    let accounts_r = api_get(state, headers, "/api/accounts").await;
    let accounts = accounts_r.get("accounts").cloned().unwrap_or(json!([]));
    let mut path = String::from("/api/logs?limit=300");
    if let Some(aid) = q.get("account_id").filter(|s| !s.is_empty()) {
        path.push_str(&format!("&account_id={aid}"));
    }
    if let Some(lv) = q.get("level").filter(|s| !s.is_empty()) {
        path.push_str(&format!("&level={lv}"));
    }
    let logs_r = api_get(state, headers, &path).await;
    let logs = logs_r.get("logs").cloned().unwrap_or(json!([]));
    // logs.html 使用 request.query_params.get('account_id')
    let mut qp = serde_json::Map::new();
    for k in ["account_id", "level"] {
        if let Some(v) = q.get(k) {
            qp.insert(k.into(), json!(v));
        }
    }
    let request_obj = json!({"query_params": qp});
    render("logs.html", context! {
        logs => logs,
        accounts => accounts,
        request => request_obj,
        nav => "logs",
        title => "操作日志",
    })
}

// ---------------------------------------------------------------------------
// Web 端登录 API
// ---------------------------------------------------------------------------
async fn api_web_login(axum::Json(data): axum::Json<Value>) -> Response {
    let manage = {
        let m = data["manage_base"].as_str().unwrap_or("").trim().trim_end_matches('/');
        if m.is_empty() { common::master_base_url() } else { m.to_string() }
    };
    if !manage.starts_with("http://") && !manage.starts_with("https://") {
        return (StatusCode::BAD_REQUEST,
                Json(json!({"ok": false, "error": "manage 地址需以 http:// 或 https:// 开头"}))).into_response();
    }
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15)).build().unwrap();
    match client.post(format!("{manage}/api/auth/login"))
        .json(&json!({
            "username": data["username"].as_str().unwrap_or(""),
            "password": data["password"].as_str().unwrap_or(""),
        })).send().await
    {
        Ok(r) => {
            let j: Value = r.json().await.unwrap_or(json!({"ok": false}));
            if !j["ok"].as_bool().unwrap_or(false) {
                return (StatusCode::UNAUTHORIZED, Json(j)).into_response();
            }
            let token = j["token"].as_str().unwrap_or("").to_string();
            let mut resp = Json(json!({
                "ok": true, "username": j["username"], "is_default": j["is_default"],
                "expired_at": j["expired_at"].as_i64().unwrap_or(0),
            })).into_response();
            let h = resp.headers_mut();
            h.insert("set-cookie",
                format!("sjsj_token={token}; HttpOnly; SameSite=Lax; Path=/").parse().unwrap());
            h.insert("set-cookie",
                format!("sjsj_manage={manage}; SameSite=Lax; Path=/").parse().unwrap());
            resp
        }
        Err(e) => (StatusCode::BAD_GATEWAY,
                   Json(json!({"ok": false, "error": format!("无法连接 manage 服务: {e}")}))).into_response(),
    }
}

async fn api_web_me(state: State<WebState>, headers: HeaderMap) -> Response {
    // State 在首位；其余提取器顺序不限
    let token = cookie(&headers, "sjsj_token");
    let Some(payload) = common::verify_jwt(&token) else {
        return (StatusCode::UNAUTHORIZED, Json(json!({"ok": false, "error": "未登录或已过期"}))).into_response();
    };
    let username = payload["sub"].as_str().unwrap_or("").to_string();
    let r = api_get(&state, &headers, "/api/auth/me").await;
    (StatusCode::OK, Json(json!({
        "ok": true, "username": username,
        "is_default": r["is_default"].as_bool().unwrap_or(false),
        "expired_at": r["expired_at"].as_i64().unwrap_or(0),
        "manage_base": cookie(&headers, "sjsj_manage"),
    }))).into_response()
}

async fn api_web_logout() -> Response {
    let mut resp = Json(json!({"ok": true})).into_response();
    let h = resp.headers_mut();
    h.insert("set-cookie", "sjsj_token=; HttpOnly; Max-Age=0; Path=/".parse().unwrap());
    h.insert("set-cookie", "sjsj_manage=; Max-Age=0; Path=/".parse().unwrap());
    resp
}

// ---------------------------------------------------------------------------
// 转发 API（任务提交 / 账号写操作 / 用户管理）
// ---------------------------------------------------------------------------
async fn api_soulcatch(state: State<WebState>, headers: HeaderMap, Path(id): Path<i64>,
                       axum::Json(data): axum::Json<Value>) -> Response {
    if !check_auth(&headers) {
        return Redirect::to("/login").into_response();
    }
    let soul_id = data["soul_id"].as_i64().unwrap_or(0);
    let catch_type = data["catch_type"].as_i64().unwrap_or(3);
    let count = data["count"].as_i64().unwrap_or(4);
    let interval = data["interval"].as_f64().unwrap_or(1.5);
    if ![1, 3].contains(&catch_type) {
        return (StatusCode::BAD_REQUEST, Json(json!({"ok": false, "error": "catchType 仅支持 1/3"}))).into_response();
    }
    if !(0..=20).contains(&count) || interval < 0.3 {
        return (StatusCode::BAD_REQUEST, Json(json!({"ok": false, "error": "轮数 0~20（0=直到灵力耗尽），间隔至少 0.3 秒"}))).into_response();
    }
    api_call(&state, &headers, "POST", "/api/tasks", Some(json!({
        "account_id": id, "action": "soulcatch",
        "params": {"soul_id": soul_id, "catch_type": catch_type,
                    "count": count, "interval": interval},
    }))).await
}

async fn api_quiz(state: State<WebState>, headers: HeaderMap, Path(id): Path<i64>,
                  axum::Json(data): axum::Json<Value>) -> Response {
    if !check_auth(&headers) {
        return Redirect::to("/login").into_response();
    }
    let max_q = data["max_questions"].as_i64().unwrap_or(15);
    if !(1..=50).contains(&max_q) {
        return (StatusCode::BAD_REQUEST, Json(json!({"ok": false, "error": "max_questions 1~50"}))).into_response();
    }
    api_call(&state, &headers, "POST", "/api/tasks", Some(json!({
        "account_id": id, "action": "quiz", "params": {"max_questions": max_q},
    }))).await
}

async fn api_kingdom_auto(state: State<WebState>, headers: HeaderMap, Path(id): Path<i64>,
                          axum::Json(data): axum::Json<Value>) -> Response {
    if !check_auth(&headers) {
        return Redirect::to("/login").into_response();
    }
    let collect = data["collect"].as_bool().unwrap_or(true);
    let hatch = data["hatch"].as_bool().unwrap_or(true);
    let max_rounds = data["max_rounds"].as_i64().unwrap_or(0);
    let max_duration = data["max_duration"].as_f64().unwrap_or(0.0);
    let min_interval = data["min_interval"].as_f64().unwrap_or(3.0);
    let player_id = data["player_id"].as_i64().unwrap_or(0);
    if !(0..=10000).contains(&max_rounds) || !(0.0..=31_536_000.0).contains(&max_duration) || !(1.0..=60.0).contains(&min_interval) {
        return (StatusCode::BAD_REQUEST, Json(json!({"ok": false, "error": "轮数0~10000，时长0~31536000秒，间隔1~60秒"}))).into_response();
    }
    if !collect && !hatch {
        return (StatusCode::BAD_REQUEST, Json(json!({"ok": false, "error": "采集与孵蛋至少启用一项"}))).into_response();
    }
    api_call(&state, &headers, "POST", "/api/tasks", Some(json!({
        "account_id": id, "action": "kingdom_auto",
        "params": {"collect": collect, "hatch": hatch, "max_rounds": max_rounds,
                    "max_duration": max_duration, "min_interval": min_interval,
                    "player_id": player_id},
    }))).await
}

async fn api_star_farm(state: State<WebState>, headers: HeaderMap, Path(id): Path<i64>,
                       axum::Json(data): axum::Json<Value>) -> Response {
    if !check_auth(&headers) {
        return Redirect::to("/login").into_response();
    }
    let max_rounds = data["max_rounds"].as_i64().unwrap_or(0);
    let max_duration = data["max_duration"].as_f64().unwrap_or(0.0);
    let use_fruit = data["use_fruit"].as_bool().unwrap_or(true);
    let stop_at_stone_cap = data["stop_at_stone_cap"].as_bool().unwrap_or(true);
    let pass_vit = data["pass_vit"].as_i64().unwrap_or(10);
    let round_timeout = data["round_timeout"].as_f64().unwrap_or(300.0);
    let combat_mode = data["combat_mode"].as_str().unwrap_or("dry").to_string();
    if !(0..=10000).contains(&max_rounds) || max_duration < 0.0 || pass_vit < 0 || round_timeout < 30.0 {
        return (StatusCode::BAD_REQUEST, Json(json!({"ok": false, "error": "轮数 0~10000，时长≥0，活力≥0，单轮≥30秒"}))).into_response();
    }
    if !["dry", "auto"].contains(&combat_mode.as_str()) {
        return (StatusCode::BAD_REQUEST, Json(json!({"ok": false, "error": "combat_mode 仅支持 dry/auto"}))).into_response();
    }
    api_call(&state, &headers, "POST", "/api/tasks", Some(json!({
        "account_id": id, "action": "star_farm",
        "params": {"max_rounds": max_rounds, "max_duration": max_duration,
                    "use_fruit": use_fruit, "stop_at_stone_cap": stop_at_stone_cap,
                    "pass_vit": pass_vit, "round_timeout": round_timeout,
                    "combat_mode": combat_mode},
    }))).await
}

// ---------------------------------------------------------------------------
// 图标（占位 SVG，本地生成，无需数据库）
// ---------------------------------------------------------------------------
async fn icon_file(Path(res_id): Path<i64>) -> Response {
    const COLORS: [&str; 6] = ["#b8c4d0", "#7ec97e", "#5aa9e6", "#a98ee6", "#f0a04b", "#f2635f"];
    let (name, quality) = {
        let icons = ICONS.lock().unwrap();
        icons.as_ref().and_then(|m| m.get(&res_id).cloned())
            .unwrap_or_else(|| (String::new(), 0))
    };
    let ch = name.chars().next().unwrap_or('?');
    let color = COLORS[(quality as usize) % COLORS.len()];
    let svg = format!(
        "<svg xmlns='http://www.w3.org/2000/svg' width='64' height='64' viewBox='0 0 64 64'>\
         <rect width='64' height='64' rx='12' fill='{color}'/>\
         <text x='32' y='42' font-family='sans-serif' font-size='30' font-weight='600' \
         fill='#ffffff' text-anchor='middle'>{ch}</text></svg>");
    ([("content-type", "image/svg+xml")], svg).into_response()
}

// ---------------------------------------------------------------------------
// 静态资源
// ---------------------------------------------------------------------------
async fn style_css() -> Response {
    ([("content-type", "text/css; charset=utf-8")], STYLE_CSS).into_response()
}
async fn app_js() -> Response {
    ([("content-type", "application/javascript; charset=utf-8")], APP_JS).into_response()
}

// ---------------------------------------------------------------------------
// 路由与启动
// ---------------------------------------------------------------------------
#[tokio::main]
async fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let state = WebState {
        http: reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(20))
            .build().unwrap(),
    };

    let app = Router::new()
        .route("/static/style.css", route_get(style_css))
        .route("/static/app.js", route_get(app_js))
        .route("/login", route_get(|headers: HeaderMap| async move { page_login(&headers) }))
        .route("/api/web/login", route_post(api_web_login))
        .route("/api/web/me", route_get(api_web_me))
        .route("/api/web/logout", route_post(api_web_logout))
        // 页面
        .route("/", route_get(|State(s): State<WebState>, headers: HeaderMap| async move {
            if !check_auth(&headers) { return Redirect::to("/login").into_response(); }
            page_console()
        }))
        .route("/accounts", route_get(|State(s): State<WebState>, headers: HeaderMap| async move {
            if !check_auth(&headers) { return Redirect::to("/login").into_response(); }
            page_accounts(&s, &headers).await
        }))
        .route("/inventory", route_get(|State(s): State<WebState>, headers: HeaderMap,
                                        Query(q): Query<HashMap<String, String>>| async move {
            if !check_auth(&headers) { return Redirect::to("/login").into_response(); }
            let aid = q.get("account_id").and_then(|v| v.parse::<i64>().ok());
            page_inventory(&s, &headers, aid).await
        }))
        .route("/soulcatch", route_get(|State(s): State<WebState>, headers: HeaderMap| async move {
            if !check_auth(&headers) { return Redirect::to("/login").into_response(); }
            page_soulcatch(&s, &headers).await
        }))
        .route("/star", route_get(|State(s): State<WebState>, headers: HeaderMap| async move {
            if !check_auth(&headers) { return Redirect::to("/login").into_response(); }
            page_star(&s, &headers).await
        }))
        .route("/logs", route_get(|State(s): State<WebState>, headers: HeaderMap,
                                   Query(q): Query<HashMap<String, String>>| async move {
            if !check_auth(&headers) { return Redirect::to("/login").into_response(); }
            page_logs(&s, &headers, &q).await
        }))
        // 通用转发
        .route("/api/accounts", route_get(|State(s): State<WebState>, headers: HeaderMap| async move {
            if !check_auth(&headers) { return Redirect::to("/login").into_response(); }
            api_call(&s, &headers, "GET", "/api/accounts", None).await
        }).post(|State(s): State<WebState>, headers: HeaderMap,
                 body: Option<axum::Json<Value>>| async move {
            if !check_auth(&headers) { return Redirect::to("/login").into_response(); }
            api_call(&s, &headers, "POST", "/api/accounts",
                     body.map(|axum::Json(v)| v)).await
        }))
        .route("/api/accounts/{id}/update", route_post(|State(s): State<WebState>, headers: HeaderMap,
                                                        Path(id): Path<i64>, body: Option<axum::Json<Value>>| async move {
            if !check_auth(&headers) { return Redirect::to("/login").into_response(); }
            api_call(&s, &headers, "POST", &format!("/api/accounts/{id}"),
                     body.map(|axum::Json(v)| v)).await
        }))
        .route("/api/accounts/{id}/delete", route_post(|State(s): State<WebState>, headers: HeaderMap,
                                                        Path(id): Path<i64>| async move {
            if !check_auth(&headers) { return Redirect::to("/login").into_response(); }
            api_call(&s, &headers, "DELETE", &format!("/api/accounts/{id}"), None).await
        }))
        .route("/api/accounts/{id}/login", route_post(|State(s): State<WebState>, headers: HeaderMap,
                                                       Path(id): Path<i64>, body: Option<axum::Json<Value>>| async move {
            if !check_auth(&headers) { return Redirect::to("/login").into_response(); }
            let payload = body.map(|axum::Json(v)| v).unwrap_or(json!({}));
            api_call(&s, &headers, "POST", &format!("/api/accounts/{id}/login"), Some(payload)).await
        }))
        .route("/api/accounts/{id}/inventory/refresh", route_post(|State(s): State<WebState>, headers: HeaderMap,
                                                                    Path(id): Path<i64>| async move {
            if !check_auth(&headers) { return Redirect::to("/login").into_response(); }
            api_call(&s, &headers, "POST", "/api/tasks", Some(json!({
                "account_id": id, "action": "inventory_refresh", "params": {"category": 1},
            }))).await
        }))
        .route("/api/accounts/{id}/quiz", route_post(api_quiz))
        .route("/api/accounts/{id}/kingdom/auto", route_post(api_kingdom_auto))
        .route("/api/accounts/{id}/kingdom/stop", route_post(|State(s): State<WebState>, headers: HeaderMap,
            Path(id): Path<i64>| async move {
            if !check_auth(&headers) { return Redirect::to("/login").into_response(); }
            api_call(&s, &headers, "POST", "/api/tasks", Some(json!({
                "account_id": id, "action": "kingdom_auto_stop", "params": {},
            }))).await
        }))
        .route("/api/accounts/{id}/soulcatch", route_post(api_soulcatch))
        .route("/api/accounts/{id}/star/farm", route_post(api_star_farm))
        .route("/api/tasks", route_get(|State(s): State<WebState>, headers: HeaderMap,
                                        Query(q): Query<HashMap<String, String>>| async move {
            if !check_auth(&headers) { return Redirect::to("/login").into_response(); }
            let mut path = String::from("/api/tasks?limit=");
            path.push_str(q.get("limit").map(|s| s.as_str()).unwrap_or("30"));
            if let Some(aid) = q.get("account_id").filter(|s| !s.is_empty()) {
                path.push_str(&format!("&account_id={aid}"));
            }
            if let Some(st) = q.get("status").filter(|s| !s.is_empty()) {
                path.push_str(&format!("&status={st}"));
            }
            api_call(&s, &headers, "GET", &path, None).await
        }))
        .route("/api/tasks/{id}", route_get(|State(s): State<WebState>, headers: HeaderMap,
                                            Path(id): Path<i64>| async move {
            if !check_auth(&headers) { return Redirect::to("/login").into_response(); }
            api_call(&s, &headers, "GET", &format!("/api/tasks/{id}"), None).await
        }))
        .route("/api/status", route_get(|State(s): State<WebState>, headers: HeaderMap| async move {
            if !check_auth(&headers) { return Redirect::to("/login").into_response(); }
            api_call(&s, &headers, "GET", "/api/status", None).await
        }))
        .route("/api/executors", route_get(|State(s): State<WebState>, headers: HeaderMap| async move {
            if !check_auth(&headers) { return Redirect::to("/login").into_response(); }
            api_call(&s, &headers, "GET", "/api/executors", None).await
        }))
        .route("/api/executors/bind", route_post(|State(s): State<WebState>, headers: HeaderMap,
                                                  body: axum::Json<Value>| async move {
            if !check_auth(&headers) { return Redirect::to("/login").into_response(); }
            api_call(&s, &headers, "POST", "/api/executors/bind", Some(body.0)).await
        }))
        .route("/api/executors/{eid}/unbind", route_post(|State(s): State<WebState>, headers: HeaderMap,
                                                          Path(eid): Path<String>| async move {
            if !check_auth(&headers) { return Redirect::to("/login").into_response(); }
            api_call(&s, &headers, "POST", &format!("/api/executors/{eid}/unbind"), None).await
        }))
        .route("/api/users", route_get(|State(s): State<WebState>, headers: HeaderMap| async move {
            if !check_auth(&headers) { return Redirect::to("/login").into_response(); }
            api_call(&s, &headers, "GET", "/api/users", None).await
        }))
        .route("/icon-file/{res_id}", route_get(icon_file))
        .with_state(state);

    let port = common::web_port();
    let listener = tokio::net::TcpListener::bind(("0.0.0.0", port)).await.unwrap();
    log::info!("Web 管理平台就绪 http://127.0.0.1:{port}（数据全部经 manage API）");
    let _ = axum::serve(listener, app).await;
}
