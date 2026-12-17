//! 任务调度器（移植 scheduler.py）：执行者注册表、任务路由分发、后台扫描。
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::common::*;
use crate::db::{self, Db};

/// 执行者连接：向 WS 发送消息的通道。
#[derive(Clone)]
pub struct ExecutorConn {
    pub tx: mpsc::UnboundedSender<Value>,
    pub executor_id: String,
    pub name: String,
    pub connected_at: f64,
    pub last_seen: Arc<Mutex<Instant>>,
    pub owner: Option<String>,
    pub accounts: Arc<Mutex<std::collections::HashSet<i64>>>,
}

impl ExecutorConn {
    pub fn online(&self) -> bool {
        self.last_seen.lock().unwrap().elapsed().as_secs() < 60
    }

    pub fn send(&self, msg: Value) -> bool {
        self.tx.send(msg).is_ok()
    }
}

pub struct Scheduler {
    pub db: Db,
    pub executors: Mutex<HashMap<String, ExecutorConn>>,
    pub bindings: Mutex<HashMap<i64, String>>, // account_id -> executor_id
}

impl Scheduler {
    pub fn new(db: Db) -> Arc<Self> {
        Arc::new(Self {
            db,
            executors: Mutex::new(HashMap::new()),
            bindings: Mutex::new(HashMap::new()),
        })
    }

    pub fn register(self: &Arc<Self>, tx: mpsc::UnboundedSender<Value>,
                    executor_id: &str, name: &str) -> ExecutorConn {
        let owner = crate::users::user_of_executor(&self.db, executor_id);
        let conn = ExecutorConn {
            tx,
            executor_id: executor_id.to_string(),
            name: name.to_string(),
            connected_at: now_ts() as f64,
            last_seen: Arc::new(Mutex::new(Instant::now())),
            owner,
            accounts: Arc::new(Mutex::new(Default::default())),
        };
        self.executors.lock().unwrap().insert(executor_id.to_string(), conn.clone());
        log::info!("执行者注册: {executor_id} ({}, owner={:?})", conn.name, conn.owner);
        db::add_log(&self.db, None, None, "system", "success",
                    &format!("执行者上线: {executor_id} ({name})"));
        conn
    }

    pub fn unregister(self: &Arc<Self>, executor_id: &str) {
        let conn = self.executors.lock().unwrap().remove(executor_id);
        let Some(conn) = conn else { return };
        {
            let mut bindings = self.bindings.lock().unwrap();
            for acc in conn.accounts.lock().unwrap().iter() {
                bindings.remove(acc);
            }
        }
        let accounts: Vec<i64> = conn.accounts.lock().unwrap().iter().copied().collect();
        log::warn!("执行者离线: {executor_id}（释放 {} 个账号绑定）", accounts.len());
        for acc in &accounts {
            db::execute(&self.db,
                "UPDATE accounts SET status='idle', updated_at=datetime('now','localtime') \
                 WHERE id=? AND status='online'", &[acc]);
        }
    }

    /// Expiration removal also revokes cached routing state for already connected workers.
    pub fn revoke_user(&self, username: &str) {
        let executor_ids: Vec<String> = crate::users::list_executors_for_user(&self.db, username)
            .iter().filter_map(|row| row["executor_id"].as_str().map(str::to_owned)).collect();
        db::execute(&self.db, "DELETE FROM executor_bindings WHERE username=?", &[&username]);
        let account_ids: Vec<i64> = db::fetch_all(&self.db,
            "SELECT id FROM accounts WHERE owner=?", &[&username])
            .iter().filter_map(|row| row["id"].as_i64()).collect();
        let mut bindings = self.bindings.lock().unwrap();
        for account_id in &account_ids { bindings.remove(account_id); }
        drop(bindings);
        let mut executors = self.executors.lock().unwrap();
        for (executor_id, conn) in executors.iter_mut() {
            if conn.owner.as_deref() == Some(username) || executor_ids.contains(executor_id) {
                conn.owner = None;
            }
            let mut accounts = conn.accounts.lock().unwrap();
            for account_id in &account_ids { accounts.remove(account_id); }
        }
        log::info!("已撤销账号 {username} 的 worker 绑定和路由状态");
    }

    pub fn touch(&self, executor_id: &str) {
        if let Some(c) = self.executors.lock().unwrap().get(executor_id) {
            *c.last_seen.lock().unwrap() = Instant::now();
        }
    }

    pub fn online_executors(&self) -> Vec<ExecutorConn> {
        self.executors.lock().unwrap().values()
            .filter(|c| c.online()).cloned().collect()
    }

