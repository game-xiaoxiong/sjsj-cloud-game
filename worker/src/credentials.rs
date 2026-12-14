//! 执行者本地游戏账号凭据存储（credentials.py）。
use std::collections::BTreeMap;
use std::path::PathBuf;

fn file() -> PathBuf {
    crate::common::data_dir().join("credentials.json")
}

pub fn load() -> BTreeMap<String, String> {
    std::fs::read_to_string(file())
        .ok()
        .and_then(|t| serde_json::from_str::<BTreeMap<String, String>>(&t).ok())
        .unwrap_or_default()
}

fn save_all(data: &BTreeMap<String, String>) {
    let p = file();
    if let Ok(json) = serde_json::to_string_pretty(data) {
        let _ = std::fs::write(&p, json);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600));
        }
    }
}

pub fn save(username: &str, password: &str) {
    if username.is_empty() || password.is_empty() {
        return;
    }
    let mut data = load();
    if data.get(username).map(|s| s.as_str()) == Some(password) {
        return;
    }
    data.insert(username.to_string(), password.to_string());
    save_all(&data);
}

pub fn remove(username: &str) {
    let mut data = load();
    if data.remove(username).is_some() {
        save_all(&data);
    }
}

pub fn get(username: &str) -> String {
    load().get(username).cloned().unwrap_or_default()
}

/// 本机管理页展示：账号 -> 是否已设密码。
pub fn summary() -> Vec<(String, bool)> {
    load().into_iter().map(|(k, v)| (k, !v.is_empty())).collect()
}
