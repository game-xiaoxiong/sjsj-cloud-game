"""总控服务配置。"""
from __future__ import annotations

import os
from pathlib import Path

# 仓库根（services/master → 上两级）
BASE_DIR = Path(__file__).resolve().parents[2]

# 共享数据目录（Web 只读共享；环境变量可覆盖）
DATA_DIR = Path(os.environ.get("SJSJ_DATA_DIR", BASE_DIR / "data"))
DATA_DIR.mkdir(parents=True, exist_ok=True)

DB_PATH = DATA_DIR / "sjsj_cloud.db"

# 安全默认：仅监听本机；需远程访问时显式设置 SJSJ_MASTER_HOST 并自行做 TLS/鉴权
HOST = os.environ.get("SJSJ_MASTER_HOST", "127.0.0.1")
PORT = int(os.environ.get("SJSJ_MASTER_PORT", "8800"))

# 官方服务器清单缓存（总控不下游戏服，此路径供 Web/Worker 各自使用）
SERVER_CACHE_FILE = DATA_DIR / "servers.json"
