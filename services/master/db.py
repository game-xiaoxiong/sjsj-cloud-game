"""总控数据库层：账号/日志/背包/任务（主库，总控独占写，Web 共享只读）。"""
from __future__ import annotations

import logging
from typing import Any

import aiosqlite

from . import config

log = logging.getLogger("sjsj.master.db")

SCHEMA = """
-- 账号
CREATE TABLE IF NOT EXISTS accounts (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    username      TEXT NOT NULL,                 -- 4399 账号/用户名
    password      TEXT,                          -- 密码（本地明文，注意安全）
    remark        TEXT,                          -- 备注
    server_id     INTEGER NOT NULL DEFAULT 1,    -- 区服 id（host/port 由 server.xml 自动解析）
    gameser_token TEXT,                          -- 进游戏服 token（登录后缓存）
    player_id     INTEGER,
    player_name   TEXT,
    enabled       INTEGER NOT NULL DEFAULT 1,
    status        TEXT NOT NULL DEFAULT 'idle',  -- idle/online/error
    last_error    TEXT,
    created_at    TEXT NOT NULL DEFAULT (datetime('now','localtime')),
    updated_at    TEXT NOT NULL DEFAULT (datetime('now','localtime'))
);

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

-- 图标缓存登记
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

-- 任务表（三服务架构核心）
CREATE TABLE IF NOT EXISTS tasks (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id  INTEGER NOT NULL,
    action      TEXT NOT NULL,                 -- login / inventory_refresh / soulcatch
    params      TEXT,                          -- 任务参数 JSON
    status      TEXT NOT NULL DEFAULT 'pending',  -- pending/dispatched/running/done/failed
    executor_id TEXT,                          -- 分发到的执行者
    message     TEXT,                          -- 执行者回传的说明
    result      TEXT,                          -- 执行结果 JSON
    created_at  TEXT NOT NULL DEFAULT (datetime('now','localtime')),
    updated_at  TEXT NOT NULL DEFAULT (datetime('now','localtime'))
);
CREATE INDEX IF NOT EXISTS idx_tasks_account ON tasks(account_id);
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
