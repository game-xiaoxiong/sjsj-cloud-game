//! 执行者共享常量与工具（独立项目：不依赖 manage/web）。
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::SystemTime;

pub fn read_env(key: &str) -> Option<String> {
    let v = std::env::var(key).unwrap_or_default().trim().to_string();
    if v.is_empty() { None } else { Some(v) }
}

// ---------------------------------------------------------------------------
// 数据目录
// ---------------------------------------------------------------------------
pub fn data_dir() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        if let Some(d) = read_env("SJSJ_DATA_DIR") {
            let p = PathBuf::from(d);
            let _ = std::fs::create_dir_all(&p);
            return p;
        }
        let markers = ["worker_token", "credentials.json", "bonfire_questions.json", "servers.json"];
        let mut dir = std::env::current_exe().ok()
            .and_then(|e| e.parent().map(|p| p.to_path_buf()))
            .unwrap_or_else(|| PathBuf::from("."));
        for _ in 0..8 {
            let candidate = dir.join("data");
            if candidate.is_dir() && markers.iter().any(|m| candidate.join(m).is_file()) {
                return candidate;
            }
            if !dir.pop() { break; }
        }
        let p = PathBuf::from(".").join("data");
        let _ = std::fs::create_dir_all(&p);
        p
    })
    .clone()
}

pub fn ensure_data_dir() {
    let _ = std::fs::create_dir_all(data_dir());
}

pub fn worker_ui_port() -> u16 {
    read_env("SJSJ_WORKER_UI_PORT").and_then(|v| v.parse().ok()).unwrap_or(8766)
}

pub fn now_ts() -> i64 {
    SystemTime::now().duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64).unwrap_or(0)
}

// ---------------------------------------------------------------------------
// WebSocket 对接协议（与 manage 的消息类型，双端各自实现）
// ---------------------------------------------------------------------------
pub const ACTION_LOGIN: &str = "login";
pub const ACTION_INVENTORY_REFRESH: &str = "inventory_refresh";
pub const ACTION_SOULCATCH: &str = "soulcatch";
pub const ACTION_QUIZ: &str = "quiz";
pub const ACTION_KINGDOM_AUTO: &str = "kingdom_auto";

pub const MSG_REGISTER: &str = "register";
pub const MSG_REGISTERED: &str = "registered";
pub const MSG_TASK: &str = "task";
pub const MSG_TASK_UPDATE: &str = "task_update";
pub const MSG_BINDING: &str = "binding";
pub const MSG_UNBINDING: &str = "unbinding";
pub const MSG_PING: &str = "ping";
pub const MSG_PONG: &str = "pong";
pub const MSG_ACCOUNT_CONFIG: &str = "account_config";

pub const TASK_RUNNING: &str = "running";

// ---------------------------------------------------------------------------
// worker token（与 manage 共享密钥文件，运行时约定）
// ---------------------------------------------------------------------------
pub fn worker_token() -> String {
    static V: OnceLock<String> = OnceLock::new();
    V.get_or_init(|| {
        if let Some(v) = read_env("SJSJ_WORKER_TOKEN") {
            return v;
        }
        let path = data_dir().join("worker_token");
        if let Ok(s) = std::fs::read_to_string(&path) {
            if !s.trim().is_empty() {
                return s.trim().to_string();
            }
        }
        use rand::RngCore;
        let mut b = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut b);
        let v: String = b.iter().map(|x| format!("{x:02x}")).collect();
        let _ = std::fs::write(&path, &v);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
        v
    })
    .clone()
}

// ---------------------------------------------------------------------------
// 任务执行日志
// ---------------------------------------------------------------------------
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct TaskLogEntry {
    pub action: String,
    pub level: String,
    pub detail: String,
}

/// 任务执行过程日志收集器（随结果回传 manage）。
#[derive(Clone, Debug, Default)]
pub struct TaskLogger {
    pub account_id: i64,
    pub username: String,
    pub logs: std::sync::Arc<std::sync::Mutex<Vec<TaskLogEntry>>>,
    /// 长任务日志实时上报；成功入队的日志不再保存在内存中。
    pub live: Option<tokio::sync::mpsc::UnboundedSender<TaskLogEntry>>,
}

impl TaskLogger {
    pub fn new(account_id: i64, username: &str) -> Self {
        Self { account_id, username: username.to_string(), logs: Default::default(), live: None }
    }

    pub fn log(&self, action: &str, level: &str, detail: &str) {
        let entry = TaskLogEntry {
            action: action.into(), level: level.into(), detail: detail.into(),
        };
        if let Some(tx) = &self.live {
            if tx.send(entry.clone()).is_ok() { return; }
        }
        self.logs.lock().unwrap().push(entry);
    }

    pub fn as_list(&self) -> Vec<TaskLogEntry> {
        self.logs.lock().unwrap().clone()
    }
}

/// 登录验证码参数。
#[derive(Clone, Debug, Default, serde::Deserialize)]
pub struct Captcha {
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub code: String,
}

pub type CookieJar = BTreeMap<String, String>;
