"""执行者服务启动入口。

运行：
  /opt/path/python/labubu/bin/python -m services.worker.main
  # 可选环境变量：SJSJ_MASTER_HOST/PORT、SJSJ_DATA_DIR
  # 执行者 ID：worker 自生成 UUID（data/worker_id.txt），首次启动自动生成
"""
from __future__ import annotations

import logging
import socket

from ..common import master_ws_url
from .executor import Executor
from .worker_id import worker_id
from .ws_client import MasterLink

logging.basicConfig(level=logging.INFO,
                    format="%(asctime)s %(name)s %(levelname)s %(message)s")
log = logging.getLogger("sjsj.worker")


def main() -> None:
    eid = worker_id()
    ws_url = master_ws_url()
    executor = Executor()
    link = MasterLink(executor, eid, ws_url, name=f"game-client@{socket.gethostname()}")
    log.info("执行者 %s 启动，连接总控 %s", eid, ws_url)
    import asyncio
    try:
        asyncio.run(link.run())
    except KeyboardInterrupt:
        log.info("执行者退出")


if __name__ == "__main__":
    main()

