//! 执行者侧登录服务（移植 auth.py）：ptlogin → 登录服 token → 游戏服会话。
use std::collections::BTreeMap;
use std::time::Instant;

use serde_json::json;

use crate::common::{Captcha, TaskLogger};
use crate::proto::client::GameClient;
use crate::proto::commands;

use super::ptlogin;

const RISK_COOLDOWN_SEC: u64 = 30 * 60;
const NORMAL_COOLDOWN_SEC: u64 = 60;

/// 登录失败冷却（进程内存）。
#[derive(Default)]
pub struct Cooldowns {
    map: std::sync::Mutex<std::collections::HashMap<i64, (Instant, u64)>>,
}

impl Cooldowns {
    pub fn global() -> &'static Self {
        static C: std::sync::OnceLock<Cooldowns> = std::sync::OnceLock::new();
        C.get_or_init(Default::default)
    }

    pub fn remaining(&self, account_id: i64) -> u64 {
        let m = self.map.lock().unwrap();
        m.get(&account_id)
            .map(|(at, secs)| secs.saturating_sub(at.elapsed().as_secs()))
            .unwrap_or(0)
    }

    pub fn set(&self, account_id: i64, reason: &str, risk: bool) {
        let secs = if risk { RISK_COOLDOWN_SEC } else { NORMAL_COOLDOWN_SEC };
        self.map.lock().unwrap().insert(account_id, (Instant::now(), secs));
        log::info!("登录冷却 {account_id}s：{reason}");
    }

    pub fn clear(&self, account_id: i64) {
        self.map.lock().unwrap().remove(&account_id);
    }
}

#[derive(Debug, Clone, Default)]
pub struct FetchTokenResult {
    pub ok: bool,
    pub token: String,
    pub uid: u32,
    pub error: String,
    pub cooldown: u64,
    pub need_captcha: bool,
    pub captcha_id: Option<String>,
    pub image: Option<String>,
    pub cookies: BTreeMap<String, String>,
}

/// 登录服 522 回包里读 gameserToken（readUTF：u16 长度 + UTF-8）。
fn parse_gameser_token(payload: &[u8]) -> Option<String> {
    if payload.len() < 2 {
        return None;
    }
    let max = (payload.len() as isize - 2).min(16) as usize;
    for pos in 0..max {
        let n = u16::from_le_bytes([payload[pos], payload[pos + 1]]) as usize;
        if n > 0 && n <= payload.len() - pos - 2 {
            if let Ok(s) = std::str::from_utf8(&payload[pos + 2..pos + 2 + n]) {
                if !s.is_empty() && s.bytes().all(|c| c >= 32) {
                    return Some(s.to_string());
                }
            }
        }
    }
    None
}

/// 解析 541 服务器列表：{主机名: [(lineId, port)]}。
pub fn parse_server_list(payload: &[u8]) -> BTreeMap<String, Vec<(i32, u16)>> {
    let mut result = BTreeMap::new();
    let mut pos = 0usize;
    let total = payload.len();
    while pos + 2 <= total {
        let n = u16::from_le_bytes([payload[pos], payload[pos + 1]]) as usize;
        if n == 0 || n > 100 || pos + 2 + n > total {
            pos += 1;
            continue;
        }
        let Ok(name) = std::str::from_utf8(&payload[pos + 2..pos + 2 + n]) else {
            pos += 1;
            continue;
        };
        if !name.starts_with("sj-gs") {
            pos += 1;
            continue;
        }
        pos += 2 + n;
        if pos + 4 > total {
            break;
        }
        let count = i32::from_le_bytes(payload[pos..pos + 4].try_into().unwrap());
        pos += 4;
        let mut lines = Vec::new();
        for _ in 0..count.max(0) {
            if pos + 8 > total {
                break;
            }
            let line_id = i32::from_le_bytes(payload[pos..pos + 4].try_into().unwrap());
            let port = i32::from_le_bytes(payload[pos + 4..pos + 8].try_into().unwrap());
            pos += 8;
            if (1000..65536).contains(&port) {
                lines.push((line_id, port as u16));
            }
        }
        if !lines.is_empty() {
            result.insert(name.to_string(), lines);
        }
    }
    result
}

