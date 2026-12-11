"""Web → 总控 HTTP 客户端：任务提交/查询、账号写操作。"""
from __future__ import annotations

import contextvars
import logging

import httpx

from ..common import (ACTION_INVENTORY_REFRESH, ACTION_KINGDOM_AUTO, ACTION_LOGIN,
                      ACTION_QUIZ, ACTION_SOULCATCH, master_base_url, verify_jwt)

log = logging.getLogger("sjsj.web.api")

# 每次 HTTP 请求由中间件注入：manage 地址 + 平台用户 JWT
_manage_base: contextvars.ContextVar[str] = contextvars.ContextVar(
    "manage_base", default=master_base_url())
_token: contextvars.ContextVar[str] = contextvars.ContextVar("token", default="")


def configure(manage_base: str, token: str):
    """设置本次请求的 manage 地址与 token，返回 reset token。"""
    t1 = _manage_base.set(manage_base.rstrip("/") or master_base_url())
    t2 = _token.set(token)
    return (t1, t2)


def reset(tokens) -> None:
    _manage_base.reset(tokens[0])
    _token.reset(tokens[1])


_client: httpx.AsyncClient | None = None
_client_base: str = ""


def client() -> httpx.AsyncClient:
    global _client, _client_base
    base = _manage_base.get()
    if _client is None or _client.is_closed or _client_base != base:
        _client = httpx.AsyncClient(base_url=base, timeout=20)
        _client_base = base
    return _client


def headers() -> dict[str, str]:
    tok = _token.get()
    return {"Authorization": f"Bearer {tok}"} if tok else {}


async def _call(method: str, path: str, json_body: dict | None = None) -> dict:
    try:
        r = await client().request(method, path, json=json_body, headers=headers())
    except Exception as e:  # noqa: BLE001
        return {"ok": False, "error": f"无法连接总控服务: {e}"}
    try:
        return r.json()
    except Exception:  # noqa: BLE001
        return {"ok": False, "error": f"总控响应异常 HTTP {r.status_code}"}


# ---------------------------------------------------------------------------
# 任务
# ---------------------------------------------------------------------------
async def create_task(account_id: int, action: str, params: dict) -> dict:
    return await _call("POST", "/api/tasks",
                       {"account_id": account_id, "action": action, "params": params})


async def login_task(account_id: int, captcha: str | None = None) -> dict:
    return await _call("POST", f"/api/accounts/{account_id}/login",
                       {"captcha": captcha} if captcha else {})


async def get_task(task_id: int) -> dict:
    return await _call("GET", f"/api/tasks/{task_id}")


async def list_tasks(account_id: int = 0, status: str = "", limit: int = 30) -> dict:
    params = {"limit": limit}
    if account_id:
        params["account_id"] = account_id
    if status:
        params["status"] = status
    r = await client().get("/api/tasks", params=params, headers=headers())
    try:
        return r.json()
    except Exception:  # noqa: BLE001
        return {"ok": False, "error": f"总控响应异常 HTTP {r.status_code}", "tasks": []}


async def get_status() -> dict:
    return await _call("GET", "/api/status")


async def list_accounts() -> dict:
    return await _call("GET", "/api/accounts")


async def list_executors() -> dict:
    return await _call("GET", "/api/executors")


async def bind_executor(executor_id: str) -> dict:
    return await _call("POST", "/api/executors/bind", {"executor_id": executor_id})


async def unbind_executor(executor_id: str) -> dict:
    return await _call("POST", f"/api/executors/{executor_id}/unbind")


# 平台用户管理（default）
async def list_users() -> dict:
    return await _call("GET", "/api/users")


async def create_user(username: str, password: str, expired_at: int = 0) -> dict:
    return await _call("POST", "/api/auth/register",
                       {"username": username, "password": password,
                        "expired_at": expired_at})


async def set_user_expire(username: str, expired_at: int) -> dict:
    return await _call("POST", f"/api/users/{username}/expire",
                       {"expired_at": expired_at})


# ---------------------------------------------------------------------------
# 账号写操作（主库只由总控写）
# ---------------------------------------------------------------------------
async def add_account(username: str, password: str, remark: str, server_id: int,
                      executor_id: str = "") -> dict:
    return await _call("POST", "/api/accounts",
                       {"username": username, "password": password,
                        "remark": remark, "server_id": server_id,
                        "executor_id": executor_id})


async def update_account(account_id: int, data: dict) -> dict:
    return await _call("PATCH", f"/api/accounts/{account_id}", data)


async def delete_account(account_id: int) -> dict:
    return await _call("DELETE", f"/api/accounts/{account_id}")


# 便捷封装：按动作创建任务
async def inventory_refresh_task(account_id: int, category: int = 1) -> dict:
    return await create_task(account_id, ACTION_INVENTORY_REFRESH, {"category": category})


async def soulcatch_task(account_id: int, params: dict) -> dict:
    return await create_task(account_id, ACTION_SOULCATCH, params)


async def quiz_task(account_id: int, max_questions: int = 15) -> dict:
    return await create_task(account_id, ACTION_QUIZ,
                             {"max_questions": max_questions})


async def kingdom_auto_task(account_id: int, params: dict) -> dict:
    return await create_task(account_id, ACTION_KINGDOM_AUTO, params)
