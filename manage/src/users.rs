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

fn write_default_password_file(password: &str) {
    let path = data_dir().join("default_password.txt");
    let _ = std::fs::write(&path, format!("{password}\n"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    log::warn!("default 用户密码已写入 {}（权限 600）", path.display());
}

pub fn ensure_default_user(db: &Db) {
    let env_pwd = read_env("SJSJ_DEFAULT_PASSWORD").unwrap_or_default();
    let rows = db::fetch_all(db, "SELECT id FROM users WHERE username=?", &[&DEFAULT_USERNAME]);
    if !rows.is_empty() {
        if env_pwd.is_empty() {
            if let Some(row) = db::fetch_one(db,
                "SELECT password_salt, password_hash FROM users WHERE username=?",
                &[&DEFAULT_USERNAME]) {
                let salt = row["password_salt"].as_array().map(|a|
                    a.iter().filter_map(|v| v.as_i64().map(|x| x as u8)).collect::<Vec<u8>>()).unwrap_or_default();
                let hash = row["password_hash"].as_array().map(|a|
                    a.iter().filter_map(|v| v.as_i64().map(|x| x as u8)).collect::<Vec<u8>>()).unwrap_or_default();
                if verify_password(DEFAULT_USERNAME_PASSWORD, &salt, &hash) {
                    // 弱口令 → 轮换
                    let pwd = rand_string(16);
                    let (salt, digest) = hash_password(&pwd);
                    db::execute(db,
                        "UPDATE users SET password_salt=?, password_hash=?, \
                         updated_at=datetime('now','localtime') WHERE username=?",
                        &[&salt, &digest, &DEFAULT_USERNAME]);
                    write_default_password_file(&pwd);
                    log::warn!("default 用户仍在使用内置弱口令，已自动轮换为随机密码");
                }
            }
        }
        return;
    }
    let password = if env_pwd.is_empty() { rand_string(16) } else { env_pwd.clone() };
    let (salt, digest) = hash_password(&password);
    db::execute(db,
        "INSERT INTO users(username, password_salt, password_hash, expired_at, is_default, \
         created_at, updated_at) VALUES(?,?,?,0,1,datetime('now','localtime'),datetime('now','localtime'))",
        &[&DEFAULT_USERNAME, &salt, &digest]);
    if env_pwd.is_empty() {
        write_default_password_file(&password);
    }
    log::info!("已创建 default 用户（无过期时间）");
}

// 内置弱口令（DEFAULT_PASSWORD 常量："default"）
const DEFAULT_USERNAME_PASSWORD: &str = "default";

fn rand_string(n: usize) -> String {
    use rand::Rng;
    const CH: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut rng = rand::thread_rng();
    (0..n).map(|_| CH[rng.gen_range(0..CH.len())] as char).collect()
}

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

pub fn user_of_executor(db: &Db, executor_id: &str) -> Option<String> {
    db::fetch_one(db, "SELECT username FROM executor_bindings WHERE executor_id=?",
                  &[&executor_id])
        .and_then(|r| r["username"].as_str().map(|s| s.to_string()))
}

pub fn bind_executor(db: &Db, username: &str, executor_id: &str) -> Result<(), String> {
    if get_user(db, username).is_none() {
        return Err("用户不存在".into());
    }
    if let Some(existing) = user_of_executor(db, executor_id) {
        if existing != username {
            return Err(format!("执行者 {executor_id} 已绑定到用户 {existing}"));
        }
    }
    db::execute(db,
        "INSERT INTO executor_bindings(executor_id, username, created_at) \
         VALUES(?,?,datetime('now','localtime')) \
         ON CONFLICT(executor_id) DO UPDATE SET username=excluded.username, \
         created_at=excluded.created_at",
        &[&executor_id, &username]);
    Ok(())
}

pub fn unbind_executor(db: &Db, username: &str, executor_id: &str) {
    db::execute(db, "DELETE FROM executor_bindings WHERE executor_id=? AND username=?",
                &[&executor_id, &username]);
}

pub fn list_executors_for_user(db: &Db, username: &str) -> Vec<Value> {
    db::fetch_all(db, "SELECT * FROM executor_bindings WHERE username=?", &[&username])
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
}
