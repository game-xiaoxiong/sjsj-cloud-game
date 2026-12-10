"""总控服务启动入口。

运行：
  /opt/path/python/labubu/bin/python -m services.master.main
  # 环境变量：SJSJ_MASTER_PORT（默认 8800）、SJSJ_MASTER_HOST、SJSJ_DATA_DIR、SJSJ_JWT_SECRET
"""
from __future__ import annotations

import asyncio
import logging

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
app.add_middleware(CORSMiddleware, allow_origins=["*"],
                   allow_methods=["*"], allow_headers=["*"])
app.include_router(auth_router)
app.include_router(api_router)
app.websocket("/ws")(ws_endpoint)


@app.on_event("startup")
async def on_startup():
    await db.init_db()
    await users.ensure_default_user()
    asyncio.create_task(scheduler.background_loop())
    log.info("总控服务就绪 http://%s:%d (HTTP + WS /ws)", config.HOST, config.PORT)


if __name__ == "__main__":
    uvicorn.run(app, host=config.HOST, port=config.PORT, log_level="info")
