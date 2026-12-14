//! 执行者服务（worker）：游戏协议客户端 + 任务执行 + manage WebSocket 长连接。
//! 运行：sjsj-worker（环境变量 SJSJ_MANAGE_BASE、SJSJ_WORKER_UI_PORT、SJSJ_DATA_DIR）
mod common;
mod credentials;
mod executor;
mod game;
mod proto;
mod web_ui;

fn main() {
    common::ensure_data_dir();
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("启动 tokio 运行时失败");
    rt.block_on(async {
        let ui = tokio::spawn(web_ui::run_server());
        let ws = tokio::spawn(executor::run_worker());
        let _ = tokio::join!(ui, ws);
    });
}
