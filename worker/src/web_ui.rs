//! Worker 本机管理端：manage 注册配置与本地游戏账号。
use axum::extract::Path;
use axum::response::Html;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};

async fn page() -> Html<&'static str> { Html(include_str!("../assets/worker_ui.html")) }

async fn api_state() -> Json<Value> {
    let cfg = crate::common::worker_config();
    Json(json!({"ok":true,"worker_id":crate::executor::worker_id(),
        "manage_base":cfg["manage_base"],"registered":cfg["worker_token"].as_str().is_some_and(|s|!s.is_empty()),
        "accounts":crate::credentials::accounts().iter().map(|a| json!({
            "account_name":a.account_name,"username":a.username,"worker_key":a.worker_key,
            "has_password":!a.password.is_empty()
        })).collect::<Vec<_>>() }))
}

async fn api_set_manage(Json(body): Json<Value>) -> Json<Value> {
    let base = body["manage_base"].as_str().unwrap_or("").trim().trim_end_matches('/').to_string();
    if !(base.starts_with("http://") || base.starts_with("https://")) {
        return Json(json!({"ok":false,"error":"manage 地址需以 http:// 或 https:// 开头"}));
    }
    let key = body["registration_key"].as_str().unwrap_or("").trim();
    if key.is_empty() { return Json(json!({"ok":false,"error":"请输入从 manage 账号生成的注册密钥"})); }
    let mut cfg = crate::common::worker_config();
    cfg["manage_base"] = json!(base);
    cfg["registration_key"] = json!(key);
    cfg["worker_token"] = json!("");
    match crate::common::save_worker_config(&cfg) {
        Ok(()) => Json(json!({"ok":true,"note":"配置已保存；重启 worker 后自动注册并绑定当前 manage 账号"})),
        Err(e) => Json(json!({"ok":false,"error":e})),
    }
}

async fn api_save_account(Json(body): Json<Value>) -> Json<Value> {
    match crate::credentials::save_account(
        body["account_name"].as_str().unwrap_or(""),
        body["username"].as_str().unwrap_or(""),
        body["password"].as_str().unwrap_or("")) {
        Ok(()) => Json(json!({"ok":true})),
        Err(e) => Json(json!({"ok":false,"error":e})),
    }
}

async fn api_delete_account(Path(username): Path<String>) -> Json<Value> {
    crate::credentials::remove_account(&username);
    Json(json!({"ok":true}))
}

pub async fn run_server() {
    let app = Router::new().route("/", get(page)).route("/api/state", get(api_state))
        .route("/api/manage", post(api_set_manage)).route("/api/accounts", post(api_save_account))
        .route("/api/accounts/{username}", axum::routing::delete(api_delete_account));
    let port = crate::common::worker_ui_port();
    let host = std::env::var("SJSJ_WORKER_UI_HOST").ok().filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "127.0.0.1".into());
    let listener = tokio::net::TcpListener::bind((host.as_str(), port)).await.unwrap();
    log::info!("本机管理页 http://{host}:{port}");
    let _ = axum::serve(listener, app).await;
}
