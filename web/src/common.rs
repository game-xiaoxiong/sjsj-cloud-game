//! Web 管理平台共享工具（独立项目：不依赖 manage/worker，仅通过 HTTP API 对接）。
use std::path::PathBuf;
use std::sync::OnceLock;

pub fn read_env(key: &str) -> Option<String> {
    let v = std::env::var(key).unwrap_or_default().trim().to_string();
    if v.is_empty() { None } else { Some(v) }
}

pub fn master_base_url() -> String {
    format!("http://{}:{}",
        read_env("SJSJ_MASTER_HOST").unwrap_or_else(|| "127.0.0.1".into()),
        read_env("SJSJ_MASTER_PORT").and_then(|v| v.parse::<u16>().ok()).unwrap_or(8800))
}

pub fn web_port() -> u16 {
    read_env("SJSJ_WEB_PORT").and_then(|v| v.parse().ok()).unwrap_or(8765)
}

pub fn data_dir() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        if let Some(d) = read_env("SJSJ_DATA_DIR") {
            let p = PathBuf::from(d);
            let _ = std::fs::create_dir_all(&p);
            return p;
        }
        // web 只需要静态数据（servers.json / catch_souls.json）
        let markers = ["servers.json", "catch_souls.json"];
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

// ---------------------------------------------------------------------------
// JWT 验证（与 manage 共享密钥文件 data/jwt_secret；仅验证，不签发）
// ---------------------------------------------------------------------------
pub fn jwt_secret() -> String {
    static V: OnceLock<String> = OnceLock::new();
    V.get_or_init(|| {
        if let Some(v) = read_env("SJSJ_JWT_SECRET") {
            return v;
        }
        std::fs::read_to_string(data_dir().join("jwt_secret"))
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    })
    .clone()
}

pub fn verify_jwt(token: &str) -> Option<serde_json::Value> {
    use hmac::{Hmac, Mac};
    use sha2::Sha256;
    let secret = jwt_secret();
    if secret.is_empty() {
        return None;
    }
    let mut parts = token.split('.');
    let (h, p, s) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() { return None; }
    let seg = format!("{h}.{p}");
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).ok()?;
    mac.update(seg.as_bytes());
    let expected = {
        use base64::Engine;
        base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(mac.finalize().into_bytes())
    };
    if expected.len() != s.len()
        || expected.bytes().zip(s.bytes()).fold(0u8, |acc, (a, b)| acc | (a ^ b)) != 0
    {
        return None;
    }
    let bytes = {
        use base64::Engine;
        base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(p).ok()?
    };
    let payload: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let exp = payload.get("exp").and_then(|v| v.as_i64()).unwrap_or(0);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64).unwrap_or(0);
    if exp < now { return None; }
    Some(payload)
}
