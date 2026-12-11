"""平台用户服务：用户注册、密码校验、JWT 签发与解析、过期/续费管理。

- 内置 default 用户（首次启动生成随机强密码，写入 data/default_password.txt）
- 用户表 users：username / password / expired_at（0 = 永不过期）
- 游戏账号（accounts）不再存游戏密码：worker 本地保存
"""
from __future__ import annotations

import hashlib
import hmac
import logging
import os
import secrets
import time

from .. import common
from . import db

log = logging.getLogger("sjsj.master.users")


# ---------------------------------------------------------------------------
# 密码哈希（PBKDF2）
# ---------------------------------------------------------------------------
def _pbkdf2(password: str, salt: bytes) -> bytes:
    return hashlib.pbkdf2_hmac("sha256", password.encode("utf-8"), salt, 100_000)


def hash_password(password: str) -> tuple[bytes, bytes]:
    salt = b"sjsj" + (time.time_ns() % (2 ** 32)).to_bytes(4, "little")
    return salt, _pbkdf2(password, salt)


def verify_password(password: str, salt: bytes, digest: bytes) -> bool:
    return hmac.compare_digest(_pbkdf2(password, salt), digest)


# ---------------------------------------------------------------------------
# 用户 CRUD
# ---------------------------------------------------------------------------
def _write_default_password_file(password: str) -> None:
    """把随机生成的 default 密码写到仅本机可读的文件，并提示管理员。"""
    path = common.DATA_DIR / "default_password.txt"
    path.write_text(password + "\n", encoding="utf-8")
    path.chmod(0o600)
    log.warning("default 用户密码已写入 %s（权限 600），请读取并保管；"
                "也可用环境变量 SJSJ_DEFAULT_PASSWORD 指定固定密码", path)


async def _rotate_default_password() -> None:
    """检测到内置弱口令 default 时，轮换为随机强密码。"""
    password = secrets.token_urlsafe(12)
    salt, digest = hash_password(password)
    await db.execute(
        "UPDATE users SET password_salt=?, password_hash=?, "
        "updated_at=datetime('now','localtime') WHERE username=?",
        (salt, digest, common.DEFAULT_USERNAME))
    _write_default_password_file(password)
    log.warning("default 用户仍在使用内置弱口令，已自动轮换为随机密码")


async def ensure_default_user() -> None:
    """启动时确保 default 用户存在（无过期时间），并消除公开弱口令。"""
    env_pwd = os.environ.get("SJSJ_DEFAULT_PASSWORD", "").strip()
    rows = await db.fetch_all("SELECT id FROM users WHERE username=?",
                              (common.DEFAULT_USERNAME,))
    if rows:
        if not env_pwd:
            row = await db.fetch_one(
                "SELECT password_salt, password_hash FROM users WHERE username=?",
                (common.DEFAULT_USERNAME,))
            if row and verify_password(common.DEFAULT_PASSWORD,
                                       row["password_salt"], row["password_hash"]):
                await _rotate_default_password()
        return
    password = env_pwd or secrets.token_urlsafe(12)
    salt, digest = hash_password(password)
    await db.execute(
        "INSERT INTO users(username, password_salt, password_hash, expired_at, "
        "is_default, created_at, updated_at) VALUES(?,?,?,0,1,datetime('now','localtime'),datetime('now','localtime'))",
        (common.DEFAULT_USERNAME, salt, digest),
    )
    if not env_pwd:
        _write_default_password_file(password)
    log.info("已创建 default 用户（无过期时间）")


async def get_user(username: str) -> dict | None:
    return await db.fetch_one("SELECT * FROM users WHERE username=?", (username,))


async def authenticate(username: str, password: str) -> dict | None:
    """密码校验 + 过期判断。成功返回用户行，否则 None。"""
    user = await get_user(username)
    if not user:
        return None
    if not verify_password(password, user["password_salt"], user["password_hash"]):
        return None
    if user["expired_at"] and user["expired_at"] < time.time():
        return None
    return user


async def create_user(username: str, password: str, expired_at: float | None) -> dict:
    """创建新用户（default 账号调用）。expired_at=None 表示永不过期。"""
    user = await get_user(username)
    if user:
        raise ValueError("用户已存在")
    salt, digest = hash_password(password)
    await db.execute(
        "INSERT INTO users(username, password_salt, password_hash, expired_at, "
        "is_default, created_at, updated_at) VALUES(?,?,?,?,0,datetime('now','localtime'),datetime('now','localtime'))",
        (username, salt, digest, int(expired_at) if expired_at else 0),
    )
    return await get_user(username)  # type: ignore[return-value]


async def update_expiration(username: str, expired_at: float | None) -> dict | None:
    """改用户过期时间（0 = 永不过期；None = 永不过期）。default 调用。"""
    user = await get_user(username)
    if not user:
        return None
    await db.execute(
        "UPDATE users SET expired_at=?, updated_at=datetime('now','localtime') WHERE id=?",
        (int(expired_at) if expired_at else 0, user["id"]),
    )
    return await get_user(username)


async def user_status(username: str) -> dict:
    """返回 {username, is_default, expired_at, expired}。expired_at=0 永不过期。"""
    user = await get_user(username)
    if not user:
        return {"username": username, "exists": False}
    expired_at = user["expired_at"] or 0
    expired = bool(expired_at and expired_at < time.time())
    return {
        "username": username,
        "exists": True,
        "is_default": bool(user["is_default"]),
        "expired_at": expired_at,
        "expired": expired,
    }


# ---------------------------------------------------------------------------
# 执行者（电脑）绑定
# ---------------------------------------------------------------------------
async def bind_executor(username: str, executor_id: str) -> None:
    """把执行者 UUID 绑到当前平台账号（一个执行者只能绑一个用户）。"""
    user = await get_user(username)
    if not user:
        raise ValueError("用户不存在")
    existing = await db.fetch_one(
        "SELECT username FROM executor_bindings WHERE executor_id=?", (executor_id,))
    if existing and existing["username"] != username:
        raise ValueError(f"执行者 {executor_id} 已绑定到用户 {existing['username']}")
    await db.execute(
        "INSERT INTO executor_bindings(executor_id, username, created_at) "
        "VALUES(?,?,datetime('now','localtime')) ON CONFLICT(executor_id) DO UPDATE SET "
        "username=excluded.username, created_at=excluded.created_at",
        (executor_id, username),
    )


async def unbind_executor(username: str, executor_id: str) -> None:
    await db.execute(
        "DELETE FROM executor_bindings WHERE executor_id=? AND username=?",
        (executor_id, username),
    )


async def list_executors_for_user(username: str) -> list[dict]:
    rows = await db.fetch_all(
        "SELECT * FROM executor_bindings WHERE username=?", (username,))
    return rows


async def user_of_executor(executor_id: str) -> str | None:
    row = await db.fetch_one(
        "SELECT username FROM executor_bindings WHERE executor_id=?", (executor_id,))
    return row["username"] if row else None
