"""执行者 ↔ 总控 WebSocket 长连接客户端：注册、心跳、断线重连、任务接收。"""
from __future__ import annotations

import asyncio
import json
import logging

import websockets

from ..common import (ACTION_LOGIN, MSG_ACCOUNT_CONFIG, MSG_BINDING, MSG_PING,
                      MSG_PONG, MSG_REGISTER, MSG_REGISTERED, MSG_TASK,
                      MSG_UNBINDING, MSG_TASK_UPDATE, TASK_RUNNING, WORKER_TOKEN)
from . import credentials

log = logging.getLogger("sjsj.worker.ws")


class MasterLink:
    def __init__(self, executor, executor_id: str, ws_url: str, name: str = "",
                 manage_base: str = ""):
        self.executor = executor
        self.executor_id = executor_id
        self.name = name
        self.ws_url = ws_url
        self.manage_base = manage_base
        self._ws = None

    def reconfigure(self, manage_base: str) -> None:
        """热切换 manage 地址：断开当前 WS，重连循环自动用新地址。"""
        from urllib.parse import urlparse
        self.manage_base = manage_base.rstrip("/")
        u = urlparse(self.manage_base)
        scheme = "wss" if u.scheme == "https" else "ws"
        self.ws_url = f"{scheme}://{u.netloc}/ws"
        if self._ws is not None:
            import asyncio
            asyncio.create_task(self._ws.close())

    async def run(self) -> None:
        """主循环：连接 → 注册 → 收任务；断线自动重连。"""
        while True:
            try:
                async with websockets.connect(self.ws_url) as ws:
                    self._ws = ws
                    await ws.send(json.dumps({
                        "type": MSG_REGISTER, "executor_id": self.executor_id,
                        "name": self.name, "token": WORKER_TOKEN}, ensure_ascii=False))
                    log.info("已连接总控 %s，等待注册确认...", self.ws_url)
                    async for raw in ws:
                        msg = json.loads(raw)
                        await self._handle(msg, ws)
            except asyncio.CancelledError:
                raise
            except Exception as e:  # noqa: BLE001
                log.warning("与总控断开: %s，%ds 后重连", e, 5)
                await asyncio.sleep(5)

    async def _handle(self, msg: dict, ws) -> None:
        mtype = msg.get("type")
        if mtype == MSG_REGISTERED:
            log.info("已在总控注册为执行者 %s", msg.get("executor_id"))
            # 重连后重新申报已有游戏服会话，便于总控恢复路由绑定
            for acc, c in list(self.executor.sessions.items()):
                if getattr(c, "connected", False):
                    await ws.send(json.dumps({"type": MSG_BINDING, "account_id": acc}))
            return
        if mtype == MSG_PING:
            await ws.send(json.dumps({"type": MSG_PONG}))
            return
        if mtype == MSG_ACCOUNT_CONFIG:
            # 游戏密码只保存在执行者本地；总控库里没有
            username = msg.get("username", "")
            if msg.get("delete"):
                credentials.remove(username)
                log.info("删除本地游戏账号凭据 %s", username)
            elif msg.get("password"):
                credentials.save(username, msg["password"])
                log.info("已保存本地游戏账号凭据 %s", username)
            return
        if mtype == MSG_TASK:
            # 任务里若带密码（总控内存暂存），也即时落盘
            task = msg.get("task") or {}
            creds = task.get("credentials") or {}
            if creds.get("username") and creds.get("password"):
                credentials.save(creds["username"], creds["password"])
            asyncio.create_task(self._run_task(task, ws))
            return
        log.debug("总控消息: %s", mtype)

    async def _run_task(self, task: dict, ws) -> None:
        """执行任务并回传状态（先回 running，再回终态；全程上报绑定）。"""
        task_id = task.get("task_id")
        account_id = task.get("account_id")

        async def send(update: dict) -> None:
            try:
                await ws.send(json.dumps(update, ensure_ascii=False))
            except Exception:  # noqa: BLE001
                log.warning("任务 %s 状态回传失败", task_id)

        await send({"type": MSG_TASK_UPDATE, "task_id": task_id, "status": TASK_RUNNING,
                    "account_id": account_id, "message": "开始执行"})
        # 任务执行中进度回调：动态刷新 tasks.message（前端每 3s 拉取即可看到变化）
        async def send_progress(message: str) -> None:
            await send({"type": MSG_TASK_UPDATE, "task_id": task_id,
                        "account_id": account_id, "status": TASK_RUNNING,
                        "message": message})
        task["_progress_cb"] = send_progress
        had_session = bool(account_id and self.executor.session(account_id))
        # 登录任务一开始就绑定到本执行者：验证码重试需回到同一进程（cookies/captchaId 在内存）
        if account_id and task.get("action") == ACTION_LOGIN:
            await send({"type": MSG_BINDING, "account_id": account_id})
        try:
            # 会话丢失时先解绑旧绑定
            outcome = await self.executor.execute(task)
            if account_id and outcome.get("status") == "done" \
                    and self.executor.session(account_id):
                await send({"type": MSG_BINDING, "account_id": account_id})
            await send({"type": MSG_TASK_UPDATE, "task_id": task_id,
                        "account_id": account_id,
                        "username": (task.get("credentials") or {}).get("username"),
                        "status": outcome["status"],
                        "message": outcome.get("message", ""),
                        "result": outcome.get("result"),
                        "logs": outcome.get("logs", [])})
        except Exception as e:  # noqa: BLE001
            log.exception("任务 %s 执行异常", task_id)
            await send({"type": MSG_TASK_UPDATE, "task_id": task_id,
                        "account_id": account_id, "status": "failed",
                        "message": str(e)})
        # 会话已断则解绑（仅当任务开始时确实持有会话）
        if had_session and account_id and not self.executor.session(account_id):
            await send({"type": MSG_UNBINDING, "account_id": account_id})
