"""总控 WebSocket 端点：执行者接入。"""
from __future__ import annotations

import hmac
import json
import logging

from starlette.websockets import WebSocket, WebSocketDisconnect

from ..common import MSG_REGISTER, MSG_REGISTERED, WORKER_TOKEN
from .scheduler import scheduler

log = logging.getLogger("sjsj.master.ws")


async def ws_endpoint(ws: WebSocket) -> None:
    """执行者长连接：注册 → 接收推送任务 / 回传状态。"""
    await ws.accept()
    conn = None
    try:
        # 第一条消息必须是 register
        raw = await ws.receive_text()
        msg = json.loads(raw)
        if msg.get("type") != MSG_REGISTER:
            await ws.send_text(json.dumps({"type": "error", "message": "先发送 register"}))
            await ws.close(1008, "register first")
            return
        # 认证：必须携带与 master 一致的 worker token，否则拒绝连接
        if not hmac.compare_digest(str(msg.get("token", "")), WORKER_TOKEN):
            log.warning("拒绝未授权执行者连接 %s（token 缺失/错误）", ws.client)
            await ws.send_text(json.dumps({"type": "error", "message": "unauthorized"}))
            await ws.close(1008, "unauthorized")
            return
        executor_id = msg.get("executor_id") or f"exec-{id(ws):x}"
        conn = await scheduler.register(ws, executor_id, msg.get("name", ""))
        await ws.send_text(json.dumps(
            {"type": MSG_REGISTERED, "executor_id": executor_id}, ensure_ascii=False))
        # 消息循环
        while True:
            raw = await ws.receive_text()
            try:
                msg = json.loads(raw)
            except Exception:  # noqa: BLE001
                continue
            await scheduler.handle_message(executor_id, msg)
    except WebSocketDisconnect:
        pass
    except Exception as e:  # noqa: BLE001
        log.warning("执行者连接异常断开: %s", e)
    finally:
        if conn:
            await scheduler.unregister(conn.executor_id)
