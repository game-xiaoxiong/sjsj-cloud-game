"""三服务架构共享常量：端口、任务动作、WebSocket 消息协议、平台用户/JWT 工具。

架构：
  Web 管理平台 (HTTP) ──提交任务──→ 总控服务 ──WS 推送──→ 执行者服务
                                     ↑______结果/状态回传______|

- Web ↔ 总控：HTTP 请求（带 JWT 校验平台用户）
- 执行者 ↔ 总控：WebSocket 长连接（执行者自生成 UUID，上报后与平台账号绑定）

- 平台用户 JWT：HS256，含 exp（秒）。default 账号无过期时间。
- 执行者（电脑）→ UUID 唯一标识（data/worker_id.txt），绑定到平台账号。
- 任务路由：账号可选 executor_id；未指定时由 manage 选空闲的、已绑定到当前用户的执行者。
"""
from __future__ import annotations

# ---------------------------------------------------------------------------
# 端口
# ---------------------------------------------------------------------------
MASTER_HOST = "127.0.0.1"
MASTER_PORT = 8800          # 总控服务（HTTP API + WebSocket 同端口）
WEB_PORT = 8765             # Web 管理平台


def master_base_url() -> str:
    import os
    host = os.environ.get("SJSJ_MASTER_HOST", MASTER_HOST)
    port = int(os.environ.get("SJSJ_MASTER_PORT", str(MASTER_PORT)))
    return f"http://{host}:{port}"


def master_ws_url() -> str:
    import os
    host = os.environ.get("SJSJ_MASTER_HOST", MASTER_HOST)
    port = int(os.environ.get("SJSJ_MASTER_PORT", str(MASTER_PORT)))
    return f"ws://{host}:{port}/ws"


# ---------------------------------------------------------------------------
# 任务动作（Web → 总控 → 执行者）
# ---------------------------------------------------------------------------
ACTION_LOGIN = "login"
ACTION_INVENTORY_REFRESH = "inventory_refresh"
ACTION_SOULCATCH = "soulcatch"
ACTION_QUIZ = "quiz"      # 煮酒答题（bonfire）

ALL_ACTIONS = (ACTION_LOGIN, ACTION_INVENTORY_REFRESH, ACTION_SOULCATCH, ACTION_QUIZ)

# 任务状态
TASK_PENDING = "pending"
TASK_DISPATCHED = "dispatched"
TASK_RUNNING = "running"
TASK_DONE = "done"
TASK_FAILED = "failed"

# 任务超时（秒）
TASK_TIMEOUT_SEC = 900

# ---------------------------------------------------------------------------
# WebSocket 消息类型（执行者 ↔ 总控）
# ---------------------------------------------------------------------------
MSG_REGISTER = "register"
MSG_REGISTERED = "registered"
MSG_TASK = "task"
MSG_TASK_UPDATE = "task_update"
MSG_BINDING = "binding"
MSG_UNBINDING = "unbinding"
MSG_PING = "ping"
MSG_PONG = "pong"

# S→C：平台把游戏账号密码下发给指定执行者本地保存（不落 manage 数据库）
MSG_ACCOUNT_CONFIG = "account_config"

# ---------------------------------------------------------------------------
# JWT（平台用户凭证，HS256）
# ---------------------------------------------------------------------------
import base64
import hashlib
import hmac
import json
import os
import time
from typing import Any

JWT_ALG = "HS256"
JWT_SECRET: str = os.environ.get(
    "SJSJ_JWT_SECRET",
    "sjsj-cloud-game-dev-secret-please-change-in-production",
)

# 平台账号 → token 有效期（秒）。default 账号无过期时间（用 0 表示）。
DEFAULT_JWT_TTL: int = 7 * 24 * 3600
DEFAULT_JWT_TTL_FOR_DEFAULT_USER: int = 30 * 24 * 3600


def _b64url(data: bytes) -> str:
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode("ascii")


def _b64url_decode(s: str) -> bytes:
    pad = s + "=" * (-len(s) % 4)
    return base64.urlsafe_b64decode(pad)


def sign_jwt(payload: dict[str, Any]) -> str:
    """签发 HS256 JWT。payload 必须含 exp（秒）。"""
    header = {"alg": JWT_ALG, "typ": "JWT"}
    seg = (_b64url(json.dumps(header, separators=(",", ":")).encode())
           + "."
           + _b64url(json.dumps(payload, separators=(",", ":"), sort_keys=True).encode()))
    sig = hmac.new(JWT_SECRET.encode(), seg.encode(), hashlib.sha256).digest()
    return seg + "." + _b64url(sig)


def verify_jwt(token: str) -> dict[str, Any] | None:
    """校验签名 + exp。失败返回 None。"""
    try:
        h, p, s = token.split(".")
        expected = hmac.new(JWT_SECRET.encode(), f"{h}.{p}".encode(),
                            hashlib.sha256).digest()
        if not hmac.compare_digest(_b64url(expected), s):
            return None
        payload = json.loads(_b64url_decode(p))
        if int(payload.get("exp", 0)) < time.time():
            return None
        return payload
    except Exception:  # noqa: BLE001
        return None


def now_ts() -> int:
    return int(time.time())


# ---------------------------------------------------------------------------
# 平台用户常量
# ---------------------------------------------------------------------------
DEFAULT_USERNAME = "default"
DEFAULT_PASSWORD = "default"

# worker 自生成 UUID 文件名（worker 本地 data/ 下）
WORKER_ID_FILE_NAME = "worker_id.txt"
