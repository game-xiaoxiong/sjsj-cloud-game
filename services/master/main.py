"""总控服务启动入口。

运行：
  /opt/path/python/labubu/bin/python -m services.master.main
  # 环境变量：SJSJ_MASTER_PORT（默认 8800）、SJSJ_MASTER_HOST、SJSJ_DATA_DIR、SJSJ_JWT_SECRET
"""
from __future__ import annotations

import asyncio
import logging
import os

import uvicorn
from fastapi import FastAPI
from fastapi.middleware.cors import CORSMiddleware

from . import config, db, users
from .auth_api import router as auth_router
from .api import router as api_router
from .scheduler import scheduler
from .ws import ws_endpoint

logging.basicConfig(level=logging.INFO,
                    format="%(asctime)s %(name)s %(levelname)s %(message)s")
log = logging.getLogger("sjsj.master")

app = FastAPI(title="神将世界·总控服务")
# 安全：默认仅允许本机 Web 管理端跨域；需要其他源时用 SJSJ_CORS_ORIGINS 逗号分隔
_CORS_ORIGINS = [o.strip() for o in os.environ.get(
    "SJSJ_CORS_ORIGINS", "http://127.0.0.1:8765,http://localhost:8765").split(",") if o.strip()]
app.add_middleware(CORSMiddleware, allow_origins=_CORS_ORIGINS,
                   allow_methods=["GET", "POST", "PATCH", "DELETE", "OPTIONS"],
                   allow_headers=["Authorization", "Content-Type"])
app.include_router(auth_router)
app.include_router(api_router)
app.websocket("/ws")(ws_endpoint)


@app.on_event("startup")
async def on_startup():
    await db.init_db()
    await users.ensure_default_user()
    asyncio.create_task(scheduler.background_loop())
    log.info("总控服务就绪 http://%s:%d (HTTP + WS /ws)", config.HOST, config.PORT)
    if config.HOST not in ("127.0.0.1", "localhost", "::1"):
        log.warning("总控监听 %s（非本机）：WS 令牌为明文传输，"
                    "远程部署必须置于 TLS 反向代理之后（wss）", config.HOST)


if __name__ == "__main__":
    uvicorn.run(app, host=config.HOST, port=config.PORT, log_level="info")
