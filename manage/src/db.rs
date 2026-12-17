//! 总控数据库层（移植 db.py，rusqlite 单连接 + Mutex）。
use std::sync::{Arc, Mutex};

use rusqlite::Connection;

use crate::common::data_dir;

pub fn db_path() -> std::path::PathBuf {
    data_dir().join("sjsj_cloud.db")
}

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS users (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    username      TEXT NOT NULL UNIQUE,
    password_salt BLOB NOT NULL,
    password_hash BLOB NOT NULL,
    expired_at    INTEGER NOT NULL DEFAULT 0,
    is_default    INTEGER NOT NULL DEFAULT 0,
    created_at    TEXT NOT NULL DEFAULT (datetime('now','localtime')),
    updated_at    TEXT NOT NULL DEFAULT (datetime('now','localtime'))
);
CREATE TABLE IF NOT EXISTS executor_bindings (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    executor_id TEXT NOT NULL UNIQUE,
    username    TEXT NOT NULL,
    token_hash  TEXT NOT NULL DEFAULT '',
    created_at  TEXT NOT NULL DEFAULT (datetime('now','localtime'))
);
CREATE INDEX IF NOT EXISTS idx_execbind_username ON executor_bindings(username);
CREATE TABLE IF NOT EXISTS accounts (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    username      TEXT NOT NULL,
    remark        TEXT,
    server_id     INTEGER NOT NULL DEFAULT 1,
    gameser_token TEXT,
    player_id     INTEGER,
    player_name   TEXT,
    owner         TEXT NOT NULL DEFAULT 'default',
    executor_id   TEXT,
    external_id   TEXT NOT NULL DEFAULT '',
    enabled       INTEGER NOT NULL DEFAULT 1,
    status        TEXT NOT NULL DEFAULT 'idle',
    last_error    TEXT,
    created_at    TEXT NOT NULL DEFAULT (datetime('now','localtime')),
    updated_at    TEXT NOT NULL DEFAULT (datetime('now','localtime'))
);
CREATE INDEX IF NOT EXISTS idx_accounts_owner ON accounts(owner);
CREATE INDEX IF NOT EXISTS idx_accounts_executor ON accounts(executor_id);
CREATE TABLE IF NOT EXISTS worker_registration_keys (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    key_hash    TEXT NOT NULL UNIQUE,
    username    TEXT NOT NULL,
    expires_at  INTEGER NOT NULL,
    used_at     INTEGER
);
CREATE TABLE IF NOT EXISTS op_logs (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id  INTEGER,
    username    TEXT,
    action      TEXT NOT NULL,
    level       TEXT NOT NULL DEFAULT 'info',
    detail      TEXT,
    created_at  TEXT NOT NULL DEFAULT (datetime('now','localtime'))
);
CREATE INDEX IF NOT EXISTS idx_oplogs_account ON op_logs(account_id);
CREATE INDEX IF NOT EXISTS idx_oplogs_time ON op_logs(created_at);
CREATE TABLE IF NOT EXISTS inventory_items (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id  INTEGER NOT NULL,
    spec_id     TEXT NOT NULL,
    item_id     INTEGER,
    name        TEXT,
    res_id      INTEGER,
    category    TEXT,
    num         INTEGER DEFAULT 0,
    index_slot  INTEGER,
    quality     INTEGER,
    extra       TEXT,
    updated_at  TEXT NOT NULL DEFAULT (datetime('now','localtime')),
    UNIQUE(account_id, spec_id)
);
CREATE INDEX IF NOT EXISTS idx_inv_account ON inventory_items(account_id);
CREATE TABLE IF NOT EXISTS icon_cache (
    res_id      INTEGER PRIMARY KEY,
    item_id     INTEGER,
    name        TEXT,
    file_path   TEXT,
    source_url  TEXT,
    status      TEXT NOT NULL DEFAULT 'pending',
    fetched_at  TEXT,
    created_at  TEXT NOT NULL DEFAULT (datetime('now','localtime'))
);
CREATE TABLE IF NOT EXISTS tasks (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id    INTEGER NOT NULL,
    action        TEXT NOT NULL,
    params        TEXT,
    status        TEXT NOT NULL DEFAULT 'pending',
    executor_id   TEXT,
    owner         TEXT NOT NULL DEFAULT '',
    message       TEXT,
    result        TEXT,
    created_at    TEXT NOT NULL DEFAULT (datetime('now','localtime')),
    updated_at    TEXT NOT NULL DEFAULT (datetime('now','localtime'))
);
CREATE INDEX IF NOT EXISTS idx_tasks_account ON tasks(account_id);
CREATE INDEX IF NOT EXISTS idx_tasks_owner ON tasks(owner);
CREATE INDEX IF NOT EXISTS idx_tasks_status ON tasks(status);
"#;

pub type Db = Arc<Mutex<Connection>>;

pub fn connect() -> Db {
    let conn = Connection::open(db_path()).expect("打开数据库失败");
    conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA busy_timeout=5000;").unwrap();
    Arc::new(Mutex::new(conn))
}

