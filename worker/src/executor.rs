//! 执行者（移植 executor.py + ws_client.py）：会话管理 + 任务执行 + master WS 客户端。
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio_tungstenite::tungstenite::Message;

use crate::common::*;
use crate::game::{auth, bonfire, inventory, kingdom_auto, soulcatch, star_farm};
use crate::proto::client::GameClient;

// ---------------------------------------------------------------------------
// 任务定义
// ---------------------------------------------------------------------------
#[derive(Clone, Debug, Default)]
pub struct Task {
    pub task_id: i64,
    pub account_id: i64,
    pub action: String,
    pub params: Value,
    pub username: String,
    pub account_name: String,
    pub password: String,
    pub server_id: u32,
}

#[derive(Clone, Debug, Default)]
pub struct TaskOutcome {
    pub status: String,
    pub message: String,
    pub result: Value,
    pub logs: Vec<TaskLogEntry>,
}

pub struct Executor {
    pub sessions: Mutex<HashMap<i64, Arc<GameClient>>>,
    tokens: Mutex<HashMap<i64, String>>,
    pending: Mutex<std::collections::HashSet<i64>>,
    /// 验证码待处理会话：account_id -> cookies
    pub pending_captcha: Mutex<HashMap<i64, BTreeMap<String, String>>>,
    kingdom_runs: Mutex<HashMap<i64, Arc<AtomicBool>>>,
}

struct KingdomRunGuard { executor: Arc<Executor>, account_id: i64 }
impl Drop for KingdomRunGuard {
    fn drop(&mut self) { self.executor.kingdom_runs.lock().unwrap().remove(&self.account_id); }
}

