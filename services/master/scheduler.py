"""任务调度器：执行者注册表、账号→执行者绑定、任务路由分发。

路由规则：
  1. 账号已有绑定（某执行者持有该账号的游戏服会话）且执行者在线 → 推给它
  2. 无绑定 → 选一个"持有账号数最少"的在线执行者 → 推给它（执行者自行登录建会话）
  3. 无在线执行者 → 任务保持 pending（由重试扫描/执行者上线时分发）
"""
from __future__ import annotations

import asyncio
import json
import logging
import time
from dataclasses import dataclass, field

from . import db
from ..common import (MSG_BINDING, MSG_PING, MSG_PONG, MSG_REGISTER, MSG_TASK,
                      MSG_TASK_UPDATE, MSG_UNBINDING, TASK_DISPATCHED,
                      TASK_FAILED, TASK_PENDING, TASK_RUNNING, TASK_TIMEOUT_SEC)

log = logging.getLogger("sjsj.master.scheduler")


@dataclass
class ExecutorConn:
    ws: object                      # starlette WebSocket
    executor_id: str
    name: str = ""
    connected_at: float = field(default_factory=time.time)
    last_seen: float = field(default_factory=time.time)
    accounts: set[int] = field(default_factory=set)   # 该执行者持有的账号会话

    @property
    def online(self) -> bool:
        return time.time() - self.last_seen < 60


