"""FastAPI 应用入口。"""
from __future__ import annotations

from contextlib import asynccontextmanager

from fastapi import FastAPI
from fastapi.staticfiles import StaticFiles

from .. import config
from ..db import init_db
from .routes import router, SESSIONS


@asynccontextmanager
async def lifespan(app: FastAPI):
    await init_db()
    yield
    # 退出时关闭所有会话
    for c in list(SESSIONS.values()):
        try:
            await c.close()
        except Exception:
            pass
    SESSIONS.clear()


app = FastAPI(title="神将世界云管理端", lifespan=lifespan)
app.mount("/static", StaticFiles(directory=str(config.BASE_DIR / "app" / "web" / "static")), name="static")
app.include_router(router)