impl Executor {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            sessions: Mutex::new(HashMap::new()),
            tokens: Mutex::new(HashMap::new()),
            pending: Mutex::new(Default::default()),
            pending_captcha: Mutex::new(HashMap::new()),
            kingdom_runs: Mutex::new(HashMap::new()),
        })
    }

    pub fn session(&self, account_id: i64) -> Option<Arc<GameClient>> {
        self.sessions.lock().unwrap().get(&account_id)
            .filter(|c| c.connected()).cloned()
    }

    pub async fn drop_session(&self, account_id: i64) {
        if let Some(c) = self.sessions.lock().unwrap().remove(&account_id) {
            c.close().await;
        }
    }

    /// 取会话；无会话时自动登录（ptlogin → 登录服 → 游戏服 join）。
    pub async fn ensure_session(
        self: &Arc<Self>,
        account_id: i64,
        username: &str,
        password: &str,
        server_id: u32,
        token_hint: &str,
        logger: &TaskLogger,
        captcha: Option<&Captcha>,
    ) -> Result<Arc<GameClient>, TaskOutcome> {
        if let Some(c) = self.session(account_id) {
            return Ok(c);
        }
        if self.pending.lock().unwrap().contains(&account_id) {
            return Err(outcome_fail(logger, "该账号正在登录中，请稍后"));
        }
        self.pending.lock().unwrap().insert(account_id);

        let result = async {
            if !password.is_empty() {
                crate::credentials::save(username, password);
            }
            let password = if password.is_empty() {
                crate::credentials::get(username)
            } else {
                password.to_string()
            };
            // 先试缓存 token
            let token = {
                let cached = self.tokens.lock().unwrap()
                    .get(&account_id).cloned().unwrap_or_default();
                if cached.is_empty() { token_hint.to_string() } else { cached }
            };
            if !token.is_empty() {
                if let Ok(c) = self.connect_game(username, server_id, &token, logger).await {
                    return Ok(c);
                }
                logger.log("login", "warn", "缓存 token 连接失败，重新登录");
            }
            if password.is_empty() {
                return Err(outcome_fail(logger, "无游戏服会话且账号未设置密码，无法自动登录"));
            }
            let pending_map = self.pending_captcha.lock().unwrap().clone();
            let r = auth::fetch_token(
                account_id, username, &password, server_id, logger, captcha,
                &pending_map,
                |id, cookies| { self.pending_captcha.lock().unwrap().insert(id, cookies); },
                |id| { self.pending_captcha.lock().unwrap().remove(&id); },
            ).await;
            if !r.ok {
                return Err(outcome_fail_extra(logger, &r.error, json!({
                    "needCaptcha": r.need_captcha,
                    "captchaId": r.captcha_id,
                    "image": r.image,
                    "cooldown": r.cooldown,
                })));
            }
            self.tokens.lock().unwrap().insert(account_id, r.token.clone());
            let c = self.connect_game(username, server_id, &r.token, logger).await?;
            Ok(c)
        }.await;

        self.pending.lock().unwrap().remove(&account_id);
        result
    }

    async fn connect_game(&self, username: &str, server_id: u32, token: &str,
                          logger: &TaskLogger) -> Result<Arc<GameClient>, TaskOutcome> {
        let (host, port) = crate::game::servers::game_server(server_id).await;
        let c = auth::login_game_server(&host, port, username, token).await
            .map_err(|e| outcome_fail(logger, &e))?;
        logger.log("login", "success", &format!("已连接游戏服 {host}:{port}"));
        Ok(c)
    }

    /// 执行任务，返回终态。
    pub async fn execute(self: &Arc<Self>, task: &Task,
                         mut progress: impl FnMut(String) + Send,
                         live: Option<tokio::sync::mpsc::UnboundedSender<TaskLogEntry>>) -> TaskOutcome {
        let mut logger = TaskLogger::new(task.account_id, &task.username);
        logger.live = live;
        let creds_user = task.username.clone();
        let _ = creds_user;
        let outcome = async {
            match task.action.as_str() {
                "login" => self.do_login(task, &logger).await,
                "inventory_refresh" => self.do_inventory(task, &logger).await,
                "soulcatch" => self.do_soulcatch(task, &logger, &mut progress).await,
                "quiz" => self.do_quiz(task, &logger).await,
                "kingdom_auto" => self.do_kingdom(task, &logger, &mut progress).await,
                "kingdom_auto_stop" => {
                    let running = self.kingdom_runs.lock().unwrap().get(&task.account_id).cloned();
                    if let Some(cancel) = running {
                        cancel.store(true, Ordering::Relaxed);
                        outcome_done(&logger, "已请求停止城池维护，当前操作确认后退出", json!({"stopping": true}))
                    } else {
                        outcome_done(&logger, "该账号没有运行中的城池维护", json!({"stopping": false}))
                    }
                }
                "star_farm" => self.do_star_farm(task, &logger, &mut progress).await,
                other => outcome_fail(&logger, &format!("未知动作 {other}")),
            }
        }.await;
        // 会话维护
        if let Some(c) = self.session(task.account_id) {
            self.sessions.lock().unwrap().insert(task.account_id, c);
        } else {
            self.sessions.lock().unwrap().remove(&task.account_id);
        }
        outcome
    }

    async fn sess(self: &Arc<Self>, task: &Task, logger: &TaskLogger)
                  -> Result<Arc<GameClient>, TaskOutcome> {
        let c = self.ensure_session(task.account_id, &task.username, &task.password,
                                    task.server_id, "", logger, None).await?;
        self.sessions.lock().unwrap().insert(task.account_id, c.clone());
        Ok(c)
    }

    async fn do_login(self: &Arc<Self>, task: &Task, logger: &TaskLogger) -> TaskOutcome {
        let captcha: Option<Captcha> = task.params.get("captcha")
            .and_then(|v| serde_json::from_value(v.clone()).ok());
        match self.ensure_session(task.account_id, &task.username, &task.password,
                                  task.server_id, "", logger, captcha.as_ref()).await {
            Ok(c) => {
                self.sessions.lock().unwrap().insert(task.account_id, c);
                outcome_done(logger, "登录成功，会话已建立",
                             json!({"username": task.username, "connected": true}))
            }
            Err(o) => o,
        }
    }

    async fn do_inventory(self: &Arc<Self>, task: &Task, logger: &TaskLogger) -> TaskOutcome {
        match self.sess(task, logger).await {
            Ok(c) => match inventory::run_inventory(&c, logger).await {
                Ok(v) => {
                    let n = v["items"].as_array().map(|a| a.len()).unwrap_or(0);
                    outcome_done(logger, &format!("读取背包 {n} 项"), v)
                }
                Err(e) => outcome_fail(logger, &e),
            },
            Err(o) => o,
        }
    }

    async fn do_soulcatch(self: &Arc<Self>, task: &Task, logger: &TaskLogger,
                          progress: &mut (impl FnMut(String) + Send)) -> TaskOutcome {
        let p = &task.params;
        let soul_id = p.get("soul_id").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
        let catch_type = p.get("catch_type").and_then(|v| v.as_i64()).unwrap_or(3) as u32;
        let count = p.get("count").and_then(|v| v.as_i64()).unwrap_or(4) as i32;
        let interval = p.get("interval").and_then(|v| v.as_f64()).unwrap_or(1.5);
        match self.sess(task, logger).await {
            Ok(c) => {
                let (results, msg) = soulcatch::run_soulcatch(
                    &c, logger, soul_id, count, interval, catch_type,
                    move |m| progress(m)).await;
                let ok = results.iter().filter(|r| r.ok).count();
                let details: Vec<Value> = results.iter().map(|r| json!({
                    "ok": r.ok, "code": r.code, "message": r.message, "spirit_pri": r.spirit_pri,
                })).collect();
                logger.log("soulcatch_task", if ok > 0 { "success" } else { "warn" }, &msg);
                outcome_done(logger, &msg,
                             json!({"total": results.len(), "ok": ok, "details": details}))
            }
            Err(o) => o,
        }
    }

    async fn do_quiz(self: &Arc<Self>, task: &Task, logger: &TaskLogger) -> TaskOutcome {
        let max_q = task.params.get("max_questions").and_then(|v| v.as_i64()).unwrap_or(15).min(50) as i32;
        match self.sess(task, logger).await {
            Ok(c) => {
                let out = bonfire::run_quiz(&c, logger, max_q).await;
                let status = if out.ok { "success" } else { "warn" };
                logger.log("quiz_task", status, &out.message);
                outcome_done(logger, &out.message, json!({
                    "ok": out.ok, "answered": out.answered, "correct": out.correct,
                    "learned": out.learned, "final_status": out.final_status,
                    "sources": out.sources,
                }))
            }
            Err(o) => o,
        }
    }

    async fn do_kingdom(self: &Arc<Self>, task: &Task, logger: &TaskLogger,
                        progress: &mut (impl FnMut(String) + Send)) -> TaskOutcome {
        let cancel = Arc::new(AtomicBool::new(false));
        {
            let mut runs = self.kingdom_runs.lock().unwrap();
            if runs.contains_key(&task.account_id) {
                return outcome_fail(logger, "该账号已有城池维护检查任务，请勿重复开启");
            }
            runs.insert(task.account_id, cancel.clone());
        }
        let _guard = KingdomRunGuard { executor: self.clone(), account_id: task.account_id };
        let p = &task.params;
        let collect = p.get("collect").and_then(|v| v.as_bool()).unwrap_or(true);
        let hatch = p.get("hatch").and_then(|v| v.as_bool()).unwrap_or(true);
        let max_rounds = i32::try_from(p.get("max_rounds").and_then(|v| v.as_i64()).unwrap_or(0)).unwrap_or(-1);
        let max_duration = p.get("max_duration").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let min_interval = p.get("min_interval").and_then(|v| v.as_f64()).unwrap_or(3.0);
        let player_id = p.get("player_id").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
        match self.sess(task, logger).await {
            Ok(c) => {
                // 804缓存是自身readPlayerSimpleData：i32头 + u32角色ID。
                // 城池查询必须使用角色ID，不能把平台账号ID或默认0当作角色ID。
                let own_id = c.last_packet(804).filter(|p| p.len() >= 8)
                    .map(|p| u32::from_le_bytes(p[4..8].try_into().unwrap())).filter(|id| *id != 0);
                let Some(own_id) = own_id else {
                    return outcome_fail(logger, "尚未收到自身角色数据(804)，请登录游戏服后重新开启维护");
                };
                if player_id != 0 && player_id != own_id {
                    return outcome_fail(logger, "城池维护仅支持当前登录角色");
                }
                let out = kingdom_auto::run_kingdom_auto(
                    &c, logger, collect, hatch, max_rounds, max_duration,
                    min_interval, own_id, &cancel, move |m| progress(m)).await;
                let ok = out["collected"].as_i64().unwrap_or(0) > 0
                    || out["opened"].as_i64().unwrap_or(0) > 0
                    || out["hatched"].as_i64().unwrap_or(0) > 0;
                let summary = out["summary"].as_str().unwrap_or("").to_string();
                logger.log("kingdom_auto_task", if ok { "success" } else { "warn" }, &summary);
                if out["failed"].as_bool().unwrap_or(false) {
                    outcome_fail_extra(logger, &summary, out)
                } else {
                    outcome_done(logger, &summary, out)
                }
            }
            Err(o) => o,
        }
    }
    async fn do_star_farm(self: &Arc<Self>, task: &Task, logger: &TaskLogger,
                          progress: &mut (impl FnMut(String) + Send)) -> TaskOutcome {
        let params = star_farm::StarParams::from_json(&task.params);
        match self.sess(task, logger).await {
            Ok(c) => {
                let out = star_farm::run_star_farm(&c, logger, &params, move |m| progress(m)).await;
                let rounds = out["rounds"].as_i64().unwrap_or(0);
                let stopped = out["stopped_reason"].as_str().unwrap_or("").to_string();
                let ok = rounds > 0;
                let summary = format!("完成{rounds}轮 | {stopped}");
                logger.log("star_farm_task", if ok { "success" } else { "warn" }, &summary);
                outcome_done(logger, &summary, out)
            }
            Err(o) => o,
        }
    }
}

