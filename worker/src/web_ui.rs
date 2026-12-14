//! 执行者本机管理页（8766）：本地凭据概览 + manage 地址设置。
use axum::response::Html;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::json;

async fn page() -> Html<&'static str> {
    Html(include_str!("../assets/worker_ui.html"))
}

async fn api_state() -> Json<serde_json::Value> {
    let creds = crate::credentials::summary();
    Json(json!({
        "ok": true,
        "worker_id": crate::executor::worker_id(),
        "accounts": creds.iter().map(|(u, has)| json!({
            "username": u, "has_password": has,
        })).collect::<Vec<_>>(),
    }))
}

async fn api_set_manage(body: axum::extract::Json<serde_json::Value>) -> Json<serde_json::Value> {
    let base = body.get("manage_base").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    if !base.starts_with("http://") && !base.starts_with("https://") {
        return Json(json!({"ok": false, "error": "manage 地址需以 http:// 或 https:// 开头"}));
    }
    // 保存到 worker_config.json，重启后生效
    let path = crate::common::data_dir().join("worker_config.json");
    let cfg = json!({"manage_base": base.trim_end_matches('/')});
    let _ = std::fs::write(&path, serde_json::to_string_pretty(&cfg).unwrap_or_default());
    Json(json!({"ok": true, "note": "已保存，重启 worker 后生效"}))
}

pub async fn run_server() {
    let app = Router::new()
        .route("/", get(page))
        .route("/api/state", get(api_state))
        .route("/api/manage", post(api_set_manage));
    let port = crate::common::worker_ui_port();
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await.unwrap();
    log::info!("本机管理页 http://127.0.0.1:{port}");
    let _ = axum::serve(listener, app).await;
}
