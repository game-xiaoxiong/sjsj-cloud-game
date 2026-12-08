"""SQLite 数据库层：建表、迁移与基础访问（async，基于 aiosqlite）。"""
from __future__ import annotations

import logging
from typing import Any

import aiosqlite

from . import config

log = logging.getLogger("sjsj.db")

SCHEMA = """
-- 账号
CREATE TABLE IF NOT EXISTS accounts (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    username      TEXT NOT NULL,                 -- 4399 账号/用户名
    password      TEXT,                          -- 密码（本地明文，注意安全）
    remark        TEXT,                          -- 备注
    server_id     INTEGER NOT NULL DEFAULT 1,    -- 区服 id（host/port 由 server.xml 自动解析）
    server_host   TEXT,                          -- 历史字段（兼容保留，不再需要填写）
    server_port   INTEGER,                       -- 历史字段（兼容保留，不再需要填写）
    gameser_token TEXT,                          -- 进游戏服 token（登录后缓存）
    player_id     INTEGER,                       -- 角色 id（登录后回填）
    player_name   TEXT,
    enabled       INTEGER NOT NULL DEFAULT 1,    -- 是否启用
    status        TEXT NOT NULL DEFAULT 'idle',  -- idle/connecting/online/error
    last_error    TEXT,
    created_at    TEXT NOT NULL DEFAULT (datetime('now','localtime')),
    updated_at    TEXT NOT NULL DEFAULT (datetime('now','localtime'))
);

-- 操作日志
CREATE TABLE IF NOT EXISTS op_logs (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id  INTEGER,                        -- 关联账号（可空=系统级）
    username    TEXT,
    action      TEXT NOT NULL,                  -- 动作：login/soulcatch/inventory/...
    level       TEXT NOT NULL DEFAULT 'info',   -- info/success/warn/error
    detail      TEXT,                           -- 详情（JSON 或文本）
    created_at  TEXT NOT NULL DEFAULT (datetime('now','localtime'))
);
CREATE INDEX IF NOT EXISTS idx_oplogs_account ON op_logs(account_id);
CREATE INDEX IF NOT EXISTS idx_oplogs_time ON op_logs(created_at);

-- 背包材料快照（每个账号一份最新）
CREATE TABLE IF NOT EXISTS inventory_items (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id  INTEGER NOT NULL,
    spec_id     TEXT NOT NULL,                  -- 物品唯一 specId（协议里的 key）
    item_id     INTEGER,                        -- 物品模板 id
    name        TEXT,                           -- 物品名（协议下发）
    res_id      INTEGER,                        -- 图标资源 id（icon_<resId>）
    category    TEXT,                           -- backpack/equipment/fashion/treasure
    num         INTEGER DEFAULT 0,              -- 数量/堆叠
    index_slot  INTEGER,                        -- 格子
    quality     INTEGER,                        -- 品质
    extra       TEXT,                           -- 其他字段 JSON
    updated_at  TEXT NOT NULL DEFAULT (datetime('now','localtime')),
    UNIQUE(account_id, spec_id)
);
CREATE INDEX IF NOT EXISTS idx_inv_account ON inventory_items(account_id);

-- 图标缓存：resId -> 本地文件
CREATE TABLE IF NOT EXISTS icon_cache (
    res_id      INTEGER PRIMARY KEY,            -- icon_<resId>
    item_id     INTEGER,
    name        TEXT,
    file_path   TEXT,                           -- 本地缓存相对路径
    source_url  TEXT,                           -- 来源（首次下载地址）
    status      TEXT NOT NULL DEFAULT 'pending',-- pending/ok/failed/placeholder
    fetched_at  TEXT,
    created_at  TEXT NOT NULL DEFAULT (datetime('now','localtime'))
);
"""


async def connect_db() -> aiosqlite.Connection:
    db = await aiosqlite.connect(config.DB_PATH)
    db.row_factory = aiosqlite.Row
    await db.executescript("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON;")
    return db


async def init_db() -> None:
    db = await connect_db()
    try:
        await db.executescript(SCHEMA)
        # 迁移：旧库补 server_id 列
        cols = {r[1] for r in await (await db.execute("PRAGMA table_info(accounts)")).fetchall()}
        if "server_id" not in cols:
            await db.execute("ALTER TABLE accounts ADD COLUMN server_id INTEGER NOT NULL DEFAULT 1")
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
        rows = await cur.fetchall()
        return [dict(r) for r in rows]
    finally:
        await db.close()


async def fetch_one(query: str, args: tuple = ()) -> dict[str, Any] | None:
    rows = await fetch_all(query, args)
    return rows[0] if rows else None


async def execute(query: str, args: tuple = ()) -> int:
    """执行写操作，返回 lastrowid。"""
    db = await connect_db()
    try:
        cur = await db.execute(query, args)
        await db.commit()
        return cur.lastrowid or 0
    finally:
        await db.close()
