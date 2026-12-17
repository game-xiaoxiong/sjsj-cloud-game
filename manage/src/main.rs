//! 总控服务（manage）：任务调度 + 平台用户 + 执行者 WebSocket 接入。
//! 运行：sjsj-manage（环境变量 SJSJ_MASTER_HOST/PORT、SJSJ_DATA_DIR）
mod api;
mod common;
mod db;
mod frontend;
mod scheduler;
mod users;

fn main() {
    common::ensure_data_dir();
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("启动 tokio 运行时失败");
    rt.block_on(api::run_server());
}
