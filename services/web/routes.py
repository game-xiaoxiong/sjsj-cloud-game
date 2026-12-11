"""Web 管理平台路由：页面渲染（共享只读库）+ 任务提交（走总控 API）。

三服务架构下的职责变化：
- 页面数据（账号/背包/日志）：读共享库（主库由总控写入）
- 写操作（账号增删改/登录/背包刷新/猎魂）：全部转发总控，任务化执行
"""
from __future__ import annotations

import json
import logging
from pathlib import Path
from typing import Any

import httpx
from fastapi import APIRouter, HTTPException, Request, Response
from fastapi.responses import HTMLResponse, JSONResponse
from fastapi.templating import Jinja2Templates

from ..common import master_base_url, verify_jwt
from . import api_client, config, icons, reader

log = logging.getLogger("sjsj.web")

templates = Jinja2Templates(directory=str(config.TEMPLATES_DIR))
router = APIRouter()


async def _is_default(request: Request) -> bool:
    payload = verify_jwt(request.cookies.get("sjsj_token", ""))
    if not payload:
        return False
    row = await reader.fetch_one(
        "SELECT is_default FROM users WHERE username=?", (payload.get("sub", ""),))
    return bool(row and row["is_default"])


# ===========================================================================
# 登录端（首屏）：指定 manage 服务器地址 + 平台账号 + JWT
# ===========================================================================
@router.get("/login", response_class=HTMLResponse)
async def page_login(request: Request):
    return templates.TemplateResponse(request, "login.html", {
        "default_manage": master_base_url(), "nav": "login", "title": "登录",
    })


@router.post("/api/web/login")
async def api_web_login(request: Request):
    data = await request.json()
    manage = str(data.get("manage_base") or "").strip().rstrip("/") or master_base_url()
    if not (manage.startswith("http://") or manage.startswith("https://")):
        return JSONResponse({"ok": False, "error": "manage 地址需以 http:// 或 https:// 开头"},
                            status_code=400)
    try:
        async with httpx.AsyncClient(timeout=15) as hc:
            r = await hc.post(f"{manage}/api/auth/login", json={
                "username": data.get("username", ""),
                "password": data.get("password", ""),
            })
            j = r.json()
    except Exception as e:  # noqa: BLE001
        return JSONResponse({"ok": False, "error": f"无法连接 manage 服务: {e}"},
                            status_code=502)
    if not j.get("ok"):
        return JSONResponse(j, status_code=401)
    resp = JSONResponse({"ok": True, "username": j.get("username"),
                         "is_default": j.get("is_default"),
                         "expired_at": j.get("expired_at", 0)})
    # token httpOnly；manage 地址普通 cookie 便于前端读取展示
    resp.set_cookie("sjsj_token", j["token"], httponly=True, samesite="lax")
    resp.set_cookie("sjsj_manage", manage, httponly=False, samesite="lax")
    return resp


@router.get("/api/web/me")
async def api_web_me(request: Request):
    token = request.cookies.get("sjsj_token", "")
    payload = verify_jwt(token)
    if not payload:
        return JSONResponse({"ok": False, "error": "未登录或已过期"}, status_code=401)
    username = payload.get("sub", "")
    row = await reader.fetch_one("SELECT expired_at, is_default FROM users WHERE username=?",
                                 (username,))
    expired_at = (row or {}).get("expired_at", 0) or 0
    return {"ok": True, "username": username,
            "is_default": bool((row or {}).get("is_default")),
            "expired_at": expired_at,
            "manage_base": request.cookies.get("sjsj_manage") or ""}


@router.post("/api/web/logout")
async def api_web_logout():
    resp = JSONResponse({"ok": True})
    resp.delete_cookie("sjsj_token")
    resp.delete_cookie("sjsj_manage")
    return resp


