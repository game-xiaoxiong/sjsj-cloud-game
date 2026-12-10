"""总控依赖：FastAPI 依赖注入，校验 Authorization: Bearer <JWT>。

用法：
    @router.get("/api/tasks", dependencies=[Depends(current_user)])
    async def list_tasks(request: Request, user: dict = Depends(current_user)):
        ...
"""
from __future__ import annotations

from fastapi import Depends, HTTPException, Request
from fastapi.security import HTTPAuthorizationCredentials, HTTPBearer

from .. import common
from . import users

_bearer = HTTPBearer(auto_error=False)


async def _verify(creds: HTTPAuthorizationCredentials | None) -> dict:
    if not creds or creds.scheme.lower() != "bearer":
        raise HTTPException(401, "未登录")
    payload = common.verify_jwt(creds.credentials)
    if not payload:
        raise HTTPException(401, "登录已过期或凭证无效")
    username = payload.get("sub", "")
    user = await users.get_user(username)
    if not user:
        raise HTTPException(401, "用户不存在")
    if user["expired_at"] and user["expired_at"] < __import__("time").time():
        raise HTTPException(401, "账号已过期，请续费")
    return user


async def current_user(creds: HTTPAuthorizationCredentials | None = Depends(_bearer)) -> dict:
    return await _verify(creds)


# 仅 default 用户可调
async def current_default_user(user: dict = Depends(current_user)) -> dict:
    if not user["is_default"]:
        raise HTTPException(403, "仅 default 账号可操作")
    return user


# 仅该用户名下的资源
async def owner_or_default(request: Request, user: dict = Depends(current_user)) -> dict:
    """用于校验"资源归属"：从 query path 参数里拿 owner，必须是 user 自己或 default。"""
    owner = request.path_params.get("owner") or request.query_params.get("owner") or ""
    if owner and owner != user["username"] and not user["is_default"]:
        raise HTTPException(403, "不是你的资源")
    return user
