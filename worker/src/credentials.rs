//! 执行者本地游戏账号凭据存储（credentials.py）。
use std::collections::BTreeMap;
use std::path::PathBuf;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Credential {
    #[serde(default)]
    pub worker_key: String,
    pub account_name: String,
    pub username: String,
    pub password: String,
}

fn file() -> PathBuf {
    crate::common::data_dir().join("credentials.json")
}

pub fn load() -> BTreeMap<String, Credential> {
    let Some(text) = std::fs::read_to_string(file()).ok() else { return BTreeMap::new() };
    if let Ok(mut data) = serde_json::from_str::<BTreeMap<String, Credential>>(&text) {
        for (key, account) in &mut data { if account.worker_key.is_empty() { account.worker_key = key.clone(); } }
        return data;
    }
    serde_json::from_str::<BTreeMap<String, String>>(&text).unwrap_or_default().into_iter()
        .map(|(username, password)| (username.clone(), Credential {
            worker_key: username.clone(), account_name: username.clone(), username, password,
        })).collect()
}

fn save_all(data: &BTreeMap<String, Credential>) {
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
    if data.values().any(|c| c.password == password && c.username == username) {
        return;
    }
    let key = uuid::Uuid::new_v4().to_string();
    data.insert(key.clone(), Credential { worker_key: key, account_name: username.to_string(), username: username.to_string(), password: password.to_string() });
    save_all(&data);
}

pub fn save_account(account_name: &str, username: &str, password: &str) -> Result<(), String> {
    let account_name = account_name.trim();
    let username = username.trim();
    if account_name.is_empty() || username.is_empty() || password.is_empty() {
        return Err("账号名称、游戏账号和密码都必须填写".into());
    }
    let mut data = load();
    let key = data.iter().find(|(_, c)| c.username == username).map(|(k, _)| k.clone())
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    data.insert(key.clone(), Credential { worker_key: key, account_name: account_name.to_string(), username: username.to_string(), password: password.to_string() });
    save_all(&data);
    Ok(())
}

pub fn remove(username: &str) {
    let mut data = load();
    if data.remove(username).is_some() {
        save_all(&data);
    }
}

pub fn get(username: &str) -> String {
    load().values().find(|c| c.username == username).map(|c| c.password.clone()).unwrap_or_default()
}

pub fn get_by_key(key: &str) -> Option<Credential> { load().get(key).cloned() }

/// 本机管理页展示：账号 -> 是否已设密码。
pub fn summary() -> Vec<(String, bool)> {
    load().into_values().map(|c| (c.account_name, !c.password.is_empty())).collect()
}

pub fn accounts() -> Vec<Credential> { load().into_values().collect() }

pub fn remove_account(worker_key: &str) { remove(worker_key); }