# ===========================================================================
# 页面（共享只读渲染）
# ===========================================================================
@router.get("/", response_class=HTMLResponse)
async def page_home(request: Request):
    """任务控制台：三栏（账号列表 / 功能列表 / 任务日志）。"""
    # 武魂下拉：官方 propCatchGod 配置（静态数据）
    import json
    souls: list[dict] = []
    f = config.DATA_DIR / "catch_souls.json"
    if f.exists():
        souls = json.loads(f.read_text("utf-8"))
    soul_options = [{"value": s["soul_id"],
                     "label": f"{s['soul_id']} - {s['name']}"
                              + ("（绝版）" if s.get("out_of_print") else "")}
                    for s in souls]
    return templates.TemplateResponse(request, "console.html", {
        "soul_options": soul_options,
        "nav": "console", "title": "任务控制台",
    })


@router.get("/accounts", response_class=HTMLResponse)
async def page_accounts(request: Request):
    accounts = await reader.fetch_all(
        "SELECT a.*, (SELECT COUNT(*) FROM inventory_items i WHERE i.account_id=a.id) item_count "
        "FROM accounts a ORDER BY a.id"
    )
    return templates.TemplateResponse(request, "accounts.html", {
        "accounts": accounts, "servers": await reader.game_server_list(),
        "nav": "accounts", "title": "账号管理",
    })


@router.get("/inventory", response_class=HTMLResponse)
async def page_inventory(request: Request, account_id: int | None = None):
    accounts = await reader.fetch_all("SELECT id, username, remark, status FROM accounts ORDER BY id")
    items: list[dict[str, Any]] = []
    if account_id:
        rows = await reader.fetch_all(
            "SELECT i.*, c.file_path icon_path, c.status icon_status "
            "FROM inventory_items i LEFT JOIN icon_cache c ON c.res_id=i.res_id "
            "WHERE i.account_id=? ORDER BY i.category, i.index_slot, i.id", (account_id,)
        )
        for r in rows:
            r["extra"] = ""
            items.append(r)
    return templates.TemplateResponse(request, "inventory.html", {
        "accounts": accounts, "items": items, "selected": account_id,
        "nav": "inventory", "title": "背包材料",
    })


@router.get("/soulcatch", response_class=HTMLResponse)
async def page_soulcatch(request: Request):
    accounts = await reader.fetch_all("SELECT * FROM accounts ORDER BY id")
    # 武魂下拉：官方 propCatchGod 配置（静态数据，Web 本地读取）
    import json
    souls: list[dict] = []
    f = config.DATA_DIR / "catch_souls.json"
    if f.exists():
        souls = json.loads(f.read_text("utf-8"))
    soul_options = [{"value": s["soul_id"],
                     "label": f"{s['soul_id']} - {s['name']} [{s.get('scene','')}]"
                              + ("（已绝版）" if s.get("out_of_print") else "")}
                    for s in souls]
    return templates.TemplateResponse(request, "soulcatch.html", {
        "accounts": accounts, "soul_options": soul_options,
        "nav": "soulcatch", "title": "魂器捕捉",
    })


@router.get("/logs", response_class=HTMLResponse)
async def page_logs(request: Request, account_id: int | None = None, level: str | None = None):
    clauses, args = [], []
    if account_id:
        clauses.append("account_id=?"); args.append(account_id)
    if level:
        clauses.append("level=?"); args.append(level)
    where = " WHERE " + " AND ".join(clauses) if clauses else ""
    logs = await reader.fetch_all(f"SELECT * FROM op_logs{where} ORDER BY id DESC LIMIT 300", tuple(args))
    return templates.TemplateResponse(request, "logs.html", {
        "logs": logs, "accounts": await reader.fetch_all("SELECT id, username FROM accounts"),
        "nav": "logs", "title": "操作日志",
    })


# ===========================================================================
# 账号读（控制台 JS 实时刷新：读共享库）
# ===========================================================================
@router.get("/api/accounts")
async def api_accounts_list():
    """转查总控：按当前平台用户过滤（只看到自己的游戏账号）。"""
    return JSONResponse(await api_client.list_accounts())


# ===========================================================================
# 账号写操作（转发总控）
# ===========================================================================
@router.post("/api/accounts")
async def api_add_account(request: Request):
    data = await request.json()
    r = await api_client.add_account(
        str(data.get("username", "")).strip(), data.get("password", ""),
        data.get("remark", ""), int(data.get("server_id", 1)),
        executor_id=data.get("executor_id", ""))
    return JSONResponse(r, status_code=200 if r.get("ok") else 400)