pub fn outcome_done(logger: &TaskLogger, message: &str, result: Value) -> TaskOutcome {
    TaskOutcome {
        status: "done".into(),
        message: message.into(),
        result,
        logs: logger.as_list(),
    }
}

pub fn outcome_fail(logger: &TaskLogger, message: &str) -> TaskOutcome {
    outcome_fail_extra(logger, message, json!({}))
}

pub fn outcome_fail_extra(logger: &TaskLogger, message: &str, extra: Value) -> TaskOutcome {
    logger.log("task", "error", message);
    TaskOutcome {
        status: "failed".into(),
        message: message.into(),
        result: extra,
        logs: logger.as_list(),
    }
}

// ---------------------------------------------------------------------------
// worker id
// ---------------------------------------------------------------------------
pub fn worker_id() -> String {
    let f = crate::common::data_dir().join("worker_id.txt");
    if let Ok(s) = std::fs::read_to_string(&f) {
        let t = s.trim();
        if !t.is_empty() {
            return t.to_string();
        }
    }
    let id = uuid::Uuid::new_v4().to_string();
    let _ = std::fs::write(&f, format!("{id}\n"));
    id
}

// ---------------------------------------------------------------------------
// master WS 客户端
// ---------------------------------------------------------------------------
struct WsSend; // 未来扩展占位

