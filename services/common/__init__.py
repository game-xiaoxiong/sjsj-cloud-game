"""三服务架构共享常量：端口、任务动作、WebSocket 消息协议。

架构：
  Web 管理平台 (HTTP) ──提交任务──→ 总控服务 ──WS 推送──→ 执行者服务
                                     ↑______结果/状态回传______|

- Web ↔ 总控：HTTP 请求
- 执行者 ↔ 总控：WebSocket 长连接（执行者主动连入注册，总控实时推送任务）
"""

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
ACTION_LOGIN = "login"                    # 登录并保持游戏服会话
ACTION_INVENTORY_REFRESH = "inventory_refresh"   # 刷新背包
ACTION_SOULCATCH = "soulcatch"            # 魂器捕捉

ALL_ACTIONS = (ACTION_LOGIN, ACTION_INVENTORY_REFRESH, ACTION_SOULCATCH)

# 任务状态
TASK_PENDING = "pending"        # 已创建未分发
TASK_DISPATCHED = "dispatched"  # 已推送给执行者
TASK_RUNNING = "running"        # 执行者已开始执行
TASK_DONE = "done"              # 成功完成
TASK_FAILED = "failed"          # 失败

# 任务超时（秒）：dispatched/running 超过该时长由总控标记失败
TASK_TIMEOUT_SEC = 900

# ---------------------------------------------------------------------------
# WebSocket 消息类型（执行者 ↔ 总控）
# ---------------------------------------------------------------------------
MSG_REGISTER = "register"          # C→S 执行者注册 {executor_id, name}
MSG_REGISTERED = "registered"     # S→C 注册确认
MSG_TASK = "task"                 # S→C 任务下发 {task: {...}}
MSG_TASK_UPDATE = "task_update"   # C→S 状态回传 {task_id, status, message, result, logs}
MSG_BINDING = "binding"           # C→S 上报账号会话绑定 {account_id}
MSG_UNBINDING = "unbinding"       # C→S 会话断开 {account_id}
MSG_PING = "ping"                 # S→C 心跳
MSG_PONG = "pong"                 # C→S 心跳应答