@router.post("/api/accounts/{account_id}/update")
async def api_update_account(account_id: int, request: Request):
    data = await request.json()
    r = await api_client.update_account(account_id, data)
    return JSONResponse(r, status_code=200 if r.get("ok") else 400)


@router.post("/api/accounts/{account_id}/delete")
async def api_delete_account(account_id: int):
    r = await api_client.delete_account(account_id)
    return JSONResponse(r, status_code=200 if r.get("ok") else 400)


# ===========================================================================
# 任务提交与轮询（登录 / 背包刷新 / 猎魂 → 总控 → 执行者）
# ===========================================================================
@router.post("/api/accounts/{account_id}/login")
async def api_login(account_id: int, request: Request):
    body: dict = {}
    try:
        body = await request.json()
    except Exception:  # noqa: BLE001
        pass
    try:
        r = await api_client.login_task(account_id, body.get("captcha"))
    except Exception as e:  # noqa: BLE001
        return JSONResponse({"ok": False, "error": f"无法连接总控服务: {e}"}, status_code=502)
    return JSONResponse(r, status_code=200 if r.get("ok") else 400)


@router.post("/api/accounts/{account_id}/inventory/refresh")
async def api_inventory_refresh(account_id: int):
    try:
        r = await api_client.inventory_refresh_task(account_id)
    except Exception as e:  # noqa: BLE001
        return JSONResponse({"ok": False, "error": f"无法连接总控服务: {e}"}, status_code=502)
    return JSONResponse(r, status_code=200 if r.get("ok") else 400)


@router.post("/api/accounts/{account_id}/quiz")
async def api_quiz(account_id: int, request: Request):
    data = await request.json()
    max_q = int(data.get("max_questions", 15))
    if max_q < 1 or max_q > 50:
        return JSONResponse({"ok": False, "error": "max_questions 1~50"}, status_code=400)
    try:
        r = await api_client.quiz_task(account_id, max_q)
    except Exception as e:  # noqa: BLE001
        return JSONResponse({"ok": False, "error": f"无法连接总控服务: {e}"}, status_code=502)
    return JSONResponse(r, status_code=200 if r.get("ok") else 400)


@router.post("/api/accounts/{account_id}/kingdom/auto")
async def api_kingdom_auto(account_id: int, request: Request):
    data = await request.json()
    collect = bool(data.get("collect", True))
    hatch = bool(data.get("hatch", True))
    max_rounds = int(data.get("max_rounds", 0))
    max_duration = float(data.get("max_duration", 0))
    min_interval = float(data.get("min_interval", 3.0))
    player_id = int(data.get("player_id", 0))
    if max_rounds < 0 or max_rounds > 10000 or max_duration < 0 or min_interval < 1:
        return JSONResponse({"ok": False, "error": "轮数 0~10000，时长≥0，间隔≥1秒"}, status_code=400)
    if not collect and not hatch:
        return JSONResponse({"ok": False, "error": "采集与孵蛋至少启用一项"}, status_code=400)
    try:
        r = await api_client.kingdom_auto_task(account_id, {
            "collect": collect, "hatch": hatch, "max_rounds": max_rounds,
            "max_duration": max_duration, "min_interval": min_interval,
            "player_id": player_id})
    except Exception as e:  # noqa: BLE001
        return JSONResponse({"ok": False, "error": f"无法连接总控服务: {e}"}, status_code=502)
    return JSONResponse(r, status_code=200 if r.get("ok") else 400)


