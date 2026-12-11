"""Web 管理平台配置。"""
from __future__ import annotations

import os
from pathlib import Path

# 仓库根（services/web → 上两级）
BASE_DIR = Path(__file__).resolve().parents[2]
DATA_DIR = Path(os.environ.get("SJSJ_DATA_DIR", BASE_DIR / "data"))
DATA_DIR.mkdir(parents=True, exist_ok=True)

DB_PATH = DATA_DIR / "sjsj_cloud.db"          # 共享只读（写操作走总控 API）
ICON_CACHE_DIR = DATA_DIR / "icons"
ICON_CACHE_DIR.mkdir(parents=True, exist_ok=True)

TEMPLATES_DIR = Path(__file__).resolve().parent / "templates"
STATIC_DIR = Path(__file__).resolve().parent / "static"
SERVER_CACHE_FILE = DATA_DIR / "servers.json"

# 安全默认：仅监听本机；需远程访问时显式设置 SJSJ_WEB_HOST 并自行做 TLS/鉴权
HOST = os.environ.get("SJSJ_WEB_HOST", "127.0.0.1")
PORT = int(os.environ.get("SJSJ_WEB_PORT", "8765"))

# 图标下载基址（暂无公开资源站 → SVG 占位）
ICON_BASE_URL = os.environ.get("SJSJ_ICON_BASE_URL", "")
