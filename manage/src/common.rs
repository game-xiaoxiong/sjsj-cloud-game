//! 总控服务共享常量与工具（独立项目：不依赖 worker/web）。
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

// ---------------------------------------------------------------------------
// 端口
// ---------------------------------------------------------------------------
pub const MASTER_PORT: u16 = 8800;

pub fn read_env(key: &str) -> Option<String> {
    let v = std::env::var(key).unwrap_or_default().trim().to_string();
    if v.is_empty() { None } else { Some(v) }
}

pub fn master_host() -> String { read_env("SJSJ_MASTER_HOST").unwrap_or_else(|| "0.0.0.0".into()) }
pub fn master_port() -> u16 {
    read_env("SJSJ_MASTER_PORT").and_then(|v| v.parse().ok()).unwrap_or(MASTER_PORT)
}

/// UI 内部调用同一进程的 API，只连接回环地址，公开入口仍只有 master_port。
pub fn internal_base_url() -> String {
    format!("http://127.0.0.1:{}", master_port())
}

// ---------------------------------------------------------------------------
// 数据目录（与 worker/web 运行时共享：密钥与数据库按部署约定放置）
// ---------------------------------------------------------------------------
pub fn data_dir() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        if let Some(d) = read_env("SJSJ_DATA_DIR") {
            let p = PathBuf::from(d);
            let _ = std::fs::create_dir_all(&p);
            return p;
        }
        let markers = ["sjsj_cloud.db", "worker_token", "jwt_secret", "servers.json"];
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

pub fn now_ts() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

// ---------------------------------------------------------------------------
// 任务动作 / 状态
// ---------------------------------------------------------------------------
pub fn all_actions() -> Vec<&'static str> {
    vec!["login", "inventory_refresh", "soulcatch", "quiz", "kingdom_auto", "kingdom_auto_stop", "star_farm"]
}

pub const TASK_PENDING: &str = "pending";
pub const TASK_DISPATCHED: &str = "dispatched";
pub const TASK_RUNNING: &str = "running";
pub const TASK_DONE: &str = "done";
pub const TASK_FAILED: &str = "failed";
pub const TASK_TIMEOUT_SEC: i64 = 900;

// ---------------------------------------------------------------------------
// WebSocket 消息类型（与 worker 的对接协议，双端各自实现）
// ---------------------------------------------------------------------------
pub const MSG_REGISTER: &str = "register";
pub const MSG_REGISTERED: &str = "registered";
pub const MSG_TASK: &str = "task";
pub const MSG_TASK_UPDATE: &str = "task_update";
pub const MSG_BINDING: &str = "binding";
pub const MSG_UNBINDING: &str = "unbinding";
pub const MSG_PING: &str = "ping";
pub const MSG_PONG: &str = "pong";
pub const MSG_ACCOUNT_CONFIG: &str = "account_config";

// ---------------------------------------------------------------------------
// 密钥持久化
// ---------------------------------------------------------------------------
fn persisted_secret(env_name: &str, filename: &str) -> String {
    if let Some(v) = read_env(env_name) {
        return v;
    }
    let path = data_dir().join(filename);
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
}

pub fn jwt_secret() -> String {
    static V: OnceLock<String> = OnceLock::new();
    V.get_or_init(|| persisted_secret("SJSJ_JWT_SECRET", "jwt_secret")).clone()
}

pub fn worker_token() -> String {
    static V: OnceLock<String> = OnceLock::new();
    V.get_or_init(|| persisted_secret("SJSJ_WORKER_TOKEN", "worker_token")).clone()
}

pub const DEFAULT_USERNAME: &str = "default";
pub const DEFAULT_JWT_TTL: i64 = 7 * 24 * 3600;
pub const DEFAULT_JWT_TTL_FOR_DEFAULT_USER: i64 = 30 * 24 * 3600;

// ---------------------------------------------------------------------------
// JWT（HS256）
// ---------------------------------------------------------------------------
use base64::Engine;

fn b64url(data: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(data)
}

pub fn sign_jwt(payload: &serde_json::Value) -> String {
    use hmac::{Hmac, Mac};
    use sha2::Sha256;
    let header = serde_json::json!({"alg": "HS256", "typ": "JWT"});
    let h = serde_json::to_string(&header).unwrap();
    let mut p = String::new();
    if let Some(obj) = payload.as_object() {
        let mut keys: Vec<&String> = obj.keys().collect();
        keys.sort();
        let parts: Vec<String> = keys.iter()
            .map(|k| format!("{}:{}", serde_json::to_string(k).unwrap(),
                             serde_json::to_string(&obj[*k]).unwrap()))
            .collect();
        p = format!("{{{}}}", parts.join(","));
    }
    let seg = format!("{}.{}", b64url(h.as_bytes()), b64url(p.as_bytes()));
    let mut mac = Hmac::<Sha256>::new_from_slice(jwt_secret().as_bytes()).unwrap();
    mac.update(seg.as_bytes());
    format!("{seg}.{}", b64url(&mac.finalize().into_bytes()))
}

pub fn verify_jwt(token: &str) -> Option<serde_json::Value> {
    use hmac::{Hmac, Mac};
    use sha2::Sha256;
    let mut parts = token.split('.');
    let (h, p, s) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() { return None; }
    let seg = format!("{h}.{p}");
    let mut mac = Hmac::<Sha256>::new_from_slice(jwt_secret().as_bytes()).ok()?;
    mac.update(seg.as_bytes());
    let expected = b64url(&mac.finalize().into_bytes());
    if expected.len() != s.len()
        || expected.bytes().zip(s.bytes()).fold(0u8, |acc, (a, b)| acc | (a ^ b)) != 0
    {
        return None;
    }
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(p).ok()?;
    let payload: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let exp = payload.get("exp").and_then(|v| v.as_i64()).unwrap_or(0);
    if exp < now_ts() { return None; }
    Some(payload)
}

/// 任务日志条目（worker 回传，落 op_logs）。
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct TaskLogEntry {
    pub action: String,
    pub level: String,
    pub detail: String,
}