@router.post("/api/accounts/{account_id}/soulcatch")
async def api_soulcatch(account_id: int, request: Request):
    data = await request.json()
    soul_id = int(data.get("soul_id", 0))
    catch_type = int(data.get("catch_type", 3))
    count = int(data.get("count", 4))
    interval = float(data.get("interval", 1.5))
    # 参数校验（官方 propCatchGod 配置）；品质自动挑最高，不再手填 quality_type
    if catch_type not in (1, 3):
        return JSONResponse({"ok": False, "error": "catchType 仅支持 1/3"}, status_code=400)
    if count < 0 or count > 20 or interval < 0.3:
        return JSONResponse({"ok": False, "error": "轮数 0~20（0=直到灵力耗尽），间隔至少 0.3 秒"}, status_code=400)
    try:
        r = await api_client.soulcatch_task(account_id, {
            "soul_id": soul_id, "catch_type": catch_type,
            "count": count, "interval": interval})
    except Exception as e:  # noqa: BLE001
        return JSONResponse({"ok": False, "error": f"无法连接总控服务: {e}"}, status_code=502)
    return JSONResponse(r, status_code=200 if r.get("ok") else 400)


@router.get("/api/tasks")
async def api_tasks(account_id: int = 0, status: str = "", limit: int = 30):
    """最近任务列表（转查总控）。"""
    try:
        r = await api_client.list_tasks(account_id, status, limit)
    except Exception as e:  # noqa: BLE001
        return JSONResponse({"ok": False, "error": f"无法连接总控服务: {e}", "tasks": []},
                            status_code=502)
    return JSONResponse(r)


@router.get("/api/tasks/{task_id}")
async def api_task_get(task_id: int):
    """任务状态轮询（前端 JS 循环调用直至终态）。"""
    try:
        r = await api_client.get_task(task_id)
    except Exception as e:  # noqa: BLE001
        return JSONResponse({"ok": False, "error": f"无法连接总控服务: {e}"}, status_code=502)
    return JSONResponse(r)


@router.get("/api/status")
async def api_status():
    """总控/执行者在线状态。"""
    try:
        r = await api_client.get_status()
    except Exception as e:  # noqa: BLE001
        return JSONResponse({"ok": False, "error": f"无法连接总控服务: {e}",
                             "executors": [], "pending_tasks": 0}, status_code=502)
    return JSONResponse(r)


# ===========================================================================
# 执行者（电脑）绑定：把 worker 的 UUID 绑定到当前平台账号
# ===========================================================================
@router.get("/api/executors")
async def api_executors():
    return JSONResponse(await api_client.list_executors())


@router.post("/api/executors/bind")
async def api_executors_bind(request: Request):
    data = await request.json()
    return JSONResponse(await api_client.bind_executor(data.get("executor_id", "")))


@router.post("/api/executors/{eid}/unbind")
async def api_executors_unbind(eid: str):
    return JSONResponse(await api_client.unbind_executor(eid))


# ===========================================================================
# 平台用户管理（仅 default 可用）
# ===========================================================================
@router.get("/api/users")
async def api_users(request: Request):
    if not await _is_default(request):
        return JSONResponse({"ok": False, "error": "仅 default 账号可管理用户"}, status_code=403)
    return JSONResponse(await api_client.list_users())


@router.post("/api/users")
async def api_users_create(request: Request):
    if not await _is_default(request):
        return JSONResponse({"ok": False, "error": "仅 default 账号可管理用户"}, status_code=403)
    data = await request.json()
    return JSONResponse(await api_client.create_user(
        str(data.get("username", "")).strip(), data.get("password", ""),
        int(data.get("expired_at", 0))))


@router.post("/api/users/{name}/expire")
async def api_users_expire(name: str, request: Request):
    if not await _is_default(request):
        return JSONResponse({"ok": False, "error": "仅 default 账号可管理用户"}, status_code=403)
    data = await request.json()
    return JSONResponse(await api_client.set_user_expire(
        name, int(data.get("expired_at", 0))))


# ===========================================================================
# 图标
# ===========================================================================
@router.get("/icon-file/{res_id}")
async def icon_file(res_id: int):
    p = config.ICON_CACHE_DIR / f"icon_{res_id}.bin"
    if not p.exists():
        rec = await icons.get_icon(res_id)
        p = config.ICON_CACHE_DIR / Path(rec["file_path"]).name
    if not p.exists():
        raise HTTPException(404, "图标不存在")
    data = p.read_bytes()
    is_png = data[:4] == b"\x89PNG"
    return Response(data, media_type="image/png" if is_png else "image/svg+xml")
