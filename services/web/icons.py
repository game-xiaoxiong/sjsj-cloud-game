"""材料图标缓存服务。

图标来源说明（逆向结论）：
  物品图标在客户端是 icon_<resId>，内嵌于 Flash 资源库 swf（由 IconPackage 渲染），
  客户端源码里没有独立的图标 PNG URL。因此"首次从服务器下载"需要一个可访问的
  图标资源地址。本服务实现完整的缓存框架：
    - 首次：尝试从配置的 base_url 拼接下载 resId 对应图片，成功则落盘 + 记 ok
    - 失败/无地址：生成占位图标（SVG，按物品名首字 + 品质配色），记 placeholder
    - 再次访问：直接读本地缓存文件，不再加载

base_url 支持后续填入真实资源站（如 4399 静态资源 CDN 的 icon swf/图集），
只要能按 resId 定位到图片，下载逻辑无需改动。
"""
from __future__ import annotations

import hashlib
import logging
import time
from pathlib import Path

import httpx

from . import config

import aiosqlite


async def _icon_db() -> aiosqlite.Connection:
    """图标缓存登记表连接（icon_cache 归 Web 服务管理，WAL 并发安全）。"""
    db = await aiosqlite.connect(config.DB_PATH)
    db.row_factory = aiosqlite.Row
    await db.execute("PRAGMA journal_mode=WAL")
    await db.execute("PRAGMA busy_timeout=5000")
    return db

log = logging.getLogger("sjsj.icons")

# 品质配色（清新风格）
QUALITY_COLORS = ["#b8c4d0", "#7ec97e", "#5aa9e6", "#a98ee6", "#f0a04b", "#f2635f"]
PLACEHOLDER_SVG = """<svg xmlns='http://www.w3.org/2000/svg' width='64' height='64' viewBox='0 0 64 64'>
<rect width='64' height='64' rx='12' fill='{bg}'/>
<text x='32' y='42' font-family='sans-serif' font-size='30' font-weight='600'
 fill='#ffffff' text-anchor='middle'>{ch}</text></svg>"""


def icon_url(res_id: int) -> str:
    """按 resId 拼接图标下载地址（默认留空表示无可用资源站，走占位）。"""
    base = getattr(config, "ICON_BASE_URL", "").rstrip("/")
    if not base:
        return ""
    return f"{base}/{res_id}.png"


def _placeholder(res_id: int, name: str, quality: int = 0) -> bytes:
    ch = (name[:1] if name else "?") or "?"
    color = QUALITY_COLORS[quality % len(QUALITY_COLORS)]
    return PLACEHOLDER_SVG.format(bg=color, ch=ch).encode("utf-8")


def _local_path(res_id: int) -> Path:
    return config.ICON_CACHE_DIR / f"icon_{res_id}.bin"


async def get_icon(res_id: int, name: str = "", quality: int = 0,
                   fetch: bool = True) -> dict:
    """返回图标缓存记录；本地无缓存时按需下载/占位。"""
    if res_id <= 0:
        res_id = 0
    row = await _db_get(res_id)
    if row and row["status"] in ("ok", "placeholder") and row["file_path"]:
        p = config.ICON_CACHE_DIR / Path(row["file_path"]).name
        if p.exists():
            return row

    data: bytes
    status = "placeholder"
    url = icon_url(res_id)
    if fetch and url and res_id > 0:
        try:
            async with httpx.AsyncClient(timeout=8.0) as hc:
                r = await hc.get(url)
                if r.status_code == 200 and r.content:
                    data = r.content
                    status = "ok"
        except Exception as e:  # noqa: BLE001
            log.debug("图标下载失败 resId=%s: %s", res_id, e)
    if status != "ok":
        data = _placeholder(res_id, name, quality)

    fname = f"icon_{res_id}.bin"
    (config.ICON_CACHE_DIR / fname).write_bytes(data)
    await _db_upsert(res_id, name, fname, url, status)
    return await _db_get(res_id)


async def ensure_icons(items: list[dict], fetch: bool = True) -> None:
    """批量为背包物品生成/缓存图标。"""
    for it in items:
        res_id = int(it.get("res_id") or 0)
        if res_id > 0:
            await get_icon(res_id, it.get("name", ""), int(it.get("quality") or 0), fetch=fetch)


async def _db_get(res_id: int) -> dict | None:
    db = await _icon_db()
    try:
        cur = await db.execute("SELECT * FROM icon_cache WHERE res_id=?", (res_id,))
        r = await cur.fetchone()
        return dict(r) if r else None
    finally:
        await db.close()


async def _db_upsert(res_id: int, name: str, fname: str, url: str, status: str) -> None:
    db = await _icon_db()
    try:
        await db.execute(
            """INSERT INTO icon_cache(res_id, name, file_path, source_url, status, fetched_at)
               VALUES(?,?,?,?,?,datetime('now','localtime'))
               ON CONFLICT(res_id) DO UPDATE SET
                 name=excluded.name, file_path=excluded.file_path,
                 source_url=excluded.source_url, status=excluded.status,
                 fetched_at=excluded.fetched_at""",
            (res_id, name, fname, url, status),
        )
        await db.commit()
    finally:
        await db.close()