async fn wait_server_list(client: &GameClient, timeout: f64) -> bool {
    if client.last_packet(541).is_some() {
        return true;
    }
    // wait_for 只消费注册后的包，先查缓存
    matches!(client.wait_for(541, timeout).await, Ok(_))
}

async fn wait_token(client: &GameClient, timeout: f64) -> Option<String> {
    if let Some(p) = client.last_packet(522) {
        if let Some(t) = parse_gameser_token(&p) {
            return Some(t);
        }
    }
    // 同时等多个可能的回包协议号（取第一个带 token 的）
    let cmds = [522u16, 292, 294, 303, 512, 513, 514, 517, 520, 525, 530, 531, 534, 541, 542];
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    for c in cmds {
        client.on(c, tx.clone());
    }
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs_f64(timeout);
    let mut result = None;
    while let Ok(Some(pkt)) = tokio::time::timeout_at(deadline, rx.recv()).await {
        if let Some(t) = parse_gameser_token(&pkt.payload) {
            result = Some(t);
            break;
        }
    }
    for c in cmds {
        client.off(c, &tx);
    }
    if result.is_none() {
        if let Some(p) = client.last_packet(522) {
            return parse_gameser_token(&p);
        }
    }
    result
}

/// 完整登录链路拿 gameserToken。
#[allow(clippy::too_many_arguments)]
pub async fn fetch_token(
    account_id: i64,
    username: &str,
    password: &str,
    server_id: u32,
    logger: &TaskLogger,
    captcha: Option<&Captcha>,
    pending: &std::collections::HashMap<i64, BTreeMap<String, String>>,
    pending_insert: impl FnOnce(i64, BTreeMap<String, String>),
    pending_remove: impl FnOnce(i64),
) -> FetchTokenResult {
    let cd = Cooldowns::global().remaining(account_id);
    if cd > 0 {
        return FetchTokenResult {
            error: format!("登录冷却中，请 {} 分 {} 秒后重试", cd / 60, cd % 60),
            cooldown: cd,
            ..Default::default()
        };
    }

    // 1. ptlogin
    let session_cookies = captcha.and_then(|c| pending.get(&account_id).cloned());
    let r = ptlogin::invoke_ptlogin(username, password, captcha, session_cookies.as_ref()).await;
    if r.need_captcha {
        pending_insert(account_id, r.cookies.clone());
    } else {
        pending_remove(account_id);
    }
    if !r.ok && r.need_captcha {
        return FetchTokenResult {
            error: r.error, need_captcha: true, captcha_id: r.captcha_id,
            image: r.image, cookies: r.cookies, ..Default::default()
        };
    }
    if !r.ok {
        let risk = r.error.contains("频繁") || r.error.contains("限制") || r.error.contains("验证码");
        Cooldowns::global().set(account_id, &r.error, risk);
        logger.log("login", "error", &format!("ptlogin 失败: {}", r.error));
        return FetchTokenResult {
            error: r.error,
            cooldown: Cooldowns::global().remaining(account_id),
            ..Default::default()
        };
    }
    let cookies = r.cookies;

    // 2. check URL → 游戏参数
    let params = match ptlogin::fetch_game_params(&cookies).await {
        Ok(p) => p,
        Err(e) => {
            Cooldowns::global().set(account_id, &e, false);
            logger.log("login", "error", &format!("check URL 失败: {e}"));
            return FetchTokenResult { error: format!("获取游戏参数失败: {e}"), ..Default::default() };
        }
    };

    let get = |k: &str| params.get(k).cloned().unwrap_or_default();
    let uid: i32 = get("uid").parse().unwrap_or(0);
    let sig = get("sig");
    let game_username = {
        let u = get("username");
        if u.is_empty() { username.to_string() } else { u }
    };
    let time_sec: u32 = get("time").parse::<f64>().map(|t| (t / 1000.0) as u32).unwrap_or_else(|_| crate::common::now_ts() as u32);
    let fcm: i32 = get("fcm").parse().unwrap_or(0);
    let show: i32 = get("show").parse().unwrap_or(0);
    let time_str = { let t = get("time"); if t.is_empty() { crate::common::now_ts().to_string() } else { t } };
    let url = get("url");

    if sig.is_empty() {
        Cooldowns::global().set(account_id, "缺少 sig", true);
        logger.log("login", "error", "游戏参数缺少 sig（可能触发 4399 风控或会话失效）");
        return FetchTokenResult {
            error: "登录态异常：4399 未返回有效签名，请稍后重试".into(),
            ..Default::default()
        };
    }

    // 3. 登录服 2313 → 541 → 521 → 522 token
    let (lhost, lport) = super::servers::login_server(0).await;
    let lclient = GameClient::new(&lhost, lport, false);
    if let Err(e) = lclient.connect().await {
        logger.log("login", "error", &format!("登录服握手失败: {e}"));
        return FetchTokenResult { error: format!("登录服握手失败: {e}"), ..Default::default() };
    }
    let token = {
        let body = commands::logon_login_verify_platform(
            time_sec, uid, &game_username, &sig, fcm, show, &time_str, &url);
        if lclient.send(&body).await.is_err() {
            lclient.close().await;
            return FetchTokenResult { error: "登录服发送失败".into(), ..Default::default() };
        }
        let _ = wait_server_list(&lclient, 8.0).await;
        let srv_list = lclient.last_packet(541)
            .map(|p| parse_server_list(&p))
            .unwrap_or_default();
        let (mut game_ip, mut game_port) = super::servers::game_server(server_id).await;
        let mut line_id = 0i32;
        if !srv_list.is_empty() {
            let host_short = game_ip.split('.').next().unwrap_or("").to_string();
            let mut matched = false;
            for (host, lines) in &srv_list {
                if host.split('.').next().unwrap_or("") == host_short {
                    game_ip = host.clone();
                    let (lid, p) = lines[0];
                    line_id = lid;
                    game_port = p;
                    matched = true;
                    break;
                }
            }
            if !matched {
                let (_, lines) = srv_list.iter().next().unwrap();
                let (lid, p) = lines[0];
                line_id = lid;
                game_port = p;
            }
        }
        let t = {
            let sel = commands::logon_select_server(&game_ip, game_port as i32, line_id);
            if lclient.send(&sel).await.is_err() {
                lclient.close().await;
                return FetchTokenResult { error: "登录服选服失败".into(), ..Default::default() };
            }
            wait_token(&lclient, 8.0).await
        };
        lclient.close().await;
        t
    };

    let Some(token) = token else {
        Cooldowns::global().set(account_id, "登录服未下发 token", false);
        logger.log("login", "error", "选服后未拿到 token");
        return FetchTokenResult { error: "登录服未下发 gameserToken（可能触发风控）".into(), ..Default::default() };
    };

    Cooldowns::global().clear(account_id);
    logger.log("login", "success", &format!("已获取 gameserToken（uid={uid}）"));
    FetchTokenResult { ok: true, token, uid: uid as u32, ..Default::default() }
}

