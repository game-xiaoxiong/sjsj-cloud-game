"""总控 HTTP API（Web 管理平台调用）。"""
from __future__ import annotations

import logging

from fastapi import APIRouter, Request
from fastapi.responses import JSONResponse

from ..common import ALL_ACTIONS
from . import db
from .scheduler import scheduler

log = logging.getLogger("sjsj.master.api")

router = APIRouter()


def _bad(msg: str, code: int = 400):
    return JSONResponse({"ok": False, "error": msg}, status_code=code)


# ---------------------------------------------------------------------------
# 状态 / 执行者
# ---------------------------------------------------------------------------
@router.get("/api/status")
async def api_status():
    exes = scheduler.online_executors()
    pending = (await db.fetch_one("SELECT COUNT(*) c FROM tasks WHERE status='pending'"))["c"]
    return {
        "ok": True,
        "executors": [{"executor_id": c.executor_id, "name": c.name,
                       "accounts": sorted(c.accounts),
                       "online_since": c.connected_at} for c in exes],
        "pending_tasks": pending,
    }


@router.get("/api/executors")
async def api_executors():
    return await api_status()


# ---------------------------------------------------------------------------
# 账号 CRUD（Web 的账号绑定写操作走这里，主库只由总控写）
# ---------------------------------------------------------------------------
@router.get("/api/accounts")
async def api_accounts():
    rows = await db.fetch_all(
        """SELECT a.*, (SELECT COUNT(*) FROM inventory_items i WHERE i.account_id=a.id) item_count
           FROM accounts a ORDER BY a.id""")
    return {"ok": True, "accounts": rows}


@router.post("/api/accounts")
async def api_account_create(request: Request):
    data = await request.json()
    username = str(data.get("username", "")).strip()
    if not username:
        return _bad("用户名不能为空")
    exists = await db.fetch_one("SELECT id FROM accounts WHERE username=?", (username,))
    if exists:
        return _bad("账号已存在")
    await db.execute(
        "INSERT INTO accounts(username, password, remark, server_id) VALUES(?,?,?,?)",
        (username, data.get("password", ""), data.get("remark", ""), int(data.get("server_id", 1))))
    await db.add_log(None, username, "account", "success", "添加账号")
    return {"ok": True}


@router.patch("/api/accounts/{account_id}")
async def api_account_update(account_id: int, request: Request):
    data = await request.json()
    acc = await db.fetch_one("SELECT * FROM accounts WHERE id=?", (account_id,))
    if not acc:
        return _bad("账号不存在", 404)
    sets, args = [], []
    if "password" in data and data["password"]:
        sets.append("password=?"); args.append(data["password"])
    if "server_id" in data:
        sets.append("server_id=?"); args.append(int(data["server_id"]))
        # 换区服 = 旧会话/token 失效
        await db.execute("UPDATE accounts SET gameser_token=NULL WHERE id=?", (account_id,))
    if "remark" in data:
        sets.append("remark=?"); args.append(data["remark"])
    if "enabled" in data:
        sets.append("enabled=?"); args.append(1 if data["enabled"] else 0)
    if sets:
        sets.append("updated_at=datetime('now','localtime')")
        await db.execute(f"UPDATE accounts SET {','.join(sets)} WHERE id=?", (*args, account_id))
    return {"ok": True}


@router.delete("/api/accounts/{account_id}")
async def api_account_delete(account_id: int):
    acc = await db.fetch_one("SELECT username FROM accounts WHERE id=?", (account_id,))
    if not acc:
        return _bad("账号不存在", 404)
    await db.execute("DELETE FROM accounts WHERE id=?", (account_id,))
    await db.execute("DELETE FROM inventory_items WHERE account_id=?", (account_id,))
    await db.execute("DELETE FROM tasks WHERE account_id=?", (account_id,))
    await db.add_log(None, acc["username"], "account", "info", "删除账号及关联数据")
    return {"ok": True}


# ---------------------------------------------------------------------------
# 任务
# ---------------------------------------------------------------------------
@router.post("/api/tasks")
async def api_task_create(request: Request):
    data = await request.json()
    account_id = int(data.get("account_id", 0))
    action = str(data.get("action", ""))
    params = data.get("params") or {}
    acc = await db.fetch_one("SELECT id FROM accounts WHERE id=?", (account_id,))
    if not acc:
        return _bad("账号不存在", 404)
    if action not in ALL_ACTIONS:
        return _bad(f"未知动作 {action}，支持：{ALL_ACTIONS}")
    task_id = await scheduler_create_task(account_id, action, params)
    task = await db.fetch_one("SELECT id, account_id, action, params, status, message, executor_id, created_at FROM tasks WHERE id=?", (task_id,))
    return {"ok": True, "task": task}


async def scheduler_create_task(account_id, action, params):
    from .scheduler import create_task
    return await create_task(account_id, action, params)


@router.get("/api/tasks")
async def api_tasks(account_id: int = 0, status: str = "", limit: int = 50):
    q = "SELECT id, account_id, action, params, status, message, executor_id, result, created_at, updated_at FROM tasks"
    conds, args = [], []
    if account_id:
        conds.append("account_id=?"); args.append(account_id)
    if status:
        conds.append("status=?"); args.append(status)
    if conds:
        q += " WHERE " + " AND ".join(conds)
    q += " ORDER BY id DESC LIMIT ?"
    args.append(min(limit, 200))
    return {"ok": True, "tasks": await db.fetch_all(q, tuple(args))}


@router.get("/api/tasks/{task_id}")
async def api_task_get(task_id: int):
    task = await db.fetch_one(
        "SELECT id, account_id, action, params, status, message, executor_id, result, created_at, updated_at FROM tasks WHERE id=?",
        (task_id,))
    if not task:
        return _bad("任务不存在", 404)
    return {"ok": True, "task": task}


# ---------------------------------------------------------------------------
# 便捷入口：登录（= 提交 login 任务）
# ---------------------------------------------------------------------------
@router.post("/api/accounts/{account_id}/login")
async def api_account_login(account_id: int, request: Request):
    body = {}
    try:
        body = await request.json()
    except Exception:  # noqa: BLE001
        pass
    params = {}
    if isinstance(body, dict) and body.get("captcha"):
        params["captcha"] = body["captcha"]
    acc = await db.fetch_one("SELECT id FROM accounts WHERE id=?", (account_id,))
    if not acc:
        return _bad("账号不存在", 404)
    task_id = await scheduler_create_task(account_id, "login", params)
    task = await db.fetch_one("SELECT id, status FROM tasks WHERE id=?", (task_id,))
    return {"ok": True, "task": task}
