"""Web → 总控 HTTP 客户端：任务提交/查询、账号写操作。"""
from __future__ import annotations

import logging

import httpx

from ..common import ACTION_INVENTORY_REFRESH, ACTION_LOGIN, ACTION_SOULCATCH, master_base_url

log = logging.getLogger("sjsj.web.api")

_client: httpx.AsyncClient | None = None


def client() -> httpx.AsyncClient:
    global _client
    if _client is None or _client.is_closed:
        _client = httpx.AsyncClient(base_url=master_base_url(), timeout=15)
    return _client


async def _call(method: str, path: str, json_body: dict | None = None) -> dict:
    r = await client().request(method, path, json=json_body)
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
    r = await client().get("/api/tasks", params=params)
    try:
        return r.json()
    except Exception:  # noqa: BLE001
        return {"ok": False, "error": f"总控响应异常 HTTP {r.status_code}", "tasks": []}


async def get_status() -> dict:
    return await _call("GET", "/api/status")


# ---------------------------------------------------------------------------
# 账号写操作（主库只由总控写）
# ---------------------------------------------------------------------------
async def add_account(username: str, password: str, remark: str, server_id: int) -> dict:
    return await _call("POST", "/api/accounts",
                       {"username": username, "password": password,
                        "remark": remark, "server_id": server_id})


async def update_account(account_id: int, data: dict) -> dict:
    return await _call("PATCH", f"/api/accounts/{account_id}", data)


async def delete_account(account_id: int) -> dict:
    return await _call("DELETE", f"/api/accounts/{account_id}")


# 便捷封装：按动作创建任务
async def inventory_refresh_task(account_id: int, category: int = 1) -> dict:
    return await create_task(account_id, ACTION_INVENTORY_REFRESH, {"category": category})


async def soulcatch_task(account_id: int, params: dict) -> dict:
    return await create_task(account_id, ACTION_SOULCATCH, params)
