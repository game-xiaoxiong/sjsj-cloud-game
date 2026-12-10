"""执行者服务启动入口。

运行：
  /opt/path/python/labubu/bin/python -m services.worker.main
  # 环境变量：SJSJ_MASTER_HOST/PORT、SJSJ_MANAGE_BASE、SJSJ_WORKER_UI_PORT（默认 8766）
  # 执行者 ID：worker 自生成 UUID（data/worker_id.txt），首次启动自动生成
  # 本机管理页：http://127.0.0.1:8766
"""
from __future__ import annotations

import asyncio
import logging
import os
import socket
from urllib.parse import urlparse

import uvicorn

from .. import common
from . import config_store
from .executor import Executor
from .web_ui import create_app
from .worker_id import worker_id
from .ws_client import MasterLink

logging.basicConfig(level=logging.INFO,
                    format="%(asctime)s %(name)s %(levelname)s %(message)s")
log = logging.getLogger("sjsj.worker")


def ws_url_from_base(base: str) -> str:
    u = urlparse(base.rstrip("/"))
    scheme = "wss" if u.scheme == "https" else "ws"
    return f"{scheme}://{u.netloc}/ws"


def main() -> None:
    eid = worker_id()
    cfg = config_store.load()
    base = (os.environ.get("SJSJ_MANAGE_BASE")
            or cfg.get("manage_base")
            or common.master_base_url()).rstrip("/")
    link = MasterLink(Executor(), eid, ws_url_from_base(base),
                      name=f"game-client@{socket.gethostname()}", manage_base=base)
    ui_port = int(os.environ.get("SJSJ_WORKER_UI_PORT", "8766"))
    app = create_app(link.executor, link)

    async def run() -> None:
        server = uvicorn.Server(uvicorn.Config(
            app, host="127.0.0.1", port=ui_port, log_level="warning"))
        log.info("执行者 %s 启动，连接 manage %s", eid, base)
        log.info("本机管理页 http://127.0.0.1:%d", ui_port)
        await asyncio.gather(server.serve(), link.run())

    try:
        asyncio.run(run())
    except KeyboardInterrupt:
        log.info("执行者退出")


if __name__ == "__main__":
    main()