    pub fn bind(self: &Arc<Self>, account_id: i64, executor_id: &str) {
        let Some(conn) = self.executors.lock().unwrap().get(executor_id).cloned() else { return };
        self.bindings.lock().unwrap().insert(account_id, executor_id.to_string());
        conn.accounts.lock().unwrap().insert(account_id);
        log::info!("账号 {account_id} 会话绑定到执行者 {executor_id}");
    }

    pub fn unbind(&self, account_id: i64, executor_id: &str) {
        let mut bindings = self.bindings.lock().unwrap();
        if bindings.get(&account_id).map(|s| s.as_str()) != Some(executor_id) {
            return;
        }
        bindings.remove(&account_id);
        drop(bindings);
        if let Some(conn) = self.executors.lock().unwrap().get(executor_id) {
            conn.accounts.lock().unwrap().remove(&account_id);
        }
    }

    pub fn bound_executor(&self, account_id: i64) -> Option<ExecutorConn> {
        let eid = self.bindings.lock().unwrap().get(&account_id).cloned()?;
        let conn = self.executors.lock().unwrap().get(&eid).cloned()?;
        if conn.online() { Some(conn) } else { None }
    }

    fn pick_executor(&self, owner: Option<&str>, preferred: Option<&str>) -> Option<ExecutorConn> {
        let owner = owner?;
        let online: Vec<ExecutorConn> = self.online_executors().into_iter()
            .filter(|c| c.owner.as_deref() == Some(owner)).collect();
        if online.is_empty() {
            return None;
        }
        if let Some(p) = preferred {
            for c in &online {
                if c.executor_id == p {
                    return Some(c.clone());
                }
            }
        }
        online.into_iter().min_by_key(|c| c.accounts.lock().unwrap().len())
    }

    pub fn dispatch_task(self: &Arc<Self>, task: &Value) -> bool {
        let owner = task["owner"].as_str().filter(|s| !s.is_empty());
        let preferred = task["preferred_executor"].as_str().filter(|s| !s.is_empty());
        let account_id = task["account_id"].as_i64().unwrap_or(0);
        let task_id = task["id"].as_i64().unwrap_or(0);
        if owner.is_none_or(|name| !crate::users::has_active_term(&self.db, name)) {
            log::warn!("拒绝下发任务 {task_id}：任务所有者无有效期限");
            return false;
        }

        let mut conn = self.bound_executor(account_id);
        if let Some(ref c) = conn {
            if owner.is_some() && c.owner.as_deref() != owner {
                conn = None; // 防串号
            }
        }
        if conn.is_none() {
            conn = self.pick_executor(owner, preferred);
        }
        let Some(conn) = conn else {
            log::info!("无可用执行者（owner={owner:?}），任务 {task_id} 保持 pending");
            return false;
        };
        let ok = conn.send(json!({
            "type": MSG_TASK,
            "task": {
                "task_id": task_id,
                "account_id": account_id,
                "action": task["action"],
                "params": task["params"].as_str()
                    .and_then(|s| serde_json::from_str::<Value>(s).ok())
                    .unwrap_or(json!({})),
                "credentials": task["credentials"],
                "executor_id": conn.executor_id,
            },
        }));
        if !ok {
            return false;
        }
        db::execute(&self.db,
            "UPDATE tasks SET status=?, executor_id=?, owner=?, \
             updated_at=datetime('now','localtime') WHERE id=?",
            &[&TASK_DISPATCHED, &conn.executor_id,
              &task["owner"].as_str().unwrap_or("").to_string(), &task_id]);
        log::info!("任务 {task_id} ({account_id}/{}) → 执行者 {}",
                   task["action"].as_str().unwrap_or(""), conn.executor_id);
        true
    }

    pub fn handle_message(self: &Arc<Self>, executor_id: &str, msg: &Value) {
        self.touch(executor_id);
        match msg["type"].as_str().unwrap_or("") {
            MSG_PONG => {}
            "accounts_sync" => self.sync_worker_accounts(executor_id, &msg["accounts"]),
            MSG_BINDING => {
                let account_id = msg["account_id"].as_i64().unwrap_or(0);
                let conn = self.executors.lock().unwrap().get(executor_id).cloned();
                let row = db::fetch_one(&self.db, "SELECT owner FROM accounts WHERE id=?",
                                        &[&account_id]);
                let allowed = matches!((conn.as_ref(), row),
                    (Some(c), Some(r)) if c.owner.is_some()
                        && r["owner"].as_str() == c.owner.as_deref());
                if !allowed {
                    log::warn!("拒绝执行者 {executor_id} 绑定账号 {account_id}（归属不匹配）");
                    return;
                }
                self.bind(account_id, executor_id);
                db::execute(&self.db,
                    "UPDATE accounts SET status='online', last_error=NULL, \
                     updated_at=datetime('now','localtime') WHERE id=?", &[&account_id]);
            }
            MSG_UNBINDING => {
                let account_id = msg["account_id"].as_i64().unwrap_or(0);
                self.unbind(account_id, executor_id);
                db::execute(&self.db,
                    "UPDATE accounts SET status='idle', updated_at=datetime('now','localtime') \
                     WHERE id=? AND status='online'", &[&account_id]);
            }
            MSG_TASK_UPDATE => {
                self.on_task_update(executor_id, msg);
            }
            other => { log::debug!("执行者 {executor_id} 未知消息: {other}"); }
        }
    }

