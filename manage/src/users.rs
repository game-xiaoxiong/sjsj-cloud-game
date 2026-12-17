//! 平台用户服务（移植 users.py）：PBKDF2 密码 + default 用户 + 执行者绑定。
use serde_json::Value;

use crate::common::*;
use crate::db::{self, Db};

// ---------------------------------------------------------------------------
// PBKDF2-HMAC-SHA256（100k 迭代，与 Python hashlib.pbkdf2_hmac 一致）
// ---------------------------------------------------------------------------
fn pbkdf2_sha256(password: &[u8], salt: &[u8], iterations: u32) -> Vec<u8> {
    // 标准 PBKDF2（与 Python hashlib.pbkdf2_hmac('sha256', ..., 100000) 一致）
    // U_1 = HMAC(P, S || INT(1))，U_i = HMAC(P, U_{i-1})，dklen=32 单块
    use hmac::{Hmac, Mac};
    use sha2::Sha256;
    type H = Hmac<Sha256>;
    let mut mac = H::new_from_slice(password).unwrap();
    mac.update(salt);
    mac.update(&[0, 0, 0, 1]); // 块序号 INT(1)：标准 PBKDF2 要求
    let mut u = mac.finalize().into_bytes().to_vec();
    let mut out = u.clone();
    for _ in 1..iterations {
        let mut mac = H::new_from_slice(password).unwrap();
        mac.update(&u);
        u = mac.finalize().into_bytes().to_vec();
        for (o, x) in out.iter_mut().zip(u.iter()) {
            *o ^= x;
        }
    }
    out
}

pub fn hash_password(password: &str) -> (Vec<u8>, Vec<u8>) {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64).unwrap_or(0);
    let mut salt = b"sjsj".to_vec();
    salt.extend_from_slice(&(t % (1 << 32)).to_le_bytes());
    let digest = pbkdf2_sha256(password.as_bytes(), &salt, 100_000);
    (salt, digest)
}

pub fn verify_password(password: &str, salt: &[u8], digest: &[u8]) -> bool {
    let computed = pbkdf2_sha256(password.as_bytes(), salt, 100_000);
    // 常数时间比较
    computed.len() == digest.len()
        && computed.iter().zip(digest.iter()).fold(0u8, |a, (x, y)| a | (x ^ y)) == 0
}

pub fn ensure_default_user(db: &Db) {
    let (salt, digest) = hash_password(DEFAULT_USERNAME_PASSWORD);
    db::execute(db,
        "INSERT INTO users(username, password_salt, password_hash, expired_at, is_default, \
         created_at, updated_at) VALUES(?,?,?,0,1,datetime('now','localtime'),datetime('now','localtime')) \
         ON CONFLICT(username) DO UPDATE SET password_salt=excluded.password_salt, \
         password_hash=excluded.password_hash, expired_at=0, is_default=1, \
         updated_at=datetime('now','localtime')",
        &[&DEFAULT_USERNAME, &salt, &digest]);
    // 旧版本可能给 default 绑过 worker；无限期账号不能保留 worker 绑定。
    db::execute(db, "DELETE FROM executor_bindings WHERE username=?", &[&DEFAULT_USERNAME]);
    log::info!("测试账号 default 已就绪（永久有效）");
}

// 内置弱口令（DEFAULT_PASSWORD 常量："default"）
const DEFAULT_USERNAME_PASSWORD: &str = "default";

pub fn authenticate(db: &Db, username: &str, password: &str) -> Option<Value> {
    let user = db::fetch_one(db, "SELECT * FROM users WHERE username=?", &[&username])?;
    let salt = blob_of(&user["password_salt"])?;
    let hash = blob_of(&user["password_hash"])?;
    if !verify_password(password, &salt, &hash) {
        return None;
    }
    let expired = user["expired_at"].as_i64().unwrap_or(0);
    if expired > 0 && expired < now_ts() {
        return None;
    }
    Some(user)
}

fn blob_of(v: &Value) -> Option<Vec<u8>> {
    v.as_array().map(|a| a.iter().filter_map(|x| x.as_i64().map(|b| b as u8)).collect())
}

pub fn get_user(db: &Db, username: &str) -> Option<Value> {
    db::fetch_one(db, "SELECT * FROM users WHERE username=?", &[&username])
}

/// 只有设置了未来到期时间的用户可以把任务或凭据下发给 worker。
pub fn has_active_term(db: &Db, username: &str) -> bool {
    get_user(db, username).and_then(|u| u["expired_at"].as_i64())
        .is_some_and(|expired_at| expired_at > now_ts())
}

pub fn user_of_executor(db: &Db, executor_id: &str) -> Option<String> {
    db::fetch_one(db, "SELECT username FROM executor_bindings WHERE executor_id=?",
                  &[&executor_id])
        .and_then(|r| r["username"].as_str().map(|s| s.to_string()))
}

