"""执行者：账号会话管理 + 任务执行（login / inventory_refresh / soulcatch）。

- sessions: account_id -> GameClient（保持游戏服长连接）
- 收到总控推送的任务后按 action 执行，结果/日志回传
"""
from __future__ import annotations

import asyncio
import logging
import time

from .game.protocol.client import GameClient
from .game.services import auth, bonfire, inventory, kingdom_auto, servers, soulcatch
from . import credentials

log = logging.getLogger("sjsj.worker.executor")


class LoginError(RuntimeError):
    """登录失败，携带原始结果（验证码/冷却等）。"""

    def __init__(self, result: dict):
        super().__init__(result.get("error", "登录失败"))
        self.result = result


class Executor:
    def __init__(self):
        self.sessions: dict[int, GameClient] = {}
        self._tokens: dict[int, str] = {}          # account_id -> gameserToken（内存缓存）
        self._pending: set[int] = set()            # 执行中的账号（防并发登录）

    # ------------------------------------------------------------------ 会话
    def session(self, account_id: int) -> GameClient | None:
        c = self.sessions.get(account_id)
        return c if c and c.connected else None

    async def drop_session(self, account_id: int) -> None:
        c = self.sessions.pop(account_id, None)
        if c:
            try:
                await c.close()
            except Exception:  # noqa: BLE001
                pass

    # ------------------------------------------------------------------ 登录
    async def ensure_session(self, account_id: int, creds: dict,
                             logger: auth.TaskLogger, captcha: dict | None = None) -> GameClient:
        """取会话；无会话/断开时自动登录（fetch_token → 游戏服 join）。失败抛异常。"""
        c = self.session(account_id)
        if c:
            return c
        if account_id in self._pending:
            raise RuntimeError("该账号正在登录中，请稍后")
        self._pending.add(account_id)
        try:
            async with auth.login_lock(account_id):
                c = self.session(account_id)
                if c:
                    return c
                username = creds.get("username", "")
                # 游戏密码只存执行者本地（总控不保存）；任务里带的密码也即时落盘
                if creds.get("password"):
                    credentials.save(username, creds["password"])
                password = creds.get("password") or credentials.get(username)
                server_id = int(creds.get("server_id", 1))
                # 先试缓存 token（token 单次使用，失败后重新获取）
                token = self._tokens.get(account_id, "") or creds.get("token", "")
                if token:
                    try:
                        c = await self._connect_game(username, server_id, token, logger)
                        return c
                    except Exception as e:  # noqa: BLE001
                        logger.log("login", "warn", f"缓存 token 连接失败，重新登录: {e}")
                if not password:
                    raise RuntimeError("无游戏服会话且账号未设置密码，无法自动登录")
                r = await auth.fetch_token(account_id, username, password,
                                           server_id, logger, captcha)
                if not r.get("ok"):
                    raise LoginError(r)
                self._tokens[account_id] = r["token"]
                c = await self._connect_game(username, server_id, r["token"], logger)
                return c
        finally:
            self._pending.discard(account_id)

    async def _connect_game(self, username: str, server_id: int, token: str,
                            logger: auth.TaskLogger) -> GameClient:
        host, port = await servers.game_server(server_id)
        c = await auth.login_game_server(host, port, username, token)
        logger.log("login", "success", f"已连接游戏服 {host}:{port}")
        return c

    # ------------------------------------------------------------------ 任务执行
    async def execute(self, task: dict) -> dict:
        """执行总控下发的任务，返回 {status, message, result, logs}。

        status: running（首次回传）/ done / failed
        """
        task_id = task["task_id"]
        account_id = task["account_id"]
        action = task["action"]
        params = task.get("params") or {}
        creds = task.get("credentials") or {}
        progress_cb = task.get("_progress_cb")
        logger = auth.TaskLogger(account_id, creds.get("username", ""))
        try:
            if action == "login":
                return await self._do_login(task_id, account_id, creds, params, logger)
            if action == "inventory_refresh":
                return await self._do_inventory(account_id, creds, params, logger)
            if action == "soulcatch":
                return await self._do_soulcatch(account_id, creds, params, logger, progress_cb)
            if action == "quiz":
                return await self._do_quiz(account_id, creds, params, logger)
            if action == "kingdom_auto":
                return await self._do_kingdom_auto(account_id, creds, params, logger, progress_cb)
            return self._failed(logger, f"未知动作 {action}")
        except LoginError as e:
            return self._failed(logger, str(e), extra=e.result)
        except Exception as e:  # noqa: BLE001
            log.exception("任务 %s 执行异常", task_id)
            # 会话可能已坏，丢弃
            if not (self.session(account_id)):
                self.sessions.pop(account_id, None)
            return self._failed(logger, str(e) or type(e).__name__)

    @staticmethod
    def _done(logger: auth.TaskLogger, message: str, result: dict) -> dict:
        return {"status": "done", "message": message, "result": result,
                "logs": logger.as_list()}

    @staticmethod
    def _failed(logger: auth.TaskLogger, message: str, extra: dict | None = None) -> dict:
        logger.log("task", "error", message)
        return {"status": "failed", "message": message, "result": extra or {},
                "logs": logger.as_list()}

    # -- 各动作 --------------------------------------------------------------
    async def _do_login(self, task_id, account_id, creds, params, logger) -> dict:
        c = await self.ensure_session(account_id, creds, logger,
                                      captcha=params.get("captcha"))
        self.sessions[account_id] = c
        return self._done(logger, "登录成功，会话已建立", {
            "username": creds.get("username"), "connected": True})

    async def _do_inventory(self, account_id, creds, params, logger) -> dict:
        c = await self.ensure_session(account_id, creds, logger)
        self.sessions[account_id] = c
        payload = await inventory.request_all(c)
        items = inventory.parse_all_goods(payload)
        logger.log("inventory", "success", f"读取背包 {len(items)} 项")
        return self._done(logger, f"读取背包 {len(items)} 项", {
            "items": [{"spec_id": it.spec_id, "item_id": it.item_id, "name": it.name,
                       "res_id": it.res_id, "num": it.num, "index_slot": it.slot,
                       "quality": it.quality,
                       "category": inventory.GOODS_TYPE_NAME.get(it.type, "backpack"),
                       "extra": f'{{"type":{it.type}}}'} for it in items],
        })

    async def _do_soulcatch(self, account_id, creds, params, logger, progress_cb=None) -> dict:
        soul_id = int(params.get("soul_id", 0))
        catch_type = int(params.get("catch_type", 3))
        count = int(params.get("count", 4))
        interval = float(params.get("interval", 1.5))
        c = await self.ensure_session(account_id, creds, logger)
        self.sessions[account_id] = c
        results, msg = await soulcatch.run_soulcatch(
            c, logger, soul_id, count=count, interval=interval,
            catch_type=catch_type, progress_cb=progress_cb)
        ok = sum(1 for r in results if r.ok)
        logger.log("soulcatch_task", "success" if ok else "warn", msg)
        return self._done(logger, msg, {
            "total": len(results), "ok": ok,
            "details": [{"ok": r.ok, "code": r.code, "message": r.message,
                         "spirit_pri": r.spirit_pri} for r in results],
        })

    async def _do_kingdom_auto(self, account_id, creds, params, logger, progress_cb=None) -> dict:
        collect = bool(params.get("collect", True))
        hatch = bool(params.get("hatch", True))
        max_rounds = int(params.get("max_rounds", 0))
        max_duration = float(params.get("max_duration", 0))
        min_interval = float(params.get("min_interval", 3.0))
        player_id = int(params.get("player_id", 0))
        c = await self.ensure_session(account_id, creds, logger)
        self.sessions[account_id] = c
        out = await kingdom_auto.run_kingdom_auto(
            c, logger, collect=collect, hatch=hatch,
            max_rounds=max_rounds, max_duration=max_duration,
            min_interval=min_interval, player_id=player_id,
            progress_cb=progress_cb)
        ok = out["collected"] > 0 or out["opened"] > 0 or out["hatched"] > 0
        logger.log("kingdom_auto_task", "success" if ok else "warn", out["summary"])
        return self._done(logger, out["summary"], out)

    async def _do_quiz(self, account_id, creds, params, logger) -> dict:
        max_q = min(int(params.get("max_questions", 15)), 50)
        c = await self.ensure_session(account_id, creds, logger)
        self.sessions[account_id] = c
        out = await bonfire.run_quiz(c, logger, max_questions=max_q)
        status = "success" if out.ok else "warn"
        msg = out.message
        logger.log("quiz_task", status, msg)
        return self._done(logger, msg, {
            "ok": out.ok,
            "answered": out.answered, "correct": out.correct,
            "learned": out.learned, "final_status": out.final_status,
            "sources": out.source_counts or {},
        })