class Scheduler:
    def __init__(self) -> None:
        self.executors: dict[str, ExecutorConn] = {}
        self.bindings: dict[int, str] = {}          # account_id -> executor_id
        self._lock = asyncio.Lock()

    # -- 执行者生命周期 ------------------------------------------------------
    async def register(self, ws, executor_id: str, name: str) -> ExecutorConn:
        async with self._lock:
            conn = ExecutorConn(ws=ws, executor_id=executor_id, name=name)
            self.executors[executor_id] = conn
        log.info("执行者注册: %s (%s)", executor_id, name)
        await db.add_log(None, None, "system", "success",
                         f"执行者上线: {executor_id} ({name})")
        return conn

    async def unregister(self, executor_id: str) -> None:
        async with self._lock:
            conn = self.executors.pop(executor_id, None)
            if not conn:
                return
            # 释放该执行者持有的账号绑定
            for acc in conn.accounts:
                self.bindings.pop(acc, None)
        if conn:
            log.warning("执行者离线: %s（释放 %d 个账号绑定）", executor_id, len(conn.accounts))
            await db.add_log(None, None, "system", "warn",
                             f"执行者离线: {executor_id}（释放 {len(conn.accounts)} 个账号会话）")
            for acc in conn.accounts:
                await db.execute(
                    "UPDATE accounts SET status='idle', updated_at=datetime('now','localtime') "
                    "WHERE id=? AND status='online'", (acc,))

    def touch(self, executor_id: str) -> None:
        conn = self.executors.get(executor_id)
        if conn:
            conn.last_seen = time.time()

    def online_executors(self) -> list[ExecutorConn]:
        return [c for c in self.executors.values() if c.online]

    # -- 账号绑定 ------------------------------------------------------------
    async def bind(self, account_id: int, executor_id: str) -> None:
        async with self._lock:
            conn = self.executors.get(executor_id)
            if not conn:
                return
            self.bindings[account_id] = executor_id
            conn.accounts.add(account_id)
        log.info("账号 %d 会话绑定到执行者 %s", account_id, executor_id)

    async def unbind(self, account_id: int, executor_id: str) -> None:
        async with self._lock:
            if self.bindings.get(account_id) != executor_id:
                return
            self.bindings.pop(account_id, None)
            conn = self.executors.get(executor_id)
            if conn:
                conn.accounts.discard(account_id)
        log.info("账号 %d 会话解绑（执行者 %s）", account_id, executor_id)

    def bound_executor(self, account_id: int) -> ExecutorConn | None:
        eid = self.bindings.get(account_id)
        if not eid:
            return None
        conn = self.executors.get(eid)
        return conn if conn and conn.online else None

    # -- 任务分发 ------------------------------------------------------------
    def _pick_executor(self) -> ExecutorConn | None:
        """选持有账号数最少的在线执行者。"""
        online = self.online_executors()
        if not online:
            return None
        return min(online, key=lambda c: len(c.accounts))

    async def dispatch_task(self, task: dict) -> bool:
        """把任务推给执行者。返回是否成功推送。

        task: {id, account_id, action, params}（dispatch 时附带账号凭据）
        """
        # 有绑定且执行者在线 → 直推；否则挑空闲执行者
        conn = self.bound_executor(task["account_id"]) or self._pick_executor()
        if not conn:
            log.info("无在线执行者，任务 %s 保持 pending", task["id"])
            return False
        payload = {
            "type": MSG_TASK,
            "task": {
                "task_id": task["id"],
                "account_id": task["account_id"],
                "action": task["action"],
                "params": json.loads(task.get("params") or "{}"),
                "credentials": task.get("credentials") or {},
            },
        }
        try:
            await conn.ws.send_text(json.dumps(payload, ensure_ascii=False))
        except Exception as e:  # noqa: BLE001
            log.warning("推送任务 %s 到 %s 失败: %s", task["id"], conn.executor_id, e)
            return False
        await db.execute(
            "UPDATE tasks SET status=?, executor_id=?, updated_at=datetime('now','localtime') WHERE id=?",
            (TASK_DISPATCHED, conn.executor_id, task["id"]),
        )
        log.info("任务 %s (%s/%s) → 执行者 %s",
                 task["id"], task["account_id"], task["action"], conn.executor_id)
        return True

    # -- 执行者消息处理 ------------------------------------------------------
    async def handle_message(self, executor_id: str, msg: dict) -> None:
        mtype = msg.get("type")
        self.touch(executor_id)
        if mtype == MSG_PONG:
            return
        if mtype == MSG_BINDING:
            account_id = int(msg.get("account_id", 0))
            await self.bind(account_id, executor_id)
            await db.execute(
                "UPDATE accounts SET status='online', last_error=NULL, "
                "updated_at=datetime('now','localtime') WHERE id=?", (account_id,))
            return
        if mtype == MSG_UNBINDING:
            account_id = int(msg.get("account_id", 0))
            await self.unbind(account_id, executor_id)
            await db.execute(
                "UPDATE accounts SET status='idle', updated_at=datetime('now','localtime') "
                "WHERE id=? AND status='online'", (account_id,))
            return
        if mtype == MSG_TASK_UPDATE:
            await self._on_task_update(executor_id, msg)
            return
        log.debug("执行者 %s 未知消息类型: %s", executor_id, mtype)

    async def _on_task_update(self, executor_id: str, msg: dict) -> None:
        task_id = msg.get("task_id")
        status = msg.get("status", "")
        if not task_id or status not in (TASK_RUNNING, "done", "failed"):
            return
        result = msg.get("result")
        await db.execute(
            """UPDATE tasks SET status=?, message=?, result=?,
               updated_at=datetime('now','localtime') WHERE id=?""",
            (status, msg.get("message", ""), json.dumps(result, ensure_ascii=False) if result is not None else None, task_id),
        )
        # 执行过程日志 → op_logs
        username = msg.get("username")
        for entry in msg.get("logs") or []:
            try:
                await db.add_log(msg.get("account_id"), username,
                                 entry.get("action", "task"), entry.get("level", "info"),
                                 entry.get("detail", ""))
            except Exception:  # noqa: BLE001
                pass
        # 背包结果落库
        if status == "done" and isinstance(result, dict) and result.get("items"):
            await _save_inventory_items(msg.get("account_id"), result["items"])
        log.info("任务 %s 状态: %s (%s)", task_id, status, msg.get("message", ""))

        # 同步账号在线状态（登录任务）
        task_row = await db.fetch_one("SELECT action FROM tasks WHERE id=?", (task_id,))
        if task_row and task_row["action"] == "login":
            if status == "done":
                await db.execute(
                    "UPDATE accounts SET status='online', last_error=NULL, "
                    "updated_at=datetime('now','localtime') WHERE id=?",
                    (msg.get("account_id"),))
            elif status == "failed":
                await db.execute(
                    "UPDATE accounts SET status='error', last_error=?, "
                    "updated_at=datetime('now','localtime') WHERE id=?",
                    (msg.get("message", ""), msg.get("account_id")))

    # -- 心跳与超时扫描 ------------------------------------------------------
    async def background_loop(self) -> None:
        """心跳 + 超时任务标记 + pending 重分发。"""
        while True:
            try:
                # 心跳：对所有连接发 ping（顺带探测死链）
                for conn in list(self.executors.values()):
                    try:
                        if conn.online:
                            await conn.ws.send_text(json.dumps({"type": MSG_PING}))
                    except Exception:  # noqa: BLE001
                        await self.unregister(conn.executor_id)
                # 超时任务
                cutoff = time.strftime(
                    "%Y-%m-%d %H:%M:%S", time.localtime(time.time() - TASK_TIMEOUT_SEC))
                stale = await db.fetch_all(
                    "SELECT id FROM tasks WHERE status IN (?,?) AND updated_at < ?",
                    (TASK_DISPATCHED, TASK_RUNNING, cutoff))
                for t in stale:
                    await db.execute(
                        "UPDATE tasks SET status=?, message=?, updated_at=datetime('now','localtime') WHERE id=?",
                        (TASK_FAILED, f"任务超时（>{TASK_TIMEOUT_SEC}s）", t["id"]))
                if stale:
                    log.warning("标记 %d 个超时任务失败", len(stale))
                # pending 任务重试分发
                pending = await db.fetch_all(
                    "SELECT id, account_id, action, params FROM tasks WHERE status=? ORDER BY id LIMIT 20",
                    (TASK_PENDING,))
                for t in pending:
                    await dispatch_with_credentials(t)
            except Exception:  # noqa: BLE001
                log.exception("后台扫描异常")
            await asyncio.sleep(15)