pub async fn run_worker() {
    let executor = Executor::new();
    let eid = worker_id();
    let manage_base = std::env::var("SJSJ_MANAGE_BASE").ok()
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .or_else(|| crate::common::worker_config()["manage_base"].as_str().map(|s| s.trim_end_matches('/').to_string()))
        .unwrap_or_else(|| format!("http://{}:{}",
            crate::common::read_env("SJSJ_MASTER_HOST").unwrap_or_else(|| "127.0.0.1".into()),
            crate::common::read_env("SJSJ_MASTER_PORT").and_then(|v| v.parse::<u16>().ok()).unwrap_or(8800)));
    let ws_url = {
        let u = manage_base.trim_start_matches("http://").trim_start_matches("https://");
        format!("{}://{u}/ws", if manage_base.starts_with("https://") { "wss" } else { "ws" })
    };
    log::info!("执行者 {eid} 启动，连接 {ws_url}");

    loop {
        match tokio_tungstenite::connect_async(&ws_url).await {
            Ok((ws, _)) => {
                let (mut sink, mut stream) = ws.split();
                let reg_cfg = crate::common::worker_config();
                let registration_key = reg_cfg["registration_key"].as_str().unwrap_or("");
                let token = reg_cfg["worker_token"].as_str().unwrap_or("");
                let mut reg = json!({
                    "type": MSG_REGISTER, "executor_id": eid,
                    "name": format!("worker@{}", hostname()),
                });
                if !registration_key.is_empty() { reg["registration_key"] = json!(registration_key); }
                else { reg["token"] = json!(token); }
                if sink.send(Message::Text(reg.to_string().into())).await.is_err() {
                    continue;
                }
                log::info!("已连接总控 {ws_url}，等待注册确认...");
                let sink: Arc<tokio::sync::Mutex<Option<SplitSinkType>>> = Arc::new(tokio::sync::Mutex::new(Some(sink)));
                let send = |msg: Value| {
                    let sink = sink.clone();
                    let eid = eid.clone();
                    async move {
                        let mut guard = sink.lock().await;
                        if let Some(s) = (*guard).as_mut() {
                            if s.send(Message::Text(msg.to_string().into())).await.is_err() {
                                log::warn!("任务 {eid} 状态回传失败");
                            }
                        }
                    }
                };
                // 收消息循环
                let closed = Arc::new(AtomicBool::new(false));
                while let Some(msg) = stream.next().await {
                    if closed.load(Ordering::Relaxed) {
                        break;
                    }
                    let Ok(Message::Text(text)) = msg else { continue };
                    let Ok(v) = serde_json::from_str::<Value>(&text) else { continue };
                    match v["type"].as_str().unwrap_or("") {
                        MSG_REGISTERED => {
                            log::info!("已在总控注册为执行者 {}", v["executor_id"].as_str().unwrap_or(""));
                            if let Some(token) = v["token"].as_str().filter(|s| !s.is_empty()) {
                                let mut current_cfg = crate::common::worker_config();
                                current_cfg["worker_token"] = json!(token);
                                current_cfg["registration_key"] = json!("");
                                let _ = crate::common::save_worker_config(&current_cfg);
                            }
                            send(worker_accounts_sync()).await;
                            // 重连后重新申报已有会话
                            let sessions: Vec<i64> = executor.sessions.lock().unwrap()
                                .iter().filter(|(_, c)| c.connected()).map(|(k, _)| *k).collect();
                            for acc in sessions {
                                send(json!({"type": MSG_BINDING, "account_id": acc})).await;
                            }
                        }
                        MSG_PING => {
                            send(json!({"type": MSG_PONG})).await;
                            send(worker_accounts_sync()).await;
                        }
                        MSG_TASK => {
                            let t = v["task"].clone();
                            let Some(task) = parse_task(&t) else {
                                send(json!({"type":MSG_TASK_UPDATE,"task_id":t["task_id"],
                                    "account_id":t["account_id"],"username":"", "status":"failed",
                                    "message":"worker 本地没有该游戏账号，请在本机管理页确认账号配置","result":{},"logs":[]})).await;
                                continue;
                            };
                            if let (Some(u), Some(p)) = (
                                t["credentials"]["username"].as_str(),
                                t["credentials"]["password"].as_str(),
                            ) {
                                if !u.is_empty() && !p.is_empty() {
                                    crate::credentials::save(u, p);
                                }
                            }
                            let ex = executor.clone();
                            let sink2 = sink.clone();
                            let closed2 = closed.clone();
                            tokio::spawn(async move {
                                run_one_task(ex, task, sink2, closed2).await;
                            });
                        }
                        other => { log::debug!("总控消息: {other}"); }
                    }
                }
            }
            Err(e) => {
                log::warn!("与总控断开: {e}，5s 后重连");
            }
        }
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
    }
}