    fn sync_worker_accounts(&self, executor_id: &str, value: &Value) {
        let Some(owner) = crate::users::user_of_executor(&self.db, executor_id) else { return };
        if !crate::users::has_active_term(&self.db, &owner) { return; }
        let accounts = value.as_array().cloned().unwrap_or_default();
        let mut seen = Vec::new();
        for account in accounts {
            let account_name = account["account_name"].as_str().unwrap_or("").trim();
            let worker_key = account["worker_key"].as_str().unwrap_or("").trim();
            if account_name.is_empty() || worker_key.is_empty() { continue; }
            seen.push(worker_key.to_string());
            db::execute(&self.db,
                "INSERT INTO accounts(username, owner, executor_id, external_id, enabled) VALUES(?,?,?,?,1) \
                 ON CONFLICT(executor_id, external_id) WHERE external_id<>'' DO UPDATE SET username=excluded.username, \
                 owner=excluded.owner, enabled=1, updated_at=datetime('now','localtime')",
                &[&account_name, &owner, &executor_id, &worker_key]);
        }
        let existing = db::fetch_all(&self.db,
            "SELECT id, external_id FROM accounts WHERE executor_id=? AND owner=? AND external_id<>''",
            &[&executor_id, &owner]);
        for row in existing {
            let external = row["external_id"].as_str().unwrap_or("");
            if !seen.iter().any(|value| value == external) {
                let id = row["id"].as_i64().unwrap_or(0);
                db::execute(&self.db,
                    "UPDATE accounts SET enabled=0, status='idle', username='', updated_at=datetime('now','localtime') WHERE id=?",
                    &[&id]);
                db::execute(&self.db, "DELETE FROM inventory_items WHERE account_id=?", &[&id]);
            }
        }
    }

    fn on_task_update(self: &Arc<Self>, executor_id: &str, msg: &Value) {
        let task_id = msg["task_id"].as_i64().unwrap_or(0);
        let status = msg["status"].as_str().unwrap_or("");
        if task_id == 0 || !matches!(status, "running" | "done" | "failed") {
            return;
        }
        let result = &msg["result"];
        db::execute(&self.db,
            "UPDATE tasks SET status=?, message=?, result=?, \
             updated_at=datetime('now','localtime') WHERE id=?",
            &[&status, &msg["message"].as_str().unwrap_or("").to_string(),
              &result.to_string(), &task_id]);
        // 执行日志 → op_logs
        let account_id = msg["account_id"].as_i64();
        let username = msg["username"].as_str();
        if let Some(logs) = msg["logs"].as_array() {
            for entry in logs {
                db::add_log(&self.db, account_id, username,
                            entry["action"].as_str().unwrap_or("task"),
                            entry["level"].as_str().unwrap_or("info"),
                            entry["detail"].as_str().unwrap_or(""));
            }
        }
        // 背包结果落库
        if status == "done" {
            if let Some(items) = result.get("items").and_then(|v| v.as_array()) {
                self.save_inventory_items(account_id.unwrap_or(0), items);
            }
        }
        log::info!("任务 {task_id} 状态: {status} ({})", msg["message"].as_str().unwrap_or(""));
        let _ = executor_id;

        // 同步账号状态（login 任务）
        if let Some(task_row) = db::fetch_one(&self.db,
            "SELECT action, owner FROM tasks WHERE id=?", &[&task_id]) {
            if task_row["action"].as_str() == Some("login") {
                let acc = msg["account_id"].as_i64().unwrap_or(0);
                if status == "done" {
                    db::execute(&self.db,
                        "UPDATE accounts SET status='online', last_error=NULL, \
                         updated_at=datetime('now','localtime') WHERE id=?", &[&acc]);
                } else if status == "failed" {
                    db::execute(&self.db,
                        "UPDATE accounts SET status='error', last_error=?, \
                         updated_at=datetime('now','localtime') WHERE id=?",
                        &[&msg["message"].as_str().unwrap_or("").to_string(), &acc]);
                }
            }
        }
    }