# ---------------------------------------------------------------------------
# 背包结果落库
# ---------------------------------------------------------------------------
async def _save_inventory_items(account_id: int, items: list[dict]) -> None:
    from .db import connect_db
    db = await connect_db()
    try:
        # 背包刷新是全量快照：先清旧数据，避免已消耗物品残留
        await db.execute("DELETE FROM inventory_items WHERE account_id=?", (account_id,))
        for it in items:
            await db.execute(
                """INSERT INTO inventory_items(account_id, spec_id, item_id, name, res_id,
                   category, num, index_slot, quality, extra, updated_at)
                   VALUES(?,?,?,?,?,?,?,?,?,?,datetime('now','localtime'))
                   ON CONFLICT(account_id, spec_id) DO UPDATE SET
                     item_id=excluded.item_id, name=excluded.name, res_id=excluded.res_id,
                     category=excluded.category, num=excluded.num, index_slot=excluded.index_slot,
                     updated_at=excluded.updated_at""",
                (account_id, it.get("spec_id", ""), it.get("item_id"), it.get("name", ""),
                 it.get("res_id", 0), it.get("category", "backpack"),
                 it.get("num", 0), it.get("index_slot", 0), it.get("quality", 0),
                 it.get("extra", "")),
            )
        await db.commit()
    finally:
        await db.close()


# ---------------------------------------------------------------------------
# 任务创建与分发入口
# ---------------------------------------------------------------------------
scheduler = Scheduler()


async def dispatch_with_credentials(task_row: dict) -> bool:
    """把账号凭据合入任务并交给调度器分发。"""
    acc = await db.fetch_one(
        "SELECT username, password, server_id, gameser_token FROM accounts WHERE id=?",
        (task_row["account_id"],))
    if not acc:
        await db.execute(
            "UPDATE tasks SET status=?, message=? WHERE id=?",
            (TASK_FAILED, "账号不存在", task_row["id"]))
        return False
    task = dict(task_row)
    task["credentials"] = {
        "username": acc["username"], "password": acc["password"] or "",
        "server_id": acc["server_id"] or 1, "token": acc["gameser_token"] or "",
    }
    return await scheduler.dispatch_task(task)


async def create_task(account_id: int, action: str, params: dict) -> int:
    """创建任务并立即尝试分发。"""
    import json as _json
    task_id = await db.execute(
        "INSERT INTO tasks(account_id, action, params) VALUES(?,?,?)",
        (account_id, action, _json.dumps(params, ensure_ascii=False)))
    row = await db.fetch_one(
        "SELECT id, account_id, action, params FROM tasks WHERE id=?", (task_id,))
    await dispatch_with_credentials(row)
    return task_id