fn worker_accounts_sync() -> Value {
    json!({"type":"accounts_sync","accounts":crate::credentials::accounts().iter().map(|a| json!({
        "account_name":a.account_name,"worker_key":a.worker_key
    })).collect::<Vec<_>>()})
}

type SplitSinkType = futures_util::stream::SplitSink<
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
    Message>;

async fn run_one_task(
    executor: Arc<Executor>,
    task: Task,
    sink: Arc<tokio::sync::Mutex<Option<SplitSinkType>>>,
    closed: Arc<AtomicBool>,
) {
    let task_id = task.task_id;
    let account_id = task.account_id;
    let username = task.account_name.clone();
    let send = |msg: Value| {
        let sink = sink.clone();
        async move {
            let mut s = sink.lock().await;
            if let Some(s) = s.as_mut() {
                let _ = s.send(Message::Text(msg.to_string().into())).await;
            }
        }
    };
    send(json!({"type": MSG_TASK_UPDATE, "task_id": task_id, "status": TASK_RUNNING,
                "account_id": account_id, "message": "开始执行"})).await;
    // 登录任务一开始就绑定（验证码重试需同进程）
    let is_login = task.action == "login";
    if is_login || task.action == "kingdom_auto" {
        send(json!({"type": MSG_BINDING, "account_id": account_id})).await;
    }
    let (ptx, mut prx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let (ltx, mut lrx) = tokio::sync::mpsc::unbounded_channel::<TaskLogEntry>();
    let stream_logs = task.action == "kingdom_auto";
    let sink_p = sink.clone();
    let tid = task_id;
    let aid = account_id;
    let live_username = username.clone();
    let progress_task = tokio::spawn(async move {
        let (mut progress_open, mut logs_open) = (true, true);
        while progress_open || logs_open {
            let update = tokio::select! {
                message = prx.recv(), if progress_open => match message {
                    Some(message) => Some(json!({"type": MSG_TASK_UPDATE, "task_id": tid,
                        "account_id": aid, "status": TASK_RUNNING, "message": message})),
                    None => { progress_open = false; None }
                },
                entry = lrx.recv(), if logs_open => match entry {
                    Some(entry) => Some(json!({"type": MSG_TASK_UPDATE, "task_id": tid,
                        "account_id": aid, "username": live_username, "status": TASK_RUNNING,
                        "message": entry.detail, "logs": [entry]})),
                    None => { logs_open = false; None }
                },
            };
            if let Some(update) = update {
                let mut s = sink_p.lock().await;
                if let Some(s) = s.as_mut() {
                    let _ = s.send(Message::Text(update.to_string().into())).await;
                }
            }
        }
    });

    // 城池日志已携带实时进度，避免两条队列交错导致页面退回较早的操作。
    let outcome = executor.execute(&task, |m| { if !stream_logs { let _ = ptx.send(m); } },
        stream_logs.then(|| ltx.clone())).await;
    drop(ptx);
    drop(ltx);
    // 先发完队列日志再发终态，避免长任务结束时丢失末尾记录或覆盖终态。
    let _ = progress_task.await;

    send(json!({
        "type": MSG_TASK_UPDATE, "task_id": task_id, "account_id": account_id,
        "username": username, "status": outcome.status, "message": outcome.message,
        "result": outcome.result, "logs": outcome.logs,
    })).await;
    if executor.session(account_id).is_some() {
        send(json!({"type": MSG_BINDING, "account_id": account_id})).await;
    } else {
        send(json!({"type": MSG_UNBINDING, "account_id": account_id})).await;
    }
    let _ = closed; // 保持连接不主动断
}

fn parse_task(t: &Value) -> Option<Task> {
    let credential = crate::credentials::get_by_key(t["credentials"]["account_key"].as_str().unwrap_or(""))?;
    Some(Task {
        task_id: t.get("task_id")?.as_i64()?,
        account_id: t.get("account_id")?.as_i64()?,
        action: t.get("action")?.as_str()?.to_string(),
        params: t.get("params").cloned().unwrap_or(json!({})),
        username: credential.username.clone(),
        account_name: t["credentials"]["account_name"].as_str().unwrap_or(&credential.account_name).to_string(),
        password: credential.password,
        server_id: t["credentials"]["server_id"].as_u64().unwrap_or(1) as u32,
    })
}

fn hostname() -> String {
    std::fs::read_to_string("/etc/hostname").ok()
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| "unknown".into())
}
