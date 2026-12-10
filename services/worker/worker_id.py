"""执行者电脑唯一标识（UUID）。

worker 启动时：
  1. 读取 data/worker_id.txt（不存在则生成新 UUID 写入）
  2. 注册时上报给 manage，manage 把它绑定到平台账号

manage 端在 Web 上展示这个 ID，用户手动把它绑定到自己的平台账号。
之后该执行者只能为绑定用户的游戏账号执行任务。
"""
from __future__ import annotations

import uuid

from .game.config import DATA_DIR


def worker_id() -> str:
    f = DATA_DIR / "worker_id.txt"
    if f.exists():
        s = f.read_text().strip()
        if s:
            return s
    new = str(uuid.uuid4())
    f.write_text(new + "\n")
    return new
