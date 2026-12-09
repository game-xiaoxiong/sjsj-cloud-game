"""Web 管理平台路由：页面渲染（共享只读库）+ 任务提交（走总控 API）。

三服务架构下的职责变化：
- 页面数据（账号/背包/日志）：读共享库（主库由总控写入）
- 写操作（账号增删改/登录/背包刷新/猎魂）：全部转发总控，任务化执行
"""
from __future__ import annotations

import logging
from pathlib import Path
from typing import Any

from fastapi import APIRouter, HTTPException, Request, Response
from fastapi.responses import HTMLResponse, JSONResponse
from fastapi.templating import Jinja2Templates

from . import api_client, config, icons, reader

log = logging.getLogger("sjsj.web")

templates = Jinja2Templates(directory=str(config.TEMPLATES_DIR))
router = APIRouter()


# ===========================================================================
# 页面（共享只读渲染）
# ===========================================================================
@router.get("/", response_class=HTMLResponse)
async def page_home(request: Request):
    accounts = await reader.fetch_all("SELECT * FROM accounts ORDER BY id")
    logs = await reader.fetch_all("SELECT * FROM op_logs ORDER BY id DESC LIMIT 20")
    try:
        status = await api_client.get_status()
        executors = status.get("executors", [])
    except Exception:  # noqa: BLE001
        executors = []
    stats = {
        "accounts": len(accounts),
        "online": sum(1 for a in accounts if a["status"] == "online"),
        "items": (await reader.fetch_one("SELECT COUNT(*) c FROM inventory_items"))["c"],
        "icons": (await reader.fetch_one("SELECT COUNT(*) c FROM icon_cache WHERE status='ok'"))["c"],
        "executors": len(executors),
    }
    return templates.TemplateResponse(request, "index.html", {
        "accounts": accounts, "logs": logs, "stats": stats, "executors": executors,
        "nav": "home", "title": "总览",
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
# 账号写操作（转发总控）
# ===========================================================================
@router.post("/api/accounts")
async def api_add_account(request: Request):
    data = await request.json()
    r = await api_client.add_account(
        str(data.get("username", "")).strip(), data.get("password", ""),
        data.get("remark", ""), int(data.get("server_id", 1)))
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


@router.post("/api/accounts/{account_id}/soulcatch")
async def api_soulcatch(account_id: int, request: Request):
    data = await request.json()
    soul_id = int(data.get("soul_id", 0))
    catch_type = int(data.get("catch_type", 3))
    quality_type = int(data.get("quality_type", 2))
    count = int(data.get("count", 1))
    interval = float(data.get("interval", 1.0))
    # 参数校验（官方 propCatchGod 配置）
    if quality_type not in (2, 3, 4, 5):
        return JSONResponse({"ok": False, "error": "qualityType 品质仅支持 2~5"}, status_code=400)
    if catch_type not in (1, 3):
        return JSONResponse({"ok": False, "error": "catchType 仅支持 1/3"}, status_code=400)
    if count < 1 or count > 50 or interval < 0.5:
        return JSONResponse({"ok": False, "error": "次数 1~50，间隔至少 0.5 秒"}, status_code=400)
    try:
        r = await api_client.soulcatch_task(account_id, {
            "soul_id": soul_id, "catch_type": catch_type, "quality_type": quality_type,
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