pub fn init_db(db: &Db) {
    let conn = db.lock().unwrap();
    conn.execute_batch(SCHEMA).unwrap();
    for (table, column, definition) in [
        ("executor_bindings", "token_hash", "TEXT NOT NULL DEFAULT ''"),
        ("accounts", "external_id", "TEXT NOT NULL DEFAULT ''"),
    ] {
        let exists = if let Ok(mut stmt) = conn.prepare(&format!("PRAGMA table_info({table})")) {
            match stmt.query_map([], |row| row.get::<_, String>(1)) {
                Ok(rows) => rows.flatten().any(|name| name == column),
                Err(_) => false,
            }
        } else { false };
        if !exists {
            conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {definition}")).unwrap();
        }
    }
    conn.execute_batch("CREATE UNIQUE INDEX IF NOT EXISTS idx_accounts_worker_external \
        ON accounts(executor_id, external_id) WHERE external_id <> '';").unwrap();
    conn.execute("DELETE FROM executor_bindings WHERE id NOT IN \
        (SELECT MIN(id) FROM executor_bindings GROUP BY username)", []).unwrap();
    conn.execute_batch("CREATE UNIQUE INDEX IF NOT EXISTS idx_execbind_one_worker_per_user \
        ON executor_bindings(username);").unwrap();
    // 清除旧版 manage 中保存的游戏登录凭证/token，只保留失效的历史行供任务日志关联。
    conn.execute("UPDATE accounts SET username='', gameser_token=NULL, player_id=NULL, \
        player_name=NULL, enabled=0, executor_id=NULL WHERE external_id=''", []).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(db_path(), std::fs::Permissions::from_mode(0o600));
    }
    log::info!("数据库已初始化: {}", db_path().display());
}

/// 行 → serde_json::Value（按列名）。
pub fn rows_to_json(stmt_rows: &mut rusqlite::Statement<'_>) -> Vec<serde_json::Value> {
    let col_names: Vec<String> = stmt_rows.column_names().iter().map(|s| s.to_string()).collect();
    let mut out = Vec::new();
    let mut rows = stmt_rows.query([]).unwrap();
    while let Ok(Some(row)) = rows.next() {
        let mut obj = serde_json::Map::new();
        for (i, name) in col_names.iter().enumerate() {
            let v = match row.get_ref(i) {
                Ok(rusqlite::types::ValueRef::Null) => serde_json::Value::Null,
                Ok(rusqlite::types::ValueRef::Integer(n)) => serde_json::Value::from(n),
                Ok(rusqlite::types::ValueRef::Real(f)) => serde_json::Value::from(f),
                Ok(rusqlite::types::ValueRef::Text(t)) => {
                    serde_json::Value::from(String::from_utf8_lossy(t).to_string())
                }
                Ok(rusqlite::types::ValueRef::Blob(b)) => {
                    serde_json::Value::from(b.to_vec().iter().map(|x| *x as i64).collect::<Vec<_>>())
                }
                Err(_) => serde_json::Value::Null,
            };
            obj.insert(name.clone(), v);
        }
        out.push(serde_json::Value::Object(obj));
    }
    out
}

pub fn fetch_all(db: &Db, sql: &str, params: &[&dyn rusqlite::ToSql]) -> Vec<serde_json::Value> {
    let conn = db.lock().unwrap();
    let Ok(mut stmt) = conn.prepare(sql) else { return vec![] };
    let _ = params;
    // rusqlite 参数化：使用命名包装（这里 params 为空时直接查询）
    if params.is_empty() {
        rows_to_json(&mut stmt)
    } else {
        let refs: Vec<&dyn rusqlite::ToSql> = params.to_vec();
        let col_names: Vec<String> = stmt.column_names().iter().map(|s| s.to_string()).collect();
        let mut rows = match stmt.query(refs.as_slice()) {
            Ok(r) => r,
            Err(_) => return vec![],
        };
        let mut out = Vec::new();
        while let Ok(Some(row)) = rows.next() {
            let mut obj = serde_json::Map::new();
            for (i, name) in col_names.iter().enumerate() {
                let v = row.get_ref(i).map(|r| match r {
                    rusqlite::types::ValueRef::Null => serde_json::Value::Null,
                    rusqlite::types::ValueRef::Integer(n) => serde_json::Value::from(n),
                    rusqlite::types::ValueRef::Real(f) => serde_json::Value::from(f),
                    rusqlite::types::ValueRef::Text(t) => serde_json::Value::from(
                        String::from_utf8_lossy(t).to_string()),
                    rusqlite::types::ValueRef::Blob(b) => serde_json::Value::from(
                        b.to_vec().iter().map(|x| *x as i64).collect::<Vec<_>>()),
                }).unwrap_or(serde_json::Value::Null);
                obj.insert(name.clone(), v);
            }
            out.push(serde_json::Value::Object(obj));
        }
        out
    }
}

pub fn fetch_one(db: &Db, sql: &str, params: &[&dyn rusqlite::ToSql]) -> Option<serde_json::Value> {
    fetch_all(db, sql, params).into_iter().next()
}

pub fn execute(db: &Db, sql: &str, params: &[&dyn rusqlite::ToSql]) -> i64 {
    let conn = db.lock().unwrap();
    if let Ok(mut stmt) = conn.prepare(sql) {
        let _ = stmt.execute(params);
    }
    conn.last_insert_rowid()
}

pub fn add_log(db: &Db, account_id: Option<i64>, username: Option<&str>,
               action: &str, level: &str, detail: &str) {
    execute(db,
        "INSERT INTO op_logs(account_id, username, action, level, detail) VALUES(?,?,?,?,?)",
        &[&account_id, &username, &action.to_string(), &level, &detail]);
}
