"""总控数据库层：平台用户/执行者绑定/账号/日志/背包/任务（主库，总控独占写，Web 共享只读）。"""
from __future__ import annotations

import logging
from typing import Any

import aiosqlite

from . import config

log = logging.getLogger("sjsj.master.db")

SCHEMA = """
-- 平台用户（JWT 认证；default 无过期时间）
CREATE TABLE IF NOT EXISTS users (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    username      TEXT NOT NULL UNIQUE,
    password_salt BLOB NOT NULL,
    password_hash BLOB NOT NULL,
    expired_at    INTEGER NOT NULL DEFAULT 0,    -- 0 = 永不过期；否则 Unix 秒
    is_default    INTEGER NOT NULL DEFAULT 0,
    created_at    TEXT NOT NULL DEFAULT (datetime('now','localtime')),
    updated_at    TEXT NOT NULL DEFAULT (datetime('now','localtime'))
);

-- 执行者（电脑）与平台账号绑定：一个执行者 UUID 只绑一个用户
CREATE TABLE IF NOT EXISTS executor_bindings (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    executor_id TEXT NOT NULL UNIQUE,
    username    TEXT NOT NULL,
    created_at  TEXT NOT NULL DEFAULT (datetime('now','localtime'))
);
CREATE INDEX IF NOT EXISTS idx_execbind_username ON executor_bindings(username);

-- 游戏账号（worker 侧存密码；manage 只存 username/remark/server_id/owner/executor_id）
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
    enabled       INTEGER NOT NULL DEFAULT 1,
    status        TEXT NOT NULL DEFAULT 'idle',
    last_error    TEXT,
    created_at    TEXT NOT NULL DEFAULT (datetime('now','localtime')),
    updated_at    TEXT NOT NULL DEFAULT (datetime('now','localtime'))
);
CREATE INDEX IF NOT EXISTS idx_accounts_owner ON accounts(owner);
CREATE INDEX IF NOT EXISTS idx_accounts_executor ON accounts(executor_id);

-- 操作日志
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

-- 背包材料快照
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

-- 图标缓存登记（Web 侧维护）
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

-- 任务表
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
"""


async def connect_db() -> aiosqlite.Connection:
    db = await aiosqlite.connect(config.DB_PATH)
    db.row_factory = aiosqlite.Row
    await db.executescript("PRAGMA journal_mode=WAL; PRAGMA busy_timeout=5000;")
    return db


async def init_db() -> None:
    db = await connect_db()
    try:
        await db.executescript(SCHEMA)
        await db.commit()
        # 安全：主库含 gameser_token 等敏感字段，收紧为仅属主可读写
        try:
            config.DB_PATH.chmod(0o600)
        except Exception as e:  # noqa: BLE001
            log.warning("无法收紧数据库文件权限: %s", e)
        log.info("数据库已初始化: %s", config.DB_PATH)
    finally:
        await db.close()


# ---------------------------------------------------------------------------
# 通用辅助
# ---------------------------------------------------------------------------
async def fetch_all(query: str, args: tuple = ()) -> list[dict[str, Any]]:
    db = await connect_db()
    try:
        cur = await db.execute(query, args)
        return [dict(r) for r in await cur.fetchall()]
    finally:
        await db.close()


async def fetch_one(query: str, args: tuple = ()) -> dict[str, Any] | None:
    rows = await fetch_all(query, args)
    return rows[0] if rows else None


async def execute(query: str, args: tuple = ()) -> int:
    db = await connect_db()
    try:
        cur = await db.execute(query, args)
        await db.commit()
        return cur.lastrowid or 0
    finally:
        await db.close()


async def add_log(account_id: int | None, username: str | None,
                  action: str, level: str, detail: str) -> None:
    await execute(
        "INSERT INTO op_logs(account_id, username, action, level, detail) VALUES(?,?,?,?,?)",
        (account_id, username, action, level, detail),
    )
