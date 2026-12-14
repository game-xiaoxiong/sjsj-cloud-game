//! 官方服务器列表（移植 servers.py）：拉取 server.xml → 解析 → 本地缓存 + 兜底。
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::common::{data_dir, read_env};

pub const SERVER_XML_URL: &str =
    "http://sjsj-client.wanwan4399.com/www_sjsj/resource/cfg/server.xml";
const SERVER_CACHE_TTL: u64 = 6 * 3600;

fn now_ts() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn fallback() -> Value {
    let game: Vec<Value> = (1..=16).map(|i| {
        let gs = if i <= 10 { 1 } else { 2 };
        json!({
            "id": i, "name": format!("server_{i}"),
            "gameIp": format!("sj-gs{gs}.wanwan4399.com"), "gamePort": 15000 + i,
            "chatIp": format!("sj-chat{gs}.wanwan4399.com"), "chatPort": 16000 + i,
        })
    }).collect();
    let login: Vec<Value> = (1..=6)
        .map(|i| json!({"ip": "sj-login1.wanwan4399.com", "port": 17100 + i}))
        .collect();
    json!({"game": game, "login": login, "fetched_at": 0u64, "source": "fallback"})
}

/// 提取 `<Tag key="val" ...>` 的属性值。
fn attr(tag: &str, key: &str) -> String {
    let pat = format!("{key}=\"");
    if let Some(s) = tag.find(&pat) {
        let rest = &tag[s + pat.len()..];
        if let Some(e) = rest.find('"') {
            return rest[..e].to_string();
        }
    }
    String::new()
}

/// 解析 server.xml（简单标签扫描，格式固定）。
pub fn parse_xml(text: &str) -> Value {
    let mut game = Vec::new();
    let mut login = Vec::new();
    let in_section = |name: &str| -> bool {
        text.find(&format!("<{name}>")).is_some()
    };
    // 粗扫所有 <Server ...> 标签，按所在区段归类
    let bytes = text;
    let mut pos = 0usize;
    let mut list_start = 0usize;
    let mut list_end = bytes.len();
    if let Some(s) = bytes.find("<ServerList>") {
        list_start = s;
        if let Some(e) = bytes.find("</ServerList>") {
            list_end = e;
        }
    }
    while let Some(s) = bytes[pos..].find("<Server ") {
        let abs = pos + s;
        let end = bytes[abs..].find('>').map(|e| abs + e).unwrap_or(bytes.len());
        let tag = &bytes[abs..end];
        if abs >= list_start && abs < list_end && in_section("ServerList") {
            game.push(json!({
                "id": attr(tag, "id").parse::<i64>().unwrap_or(0),
                "name": attr(tag, "name"),
                "gameIp": attr(tag, "gameIp"),
                "gamePort": attr(tag, "gamePort").parse::<i64>().unwrap_or(0),
                "chatIp": attr(tag, "chatIp"),
                "chatPort": attr(tag, "chatPort").parse::<i64>().unwrap_or(0),
            }));
        } else {
            login.push(json!({
                "ip": attr(tag, "Ip"),
                "port": attr(tag, "Port").parse::<i64>().unwrap_or(0),
            }));
        }
        pos = end;
    }
    json!({"game": game, "login": login, "fetched_at": now_ts(), "source": "server.xml"})
}

/// 返回服务器列表（缓存优先，过期重新拉取）。
pub async fn get_servers(force_refresh: bool) -> Value {
    let cache = data_dir().join("servers.json");
    if !force_refresh {
        if let Ok(text) = std::fs::read_to_string(&cache) {
            if let Ok(v) = serde_json::from_str::<Value>(&text) {
                let fetched = v["fetched_at"].as_u64().unwrap_or(0);
                if now_ts().saturating_sub(fetched) < SERVER_CACHE_TTL {
                    return v;
                }
            }
        }
    }
    if let Ok(resp) = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(8))
        .build().and_then(|c| Ok(c))
    {
        if let Ok(r) = resp.get(SERVER_XML_URL).send().await {
            if let (true, Ok(text)) = (r.status().is_success(), r.text().await) {
                if text.trim_start().starts_with("<?xml") {
                    let data = parse_xml(&text);
                    if !data["game"].as_array().map(|a| a.is_empty()).unwrap_or(true) {
                        let _ = std::fs::write(&cache, serde_json::to_string_pretty(&data).unwrap_or_default());
                        return data;
                    }
                }
            }
        }
    }
    // 拉取失败：回退旧缓存（无 TTL 限制）或内置
    if let Ok(text) = std::fs::read_to_string(&cache) {
        if let Ok(v) = serde_json::from_str::<Value>(&text) {
            return v;
        }
    }
    fallback()
}

/// 按区服 id 返回 (gameIp, gamePort)。
pub async fn game_server(server_id: u32) -> (String, u16) {
    let data = get_servers(false).await;
    if let Some(arr) = data["game"].as_array() {
        for s in arr {
            if s["id"].as_i64().unwrap_or(0) as u32 == server_id {
                return (s["gameIp"].as_str().unwrap_or("").into(),
                        s["gamePort"].as_i64().unwrap_or(15001) as u16);
            }
        }
    }
    let first = data["game"].as_array()
        .and_then(|a| a.first().cloned())
        .unwrap_or_else(|| fallback()["game"].as_array().unwrap()[0].clone());
    (first["gameIp"].as_str().unwrap_or("").into(),
     first["gamePort"].as_i64().unwrap_or(15001) as u16)
}

/// 按索引返回登录服 (ip, port)。
pub async fn login_server(index: usize) -> (String, u16) {
    let data = get_servers(false).await;
    let arr = data["login"].as_array().cloned()
        .unwrap_or_else(|| fallback()["login"].as_array().unwrap().clone());
    if arr.is_empty() {
        return ("sj-login1.wanwan4399.com".into(), 17101);
    }
    let s = &arr[index % arr.len()];
    (s["ip"].as_str().unwrap_or("sj-login1.wanwan4399.com").into(),
     s["port"].as_i64().unwrap_or(17101) as u16)
}

pub fn read_env_or(key: &str, default: &str) -> String {
    read_env(key).unwrap_or_else(|| default.to_string())
}
