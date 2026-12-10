"""Web 管理平台启动入口。

运行（仓库根目录）：
  /opt/path/python/labubu/bin/python -m services.web.main
  # 环境变量：SJSJ_WEB_PORT（默认 8765）、SJSJ_MASTER_HOST/PORT（默认 manage 127.0.0.1:8800）
"""
from __future__ import annotations

import logging
import time

import uvicorn
from fastapi import FastAPI, Request
from fastapi.responses import JSONResponse, RedirectResponse
from fastapi.staticfiles import StaticFiles

from ..common import master_base_url, verify_jwt
from . import api_client, config, reader
from .routes import router

logging.basicConfig(level=logging.INFO,
                    format="%(asctime)s %(name)s %(levelname)s %(message)s")


def create_app() -> FastAPI:
    app = FastAPI(title="神将世界·管理监控平台")
    app.mount("/static", StaticFiles(directory=str(config.STATIC_DIR)), name="static")
    app.include_router(router)

    # 首屏登录 + 平台用户 JWT 校验（所有页面/API 都要求已登录）
    @app.middleware("http")
    async def auth_middleware(request: Request, call_next):
        path = request.url.path
        if (path.startswith("/static/") or path in ("/login", "/api/web/login",
                                                     "/favicon.ico")):
            return await call_next(request)
        token = request.cookies.get("sjsj_token", "")
        payload = verify_jwt(token)
        if payload:
            # 平台用户过期判断（default 账号 expired_at=0）。
            # 共享库不可用时跳过本地判断：manage 仍会在所有功能 API 上校验。
            try:
                row = await reader.fetch_one(
                    "SELECT expired_at FROM users WHERE username=?", (payload.get("sub", ""),))
                expired_at = (row or {}).get("expired_at", 0) or 0
                if expired_at and expired_at < time.time():
                    payload = None
            except Exception:  # noqa: BLE001
                pass
        if not payload:
            if path.startswith("/api/"):
                resp = JSONResponse({"ok": False, "error": "未登录或账号已过期"},
                                    status_code=401)
            else:
                resp = RedirectResponse("/login", status_code=303)
            resp.delete_cookie("sjsj_token")
            resp.delete_cookie("sjsj_manage")
            return resp
        manage = request.cookies.get("sjsj_manage") or master_base_url()
        tokens = api_client.configure(manage, token)
        try:
            return await call_next(request)
        finally:
            api_client.reset(tokens)

    return app


app = create_app()

if __name__ == "__main__":
    uvicorn.run(app, host=config.HOST, port=config.PORT, log_level="info")
