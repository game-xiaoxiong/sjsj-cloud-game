"""平台用户认证 API（manage 侧）。

- POST /api/auth/login            登录，签 JWT（含过期时间；default 无过期）
- GET  /api/auth/me               当前用户信息 + 过期状态
- POST /api/auth/register         创建新用户（仅 default 可调；默认 7 天）
- POST /api/users/{name}/expire   改过期时间（仅 default 可调）
- GET  /api/executors             当前用户绑定的执行者列表
- POST /api/executors/bind        绑定执行者 UUID 到当前用户
- POST /api/executors/{id}/unbind 解绑执行者
"""
from __future__ import annotations

import logging
import time

from fastapi import APIRouter, Depends, Request
from fastapi.responses import JSONResponse

from .. import common
from . import db, users
from .deps import current_default_user, current_user

log = logging.getLogger("sjsj.master.auth")
router = APIRouter()


def _bad(msg: str, code: int = 400):
    return JSONResponse({"ok": False, "error": msg}, status_code=code)


# ---------------------------------------------------------------------------
# 登录 / 当前用户
# ---------------------------------------------------------------------------
@router.post("/api/auth/login")
async def api_login(request: Request):
    data = await request.json()
    username = str(data.get("username", "")).strip()
    password = data.get("password", "")
    if not username or not password:
        return _bad("用户名/密码不能为空")
    user = await users.authenticate(username, password)
    if not user:
        status = await users.user_status(username)
        if status.get("expired"):
            return _bad("账号已过期，请联系管理员续费", 401)
        return _bad("用户名或密码错误", 401)
    # 签 JWT：default 账号无过期（exp=0），普通账号 7 天
    now = common.now_ts()
    ttl = (common.DEFAULT_JWT_TTL_FOR_DEFAULT_USER
           if user["is_default"] else common.DEFAULT_JWT_TTL)
    token = common.sign_jwt({"sub": username, "exp": now + ttl})
    return {
        "ok": True,
        "token": token,
        "username": username,
        "is_default": bool(user["is_default"]),
        "expired_at": user["expired_at"] or 0,
        "token_ttl": ttl,
    }


@router.get("/api/auth/me")
async def api_me(user: dict = Depends(current_user)):
    return {
        "ok": True,
        "username": user["username"],
        "is_default": bool(user["is_default"]),
        "expired_at": user["expired_at"] or 0,
        "expired": bool(user["expired_at"] and user["expired_at"] < time.time()),
    }


# ---------------------------------------------------------------------------
# 用户管理（仅 default）
# ---------------------------------------------------------------------------
@router.post("/api/auth/register", dependencies=[Depends(current_default_user)])
async def api_register(request: Request):
    data = await request.json()
    username = str(data.get("username", "")).strip()
    password = data.get("password", "")
    if len(username) < 2 or len(password) < 4:
        return _bad("用户名至少 2 位、密码至少 4 位")
    # 默认 7 天过期；可传 expired_at（秒时间戳，0 = 永不过期）
    expired_at = data.get("expired_at")
    try:
        if expired_at is None:
            expired_at = common.now_ts() + common.DEFAULT_JWT_TTL
        u = await users.create_user(username, password, expired_at)
    except ValueError as e:
        return _bad(str(e))
    log.info("default 创建用户 %s（过期 %s）", username, expired_at)
    return {"ok": True, "user": {
        "username": u["username"], "expired_at": u["expired_at"] or 0,
        "is_default": bool(u["is_default"])}}


@router.get("/api/users", dependencies=[Depends(current_default_user)])
async def api_users_list():
    rows = await db.fetch_all(
        "SELECT id, username, expired_at, is_default, created_at FROM users ORDER BY id")
    return {"ok": True, "users": rows}


@router.post("/api/users/{name}/expire", dependencies=[Depends(current_default_user)])
async def api_user_expire(name: str, request: Request):
    data = await request.json()
    # expired_at：秒时间戳或 0；0 = 永不过期
    expired_at = data.get("expired_at", 0)
    try:
        u = await users.update_expiration(name, int(expired_at) if expired_at else 0)
    except Exception as e:  # noqa: BLE001
        return _bad(f"修改失败: {e}")
    if not u:
        return _bad("用户不存在", 404)
    return {"ok": True, "user": {
        "username": u["username"], "expired_at": u["expired_at"] or 0,
        "is_default": bool(u["is_default"])}}


# ---------------------------------------------------------------------------
# 执行者（电脑）绑定
# ---------------------------------------------------------------------------
@router.get("/api/executors")
async def api_executors_list(user: dict = Depends(current_user)):
    rows = await users.list_executors_for_user(user["username"])
    return {"ok": True, "executors": rows}


@router.post("/api/executors/bind")
async def api_executors_bind(request: Request, user: dict = Depends(current_user)):
    data = await request.json()
    eid = str(data.get("executor_id", "")).strip()
    if not eid:
        return _bad("executor_id 不能为空")
    try:
        await users.bind_executor(user["username"], eid)
    except ValueError as e:
        return _bad(str(e))
    return {"ok": True, "executor_id": eid, "username": user["username"]}


@router.post("/api/executors/{eid}/unbind")
async def api_executors_unbind(eid: str, user: dict = Depends(current_user)):
    await users.unbind_executor(user["username"], eid)
    return {"ok": True, "executor_id": eid}
