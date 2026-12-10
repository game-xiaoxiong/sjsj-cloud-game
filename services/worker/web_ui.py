"""执行者本机管理页（8766）：只需看/设几项。

- 游戏账号列表（本机保存的账号密码，密码只显示是否已设置）
- 绑定账号：把本机执行者 UUID 绑定到 manage 平台账号
- 设置 manage 服务器地址（热切换 WS 连接，无需重启）
"""
from __future__ import annotations

import json
import logging
from pathlib import Path

import httpx
from fastapi import FastAPI, Request
from fastapi.responses import HTMLResponse, JSONResponse
from fastapi.templating import Jinja2Templates

from .. import common
from . import config_store, credentials

log = logging.getLogger("sjsj.worker.webui")

TEMPLATES = Jinja2Templates(directory=str(Path(__file__).resolve().parent / "templates"))


def create_app(executor, link) -> FastAPI:
    app = FastAPI(title="神将世界·执行者本机管理")

    @app.get("/", response_class=HTMLResponse)
    async def page(request: Request):
        return templates_response(request)

    def templates_response(request: Request):
        return TEMPLATES.TemplateResponse(request, "worker.html", {
            "executor_id": link.executor_id,
            "manage_base": link.manage_base,
            "title": "执行者本机管理",
        })

    @app.get("/api/state")
    async def state():
        cfg = config_store.load()
        return {
            "ok": True,
            "executor_id": link.executor_id,
            "name": link.name,
            "manage_base": link.manage_base,
            "ws_url": link.ws_url,
            "connected": link._ws is not None,
            "bound_user": cfg.get("bound_user", ""),
            "sessions": [{"account_id": aid, "connected": c.connected}
                         for aid, c in list(executor.sessions.items())],
        }

    @app.post("/api/manage")
    async def set_manage(request: Request):
        data = await request.json()
        base = str(data.get("manage_base", "")).strip().rstrip("/")
        if not (base.startswith("http://") or base.startswith("https://")):
            return JSONResponse({"ok": False, "error": "地址需以 http:// 或 https:// 开头"},
                                status_code=400)
        config_store.save({"manage_base": base})
        link.reconfigure(base)
        return {"ok": True, "manage_base": base, "ws_url": link.ws_url}

    @app.post("/api/reconnect")
    async def reconnect():
        link.reconfigure(link.manage_base)
        return {"ok": True, "ws_url": link.ws_url}

    @app.post("/api/bind")
    async def bind(request: Request):
        """用平台账号密码登录 manage，并把本机 UUID 绑到该账号。密码不保存。"""
        data = await request.json()
        base = str(data.get("manage_base") or link.manage_base).strip().rstrip("/")
        username = str(data.get("username", "")).strip()
        password = data.get("password", "")
        if not username or not password:
            return JSONResponse({"ok": False, "error": "请填写平台账号和密码"}, status_code=400)
        try:
            async with httpx.AsyncClient(timeout=15) as hc:
                r = await hc.post(f"{base}/api/auth/login", json={
                    "username": username, "password": password})
                login = r.json()
                if not login.get("ok"):
                    return JSONResponse({"ok": False,
                                         "error": login.get("error", "平台登录失败")},
                                        status_code=401)
                r2 = await hc.post(f"{base}/api/executors/bind",
                                   headers={"Authorization": f"Bearer {login['token']}"},
                                   json={"executor_id": link.executor_id})
                result = r2.json()
        except Exception as e:  # noqa: BLE001
            return JSONResponse({"ok": False, "error": f"无法连接 manage: {e}"},
                                status_code=502)
        if not result.get("ok"):
            return JSONResponse({"ok": False, "error": result.get("error", "绑定失败")},
                                status_code=400)
        config_store.save({"manage_base": base, "bound_user": result["username"]})
        link.reconfigure(base)
        return {"ok": True, "bound_user": result["username"]}

    @app.get("/api/credentials")
    async def list_credentials():
        data = credentials.raw()
        return {"ok": True, "accounts": [
            {"username": u, "has_password": bool(p)} for u, p in sorted(data.items())]}

    @app.post("/api/credentials")
    async def save_credential(request: Request):
        data = await request.json()
        username = str(data.get("username", "")).strip()
        password = data.get("password", "")
        if not username or not password:
            return JSONResponse({"ok": False, "error": "账号和密码不能为空"}, status_code=400)
        credentials.save(username, password)
        return {"ok": True, "username": username}

    @app.delete("/api/credentials/{username}")
    async def delete_credential(username: str):
        credentials.remove(username)
        return {"ok": True, "username": username}

    return app