/// 用 gameserToken 连接游戏服 + joinGame（含会话接受校验与 1068 快照等待）。
pub async fn login_game_server(
    host: &str,
    port: u16,
    username: &str,
    token: &str,
) -> Result<std::sync::Arc<GameClient>, String> {
    let c = GameClient::new(host, port, true);
    c.connect().await.map_err(|e| format!("连接游戏服失败: {e}"))?;
    c.send(&commands::logon_login_game(username, token)).await.map_err(|e| e.to_string())?;
    c.send(&commands::logon_join_game()).await.map_err(|e| e.to_string())?;
    for _ in 0..10 {
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        if !c.connected() {
            break;
        }
        if c.last_packet(512).is_some() || c.last_packet(833).is_some() {
            break;
        }
    }
    if !c.connected() || (c.last_packet(512).is_none() && c.last_packet(833).is_none()) {
        let got: Vec<u16> = [266u16, 269, 284, 290, 512, 530, 790, 791, 799, 833, 1068, 1281, 1287, 1292]
            .into_iter().filter(|c2| c.last_packet(*c2).is_some()).collect();
        c.close().await;
        if got.is_empty() {
            return Err(format!("游戏服拒绝会话（token 可能已失效）{host}:{port} 未收到任何回包"));
        }
    }
    for _ in 0..16 {
        if !c.connected() || c.last_packet(1068).is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    }
    Ok(c)
}

/// 供 master 侧打印执行者注册信息（避免未用警告）。
pub fn _unused() -> serde_json::Value { json!({}) }