    fn save_inventory_items(&self, account_id: i64, items: &[Value]) {
        db::execute(&self.db, "DELETE FROM inventory_items WHERE account_id=?", &[&account_id]);
        for it in items {
            let s_of = |k: &str| it[k].as_str().unwrap_or("").to_string();
            let i_of = |k: &str| it[k].as_i64().unwrap_or(0);
            db::execute(&self.db,
                "INSERT INTO inventory_items(account_id, spec_id, item_id, name, res_id, \
                 category, num, index_slot, quality, extra, updated_at) \
                 VALUES(?,?,?,?,?,?,?,?,?,?,datetime('now','localtime')) \
                 ON CONFLICT(account_id, spec_id) DO UPDATE SET \
                 item_id=excluded.item_id, name=excluded.name, res_id=excluded.res_id, \
                 category=excluded.category, num=excluded.num, \
                 index_slot=excluded.index_slot, updated_at=excluded.updated_at",
                &[&account_id,
                  &s_of("spec_id"), &i_of("item_id"), &s_of("name"), &i_of("res_id"),
                  &s_of("category"), &i_of("num"), &i_of("index_slot"), &i_of("quality"),
                  &s_of("extra")]);
        }
    }

    /// 心跳 + 超时标记 + pending 重分发。
    pub async fn background_loop(self: Arc<Self>) {
        loop {
            // 心跳
            let conns: Vec<ExecutorConn> = self.executors.lock().unwrap().values().cloned().collect();
            for c in conns {
                if c.online() {
                    c.send(json!({"type": MSG_PING}));
                } else {
                    self.unregister(&c.executor_id);
                }
            }
            // 超时任务（数据库存 localtime 字符串，用本地时间对齐）
            let cutoff = chrono::Local::now() - chrono::Duration::seconds(TASK_TIMEOUT_SEC);
            let cutoff_str = cutoff.format("%Y-%m-%d %H:%M:%S").to_string();
            let stale = db::fetch_all(&self.db,
                "SELECT id FROM tasks WHERE status IN ('dispatched','running') AND updated_at < ?",
                &[&cutoff_str]);
            for t in &stale {
                db::execute(&self.db,
                    "UPDATE tasks SET status=?, message=?, updated_at=datetime('now','localtime') WHERE id=?",
                    &[&TASK_FAILED, &format!("任务超时（>{TASK_TIMEOUT_SEC}s）"),
                      &t["id"].as_i64().unwrap_or(0)]);
            }
            if !stale.is_empty() {
                log::warn!("标记 {} 个超时任务失败", stale.len());
            }
            // pending 重分发
            let pending = db::fetch_all(&self.db,
                "SELECT id, account_id, action, params, owner, executor_id \
                 FROM tasks WHERE status='pending' ORDER BY id LIMIT 20", &[]);
            for t in pending {
                self.dispatch_with_credentials(&t);
            }
            tokio::time::sleep(std::time::Duration::from_secs(15)).await;
        }
    }

    pub fn dispatch_with_credentials(self: &Arc<Self>, task_row: &Value) -> bool {
        let account_id = task_row["account_id"].as_i64().unwrap_or(0);
        let Some(acc) = db::fetch_one(&self.db,
            "SELECT username, external_id, server_id, owner, executor_id FROM accounts WHERE id=? AND enabled=1",
            &[&account_id]) else {
            db::execute(&self.db, "UPDATE tasks SET status=?, message=? WHERE id=?",
                        &[&TASK_FAILED, &"账号不存在", &task_row["id"].as_i64().unwrap_or(0)]);
            return false;
        };
        let mut task = task_row.clone();
        task["owner"] = acc["owner"].clone();
        let username = acc["username"].as_str().unwrap_or("").to_string();
        let credentials = json!({
            "account_key": acc["external_id"],
            "account_name": username,
            "server_id": if acc["server_id"].as_i64().unwrap_or(0) > 0 {
                acc["server_id"].clone()
            } else { json!(1) },
            "token": "",
        });
        task["credentials"] = credentials;
        self.dispatch_task(&task)
    }
}

/// 创建任务并立即分发。
pub async fn create_task(sched: &Arc<Scheduler>, account_id: i64, action: &str,
                         params: &Value, preferred_executor: Option<&str>,
                         owner: &str) -> i64 {
    let task_id = db::execute(&sched.db,
        "INSERT INTO tasks(account_id, action, params, owner) VALUES(?,?,?,?)",
        &[&account_id, &action, &params.to_string(), &owner]);
    let Some(mut row) = db::fetch_one(&sched.db,
        "SELECT id, account_id, action, params, executor_id FROM tasks WHERE id=?",
        &[&task_id]) else { return task_id };
    row["owner"] = json!(owner);
    row["preferred_executor"] = preferred_executor.map(|s| json!(s)).unwrap_or(Value::Null);
    sched.dispatch_with_credentials(&row);
    task_id
}
