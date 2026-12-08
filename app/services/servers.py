"""官方生产服务器列表：从资源站 server.xml 自动拉取并解析，带本地缓存 + 内置兜底。

客户端原逻辑（Loading.as:247）：加载 resource/cfg/server.xml，相对 Flash 所在域，
即 http://sjsj-client.wanwan4399.com/www_sjsj/resource/cfg/server.xml。

生产配置实测（2026-12）：
  游戏服 sj-gs1.wanwan4399.com:15001~15010 / sj-gs2.wanwan4399.com:15011~15016
  登录服 sj-login1.wanwan4399.com:17101~17106
"""
from __future__ import annotations

import json
import logging
import time
from typing import Any

import httpx

from .. import config

log = logging.getLogger("sjsj.servers")

# 内置兜底（server.xml 拉取失败时使用；与官方配置一致）
_FALLBACK: dict[str, Any] = {
    "game": [
        {"id": i, "name": f"server_{i}", "gameIp": f"sj-gs{1 if i<=10 else 2}.wanwan4399.com",
         "gamePort": 15000 + i, "chatIp": f"sj-chat{1 if i<=10 else 2}.wanwan4399.com",
         "chatPort": 16000 + i}
        for i in range(1, 17)
    ],
    "login": [
        {"ip": "sj-login1.wanwan4399.com", "port": 17100 + i} for i in range(1, 7)
    ],
    "fetched_at": 0,
    "source": "fallback",
}


def _parse_xml(text: str) -> dict[str, Any]:
    """解析 server.xml（用标准库 xml.etree，兼容 AS3 XML 属性读取）。"""
    import xml.etree.ElementTree as ET
    root = ET.fromstring(text)
    games: list[dict[str, Any]] = []
    node = root.find("ServerList")
    if node is not None:
        for s in node.findall("Server"):
            games.append({
                "id": int(s.get("id", 0)),
                "name": s.get("name", ""),
                "gameIp": s.get("gameIp", ""),
                "gamePort": int(s.get("gamePort", 0)),
                "chatIp": s.get("chatIp", ""),
                "chatPort": int(s.get("chatPort", 0)),
            })
    login: list[dict[str, Any]] = []
    node = root.find("LoginServerList")
    if node is not None:
        for s in node.findall("Server"):
            login.append({"ip": s.get("Ip", ""), "port": int(s.get("Port", 0))})
    return {"game": games, "login": login, "fetched_at": time.time(), "source": "server.xml"}


async def get_servers(force_refresh: bool = False) -> dict[str, Any]:
    """返回生产服务器列表（优先缓存，过期或强制时重新拉取）。"""
    cache = config.SERVER_CACHE_FILE
    if not force_refresh and cache.exists():
        try:
            data = json.loads(cache.read_text("utf-8"))
            if time.time() - data.get("fetched_at", 0) < config.SERVER_CACHE_TTL:
                return data
        except Exception:  # noqa: BLE001
            pass
    try:
        async with httpx.AsyncClient(timeout=8.0) as hc:
            r = await hc.get(config.SERVER_XML_URL)
            if r.status_code == 200 and r.text.strip().startswith("<?xml"):
                data = _parse_xml(r.text)
                if data["game"]:
                    cache.write_text(json.dumps(data, ensure_ascii=False, indent=2), "utf-8")
                    log.info("已拉取官方服务器列表: %d 个游戏服, %d 个登录服",
                             len(data["game"]), len(data["login"]))
                    return data
    except Exception as e:  # noqa: BLE001
        log.warning("拉取 server.xml 失败，使用缓存/内置列表: %s", e)
    if cache.exists():
        try:
            return json.loads(cache.read_text("utf-8"))
        except Exception:  # noqa: BLE001
            pass
    return _FALLBACK


async def game_server(server_id: int) -> tuple[str, int]:
    """按区服 id 返回 (gameIp, gamePort)。找不到则回退第 1 服。"""
    data = await get_servers()
    for s in data["game"]:
        if s["id"] == server_id:
            return s["gameIp"], s["gamePort"]
    first = data["game"][0] if data["game"] else _FALLBACK["game"][0]
    return first["gameIp"], first["gamePort"]


async def login_server(index: int = 0) -> tuple[str, int]:
    """按索引返回登录服 (ip, port)。"""
    data = await get_servers()
    arr = data["login"] or _FALLBACK["login"]
    s = arr[index % len(arr)]
    return s["ip"], s["port"]


async def game_server_list() -> list[dict[str, Any]]:
    return (await get_servers())["game"]
