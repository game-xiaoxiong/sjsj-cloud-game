"""总控 HTTP API（Web 管理平台调用）。

所有写操作都需要 JWT（平台用户），游戏账号 owner 与当前用户匹配（或 default）。
任务路由：优先账号 executor_id 指定的执行者；未指定时由 manage 选当前用户
已绑定的空闲执行者。
"""
from __future__ import annotations

import logging

from fastapi import APIRouter, Depends, Request
from fastapi.responses import JSONResponse

from .. import common
from . import db
from .scheduler import scheduler, create_task as scheduler_create_task
from .deps import current_default_user, current_user

log = logging.getLogger("sjsj.master.api")
router = APIRouter()


def _bad(msg: str, code: int = 400):
    return JSONResponse({"ok": False, "error": msg}, status_code=code)


def _can_access(user: dict, owner: str | None) -> bool:
    if not owner:
        return True
    return owner == user["username"] or user["is_default"]


# ---------------------------------------------------------------------------
# 状态 / 执行者
# ---------------------------------------------------------------------------
@router.get("/api/status", dependencies=[Depends(current_user)])
async def api_status(user: dict = Depends(current_user)):
    # 只看当前用户名下（或 default 看全部）的执行者
    from . import users as u
    exes = scheduler.online_executors()
    visible = []
    for c in exes:
        owner = await u.user_of_executor(c.executor_id)
        if owner and owner != user["username"] and not user["is_default"]:
            continue
        visible.append({"executor_id": c.executor_id, "name": c.name,
                        "accounts": sorted(c.accounts), "online_since": c.connected_at,
                        "owner": owner or ""})
    pending = (await db.fetch_one("SELECT COUNT(*) c FROM tasks WHERE status='pending'"))["c"]
    return {"ok": True, "executors": visible, "pending_tasks": pending}


# ---------------------------------------------------------------------------
# 账号 CRUD（owner 必须是当前用户或 default）
# ---------------------------------------------------------------------------
@router.get("/api/accounts", dependencies=[Depends(current_user)])
async def api_accounts(user: dict = Depends(current_user)):
    if user["is_default"]:
        rows = await db.fetch_all(
            """SELECT a.*, (SELECT COUNT(*) FROM inventory_items i WHERE i.account_id=a.id) item_count
               FROM accounts a ORDER BY a.id""")
    else:
        rows = await db.fetch_all(
            """SELECT a.*, (SELECT COUNT(*) FROM inventory_items i WHERE i.account_id=a.id) item_count
               FROM accounts a WHERE a.owner=? ORDER BY a.id""", (user["username"],))
    for r in rows:
        r.pop("gameser_token", None)  # manage 不暴露 token
    return {"ok": True, "accounts": rows}


@router.post("/api/accounts", dependencies=[Depends(current_user)])
async def api_account_create(request: Request, user: dict = Depends(current_user)):
    data = await request.json()
    username = str(data.get("username", "")).strip()
    if not username:
        return _bad("游戏账号不能为空")
    exists = await db.fetch_one("SELECT id FROM accounts WHERE username=? AND owner=?",
                                (username, user["username"]))
    if exists:
        return _bad("该用户下已有此游戏账号")
    remark = data.get("remark", "")
    server_id = int(data.get("server_id", 1))
    executor_id = data.get("executor_id") or ""
    owner = user["username"]
    password = data.get("password") or ""
    # 游戏密码不入库：只存总控内存并下发执行者本地持久化
    await db.execute(
        "INSERT INTO accounts(username, remark, server_id, owner, executor_id) "
        "VALUES(?,?,?,?,?)",
        (username, remark, server_id, owner, executor_id),
    )
    account_id = await db.fetch_one("SELECT id FROM accounts WHERE username=? AND owner=?",
                                    (username, owner))
    account_id = account_id["id"] if account_id else 0
    if password:
        scheduler.account_passwords[account_id] = password
        await scheduler.push_account_config(account_id, username, password, owner,
                                            executor_id)
    await db.add_log(None, username, "account", "success",
                     f"添加游戏账号（{owner}）")
    return {"ok": True}


@router.patch("/api/accounts/{account_id}", dependencies=[Depends(current_user)])
async def api_account_update(account_id: int, request: Request,
                            user: dict = Depends(current_user)):
    data = await request.json()
    acc = await db.fetch_one("SELECT * FROM accounts WHERE id=?", (account_id,))
    if not acc:
        return _bad("账号不存在", 404)
    if not _can_access(user, acc["owner"]):
        return _bad("不是你的账号", 403)
    sets, args = [], []
    if "remark" in data:
        sets.append("remark=?"); args.append(data["remark"])
    if "server_id" in data:
        sets.append("server_id=?"); args.append(int(data["server_id"]))
        await db.execute("UPDATE accounts SET gameser_token=NULL WHERE id=?", (account_id,))
    if "executor_id" in data:
        sets.append("executor_id=?")
        args.append(data.get("executor_id") or "")
    if data.get("password"):
        # 游戏密码不入库：总控内存暂存 → 下发执行者本地
        scheduler.account_passwords[account_id] = data["password"]
        await scheduler.push_account_config(account_id, acc["username"],
                                            data["password"], user["username"],
                                            data.get("executor_id") or acc["executor_id"] or "")
    if "enabled" in data:
        sets.append("enabled=?"); args.append(1 if data["enabled"] else 0)
    if sets:
        sets.append("updated_at=datetime('now','localtime')")
        await db.execute(f"UPDATE accounts SET {','.join(sets)} WHERE id=?", (*args, account_id))
    return {"ok": True}


