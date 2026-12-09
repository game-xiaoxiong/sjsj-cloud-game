"""共享只读数据库访问（主库由总控服务写入，Web 仅渲染查询）+ 官方服务器列表。"""
from __future__ import annotations

import json
import time
from typing import Any

import aiosqlite

from . import config


async def fetch_all(query: str, args: tuple = ()) -> list[dict[str, Any]]:
    db = await aiosqlite.connect(config.DB_PATH)
    db.row_factory = aiosqlite.Row
    try:
        cur = await db.execute(query, args)
        return [dict(r) for r in await cur.fetchall()]
    finally:
        await db.close()


async def fetch_one(query: str, args: tuple = ()) -> dict[str, Any] | None:
    rows = await fetch_all(query, args)
    return rows[0] if rows else None


# ---------------------------------------------------------------------------
# 官方服务器列表（与执行者共用 data/servers.json 缓存格式）
# ---------------------------------------------------------------------------
SERVER_XML_URL = "http://sjsj-client.wanwan4399.com/www_sjsj/resource/cfg/server.xml"
SERVER_CACHE_TTL = 6 * 3600

_FALLBACK = {
    "fetched_at": 0,
    "game": [{"id": i, "name": f"区服 {i}",
              "gameIp": f"sj-gs{1 if i <= 10 else 2}.wanwan4399.com",
              "gamePort": 15000 + i} for i in range(1, 17)],
    "login": [{"ip": "sj-login1.wanwan4399.com", "port": 17101}],
}


def _parse_xml(text: str) -> dict[str, Any]:
    """解析官方 server.xml（与 worker/game/services/servers.py 保持一致）。"""
    import xml.etree.ElementTree as ET
    root = ET.fromstring(text)
    games: list[dict[str, Any]] = []
    node = root.find("ServerList")
    if node is not None:
        for s in node.findall("Server"):
            games.append({
                "id": int(s.get("id", 0)), "name": s.get("name", ""),
                "gameIp": s.get("gameIp", ""), "gamePort": int(s.get("gamePort", 0)),
                "chatIp": s.get("chatIp", ""), "chatPort": int(s.get("chatPort", 0)),
            })
    login: list[dict[str, Any]] = []
    node = root.find("LoginServerList")
    if node is not None:
        for s in node.findall("Server"):
            login.append({"ip": s.get("Ip", ""), "port": int(s.get("Port", 0))})
    return {"game": games, "login": login,
            "fetched_at": time.time(), "source": "server.xml"}


async def get_servers() -> dict[str, Any]:
    cache = None
    try:
        cache = json.loads(config.SERVER_CACHE_FILE.read_text("utf-8"))
    except Exception:  # noqa: BLE001
        cache = None
    if cache and time.time() - cache.get("fetched_at", 0) < SERVER_CACHE_TTL:
        return cache
    try:
        import httpx
        async with httpx.AsyncClient(timeout=8.0) as hc:
            r = await hc.get(SERVER_XML_URL)
            if r.status_code == 200 and r.text.strip().startswith("<?xml"):
                data = _parse_xml(r.text)
                if data["game"]:
                    config.SERVER_CACHE_FILE.write_text(
                        json.dumps(data, ensure_ascii=False, indent=2), "utf-8")
                    return data
    except Exception:  # noqa: BLE001
        pass
    return cache or _FALLBACK


async def game_server_list() -> list[dict[str, Any]]:
    """区服下拉列表 [{id, name, gameIp, gamePort}]。"""
    return (await get_servers()).get("game") or _FALLBACK["game"]
