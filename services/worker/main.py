"""执行者服务启动入口。

运行：
  /opt/path/python/labubu/bin/python -m services.worker.main
  # 可选环境变量：SJSJ_EXECUTOR_ID（默认 worker-<主机名>）、SJSJ_MASTER_HOST/PORT
"""
from __future__ import annotations

import logging
import os
import socket

from ..common import master_ws_url
from .executor import Executor
from .ws_client import MasterLink

logging.basicConfig(level=logging.INFO,
                    format="%(asctime)s %(name)s %(levelname)s %(message)s")
log = logging.getLogger("sjsj.worker")


def main() -> None:
    executor_id = os.environ.get("SJSJ_EXECUTOR_ID") or f"worker-{socket.gethostname()}"
    ws_url = master_ws_url()
    executor = Executor()
    link = MasterLink(executor, executor_id, ws_url, name="game-client")
    log.info("执行者 %s 启动，连接总控 %s", executor_id, ws_url)
    import asyncio
    try:
        asyncio.run(link.run())
    except KeyboardInterrupt:
        log.info("执行者退出")


if __name__ == "__main__":
    main()