@router.delete("/api/accounts/{account_id}", dependencies=[Depends(current_user)])
async def api_account_delete(account_id: int, user: dict = Depends(current_user)):
    acc = await db.fetch_one("SELECT username, owner, executor_id FROM accounts WHERE id=?", (account_id,))
    if not acc:
        return _bad("账号不存在", 404)
    if not _can_access(user, acc["owner"]):
        return _bad("不是你的账号", 403)
    await db.execute("DELETE FROM accounts WHERE id=?", (account_id,))
    await db.execute("DELETE FROM inventory_items WHERE account_id=?", (account_id,))
    await db.execute("DELETE FROM tasks WHERE account_id=?", (account_id,))
    scheduler.account_passwords.pop(account_id, None)
    await scheduler.push_account_config(account_id, acc["username"], None,
                                        user["username"], acc["executor_id"] or "",
                                        delete=True)
    await db.add_log(None, acc["username"], "account", "info", "删除账号及关联数据")
    return {"ok": True}


# ---------------------------------------------------------------------------
# 任务
# ---------------------------------------------------------------------------
@router.post("/api/tasks", dependencies=[Depends(current_user)])
async def api_task_create(request: Request, user: dict = Depends(current_user)):
    data = await request.json()
    account_id = int(data.get("account_id", 0))
    action = str(data.get("action", ""))
    params = data.get("params") or {}
    acc = await db.fetch_one("SELECT * FROM accounts WHERE id=?", (account_id,))
    if not acc:
        return _bad("账号不存在", 404)
    if not _can_access(user, acc["owner"]):
        return _bad("不是你的账号", 403)
    if action not in common.ALL_ACTIONS:
        return _bad(f"未知动作 {action}，支持：{common.ALL_ACTIONS}")
    task_id = await scheduler_create_task(account_id, action, params,
                                          preferred_executor=acc["executor_id"] or None,
                                          owner=username_for(user))
    task = await db.fetch_one(
        "SELECT id, account_id, action, params, status, message, executor_id, created_at "
        "FROM tasks WHERE id=?", (task_id,))
    return {"ok": True, "task": task}


def username_for(user: dict) -> str:
    return user["username"]


@router.get("/api/tasks", dependencies=[Depends(current_user)])
async def api_tasks(account_id: int = 0, status: str = "", limit: int = 50,
                    user: dict = Depends(current_user)):
    q = ("SELECT t.*, a.username game_username FROM tasks t "
         "LEFT JOIN accounts a ON a.id=t.account_id")
    conds, args = [], []
    if account_id:
        conds.append("t.account_id=?"); args.append(account_id)
    if status:
        conds.append("t.status=?"); args.append(status)
    if not user["is_default"]:
        conds.append("a.owner=?"); args.append(user["username"])
    if conds:
        q += " WHERE " + " AND ".join(conds)
    q += " ORDER BY t.id DESC LIMIT ?"
    args.append(min(limit, 200))
    rows = await db.fetch_all(q, tuple(args))
    for r in rows:
        r.pop("gameser_token", None)
    return {"ok": True, "tasks": rows}


@router.get("/api/tasks/{task_id}", dependencies=[Depends(current_user)])
async def api_task_get(task_id: int, user: dict = Depends(current_user)):
    task = await db.fetch_one(
        """SELECT t.*, a.username game_username, a.owner FROM tasks t
           LEFT JOIN accounts a ON a.id=t.account_id WHERE t.id=?""", (task_id,))
    if not task:
        return _bad("任务不存在", 404)
    if not _can_access(user, task["owner"]):
        return _bad("不是你的任务", 403)
    return {"ok": True, "task": task}


# ---------------------------------------------------------------------------
# 便捷入口：登录（= 提交 login 任务）
# ---------------------------------------------------------------------------
@router.post("/api/accounts/{account_id}/login", dependencies=[Depends(current_user)])
async def api_account_login(account_id: int, request: Request,
                            user: dict = Depends(current_user)):
    body = {}
    try:
        body = await request.json()
    except Exception:  # noqa: BLE001
        pass
    params = {}
    if isinstance(body, dict) and body.get("captcha"):
        params["captcha"] = body["captcha"]
    acc = await db.fetch_one("SELECT * FROM accounts WHERE id=?", (account_id,))
    if not acc:
        return _bad("账号不存在", 404)
    if not _can_access(user, acc["owner"]):
        return _bad("不是你的账号", 403)
    task_id = await scheduler_create_task(
        account_id, "login", params,
        preferred_executor=acc["executor_id"] or None,
        owner=user["username"])
    task = await db.fetch_one("SELECT id, status FROM tasks WHERE id=?", (task_id,))
    return {"ok": True, "task": task}
