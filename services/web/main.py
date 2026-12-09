"""Web 管理平台启动入口。

运行（仓库根目录）：
  /opt/path/python/labubu/bin/python -m services.web.main
  # 环境变量：SJSJ_WEB_PORT（默认 8765）、SJSJ_MASTER_HOST/PORT（默认 127.0.0.1:8800）
"""
from __future__ import annotations

import logging

import uvicorn
from fastapi import FastAPI
from fastapi.staticfiles import StaticFiles

from . import config
from .routes import router

logging.basicConfig(level=logging.INFO,
                    format="%(asctime)s %(name)s %(levelname)s %(message)s")


def create_app() -> FastAPI:
    app = FastAPI(title="神将世界·管理监控平台")
    app.mount("/static", StaticFiles(directory=str(config.STATIC_DIR)), name="static")
    app.include_router(router)
    return app


app = create_app()

if __name__ == "__main__":
    uvicorn.run(app, host=config.HOST, port=config.PORT, log_level="info")