pub fn bind_executor(db: &Db, username: &str, executor_id: &str) -> Result<(), String> {
    if !has_active_term(db, username) {
        return Err("账号没有有效期限，不能绑定 worker；请使用有期限的账号".into());
    }
    if let Some(existing) = user_of_executor(db, executor_id) {
        if existing != username {
            return Err(format!("执行者 {executor_id} 已绑定到用户 {existing}"));
        }
    }
    if let Some(existing) = db::fetch_one(db, "SELECT executor_id FROM executor_bindings WHERE username=?", &[&username]) {
        if existing["executor_id"].as_str() != Some(executor_id) {
            return Err(format!("账号 {username} 已绑定 worker {}", existing["executor_id"].as_str().unwrap_or("")));
        }
        return Ok(());
    }
    db::execute(db,
        "INSERT INTO executor_bindings(executor_id, username, created_at) VALUES(?,?,datetime('now','localtime'))",
        &[&executor_id, &username]);
    Ok(())
}

pub fn list_executors_for_user(db: &Db, username: &str) -> Vec<Value> {
    db::fetch_all(db, "SELECT executor_id, username, created_at FROM executor_bindings WHERE username=?", &[&username])
}

pub fn create_user(db: &Db, username: &str, password: &str, expired_at: Option<i64>) -> Result<Value, String> {
    if get_user(db, username).is_some() {
        return Err("用户已存在".into());
    }
    if username.len() < 2 || password.len() < 4 {
        return Err("用户名至少 2 位、密码至少 4 位".into());
    }
    let (salt, digest) = hash_password(password);
    let exp = expired_at.unwrap_or(0);
    db::execute(db,
        "INSERT INTO users(username, password_salt, password_hash, expired_at, is_default, \
         created_at, updated_at) VALUES(?,?,?,?,0,datetime('now','localtime'),datetime('now','localtime'))",
        &[&username, &salt, &digest, &exp]);
    get_user(db, username).ok_or_else(|| "创建失败".into())
}

pub fn update_expiration(db: &Db, username: &str, expired_at: i64) -> Option<Value> {
    let user = get_user(db, username)?;
    db::execute(db, "UPDATE users SET expired_at=?, updated_at=datetime('now','localtime') WHERE id=?",
                &[&expired_at, &user["id"].as_i64().unwrap_or(0)]);
    get_user(db, username)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn memory_db() -> Db {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE users (
            id INTEGER PRIMARY KEY, username TEXT UNIQUE NOT NULL, password_salt BLOB NOT NULL,
            password_hash BLOB NOT NULL, expired_at INTEGER NOT NULL DEFAULT 0,
            is_default INTEGER NOT NULL DEFAULT 0,
            created_at TEXT NOT NULL DEFAULT '', updated_at TEXT NOT NULL DEFAULT ''
        ); CREATE TABLE executor_bindings (
            id INTEGER PRIMARY KEY, executor_id TEXT UNIQUE NOT NULL, username TEXT NOT NULL,
            created_at TEXT NOT NULL DEFAULT ''
        );") .unwrap();
        Arc::new(Mutex::new(conn))
    }

    #[test]
    fn pbkdf2_kat() {
        // 已知向量（RFC 6070 是 HMAC-SHA1；此处自校验长度与确定性）
        let a = pbkdf2_sha256(b"pass", b"salt", 1000);
        let b = pbkdf2_sha256(b"pass", b"salt", 1000);
        assert_eq!(a, b);
        assert_eq!(a.len(), 32);
    }

    #[test]
    fn password_roundtrip() {
        let (salt, hash) = hash_password("secret");
        assert!(verify_password("secret", &salt, &hash));
        assert!(!verify_password("wrong", &salt, &hash));
    }

    #[test]
    fn default_test_account_is_fixed_and_permanent() {
        let db = memory_db();
        ensure_default_user(&db);
        assert!(authenticate(&db, "default", "default").is_some());
        let (salt, hash) = hash_password("changed");
        db::execute(&db,
            "UPDATE users SET password_salt=?, password_hash=?, expired_at=123, is_default=0 WHERE username=?",
            &[&salt, &hash, &DEFAULT_USERNAME]);
        ensure_default_user(&db);
        assert!(authenticate(&db, "default", "default").is_some());
        let row = get_user(&db, "default").unwrap();
        assert_eq!(row["expired_at"].as_i64(), Some(0));
        assert_eq!(row["is_default"].as_i64(), Some(1));
    }

    #[test]
    fn only_finite_unexpired_users_can_bind_workers() {
        let db = memory_db();
        ensure_default_user(&db);
        assert!(!has_active_term(&db, "default"));
        assert!(bind_executor(&db, "default", "exec-default").is_err());
        let expiry = now_ts() + 3600;
        create_user(&db, "trial", "pass", Some(expiry)).unwrap();
        assert!(has_active_term(&db, "trial"));
        assert!(bind_executor(&db, "trial", "exec-trial").is_ok());
        assert!(bind_executor(&db, "trial", "exec-trial-2").is_err());
        create_user(&db, "trial-two", "pass", Some(expiry)).unwrap();
        assert!(bind_executor(&db, "trial-two", "exec-trial").is_err());
        update_expiration(&db, "trial", 0).unwrap();
        assert!(!has_active_term(&db, "trial"));
        assert!(bind_executor(&db, "trial", "exec-trial-2").is_err());
    }
}
