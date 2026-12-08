"""Web 路由：账号管理、魂器捕捉、背包、日志、图标缓存。

所有页面服务端渲染（Jinja2），响应式清新风格。
游戏操作走 app.services（纯网络协议），会话在内存中按账号维护。
"""
from __future__ import annotations

import asyncio
import json
import logging
from typing import Any

from fastapi import APIRouter, Request, Form, HTTPException
from fastapi.responses import HTMLResponse, JSONResponse, Response
from fastapi.templating import Jinja2Templates

from .. import config
from ..db import connect_db, fetch_all, fetch_one, execute
from ..services import auth, soulcatch, inventory, icons, servers
from ..protocol.client import GameClient

log = logging.getLogger("sjsj.web")

templates = Jinja2Templates(directory=str(config.BASE_DIR / "app" / "web" / "templates"))

router = APIRouter()

# 运行期会话：account_id -> GameClient
SESSIONS: dict[int, GameClient] = {}
TASKS: dict[str, asyncio.Task] = {}


def _now() -> str:
    from datetime import datetime
    return datetime.now().strftime("%Y-%m-%d %H:%M:%S")


# ===========================================================================
# 页面
# ===========================================================================
@router.get("/", response_class=HTMLResponse)
async def page_home(request: Request):
    accounts = await fetch_all("SELECT * FROM accounts ORDER BY id")
    logs = await fetch_all("SELECT * FROM op_logs ORDER BY id DESC LIMIT 20")
    stats = {
        "accounts": len(accounts),
        "online": sum(1 for a in accounts if a["status"] == "online"),
        "items": (await fetch_one("SELECT COUNT(*) c FROM inventory_items"))["c"],
        "icons": (await fetch_one("SELECT COUNT(*) c FROM icon_cache"))["c"],
    }
    return templates.TemplateResponse(request, "index.html", {
        "accounts": accounts, "logs": logs, "stats": stats,
        "nav": "home", "title": "总览",
    })


@router.get("/accounts", response_class=HTMLResponse)
async def page_accounts(request: Request):
    accounts = await fetch_all(
        "SELECT a.*, (SELECT COUNT(*) FROM inventory_items i WHERE i.account_id=a.id) item_count "
        "FROM accounts a ORDER BY a.id"
    )
    return templates.TemplateResponse(request, "accounts.html", {
        "accounts": accounts, "servers": await servers.game_server_list(),
        "nav": "accounts", "title": "账号管理",
    })


@router.get("/inventory", response_class=HTMLResponse)
async def page_inventory(request: Request, account_id: int | None = None):
    accounts = await fetch_all("SELECT id, username, remark, status FROM accounts ORDER BY id")
    items: list[dict[str, Any]] = []
    if account_id:
        rows = await fetch_all(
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
    accounts = await fetch_all("SELECT * FROM accounts ORDER BY id")
    return templates.TemplateResponse(request, "soulcatch.html", {
        "accounts": accounts, "nav": "soulcatch", "title": "魂器捕捉",
        "soul_options": soulcatch.catch_soul_options(),
    })


@router.get("/logs", response_class=HTMLResponse)
async def page_logs(request: Request, account_id: int | None = None, level: str | None = None):
    clauses, args = [], []
    if account_id:
        clauses.append("account_id=?"); args.append(account_id)
    if level:
        clauses.append("level=?"); args.append(level)
    where = " WHERE " + " AND ".join(clauses) if clauses else ""
    logs = await fetch_all(f"SELECT * FROM op_logs{where} ORDER BY id DESC LIMIT 300", tuple(args))
    return templates.TemplateResponse(request, "logs.html", {
        "logs": logs, "accounts": await fetch_all("SELECT id, username FROM accounts"),
        "nav": "logs", "title": "操作日志",
    })


# ===========================================================================
# 账号 API
# ===========================================================================
@router.post("/api/accounts")
async def api_add_account(
    username: str = Form(...),
    password: str = Form(""),
    remark: str = Form(""),
    server_id: int = Form(1),
):
    rid = await execute(
        """INSERT INTO accounts(username, password, remark, server_id, status)
           VALUES(?,?,?,?,'idle')""",
        (username, password, remark, server_id),
    )
    await auth.add_log(rid, username, "account_add", "success", f"添加账号 {remark or username}")
    return JSONResponse({"ok": True, "id": rid})


@router.post("/api/accounts/{account_id}/update")
async def api_update_account(account_id: int, request: Request):
    data = await request.json()
    allowed = ("username", "password", "remark", "server_id",
               "gameser_token", "player_id", "enabled")
    sets, args = [], []
    for k in allowed:
        if k in data:
            sets.append(f"{k}=?"); args.append(data[k])
    if sets:
        sets.append("updated_at=datetime('now','localtime')")
        args.append(account_id)
        await execute(f"UPDATE accounts SET {','.join(sets)} WHERE id=?", tuple(args))
    await auth.add_log(account_id, None, "account_update", "info", "更新账号信息")
    return JSONResponse({"ok": True})


@router.post("/api/accounts/{account_id}/delete")
async def api_delete_account(account_id: int):
    await execute("DELETE FROM inventory_items WHERE account_id=?", (account_id,))
    await execute("DELETE FROM op_logs WHERE account_id=?", (account_id,))
    await execute("DELETE FROM accounts WHERE id=?", (account_id,))
    await close_session(account_id)
    return JSONResponse({"ok": True})


# ===========================================================================
# 会话 / 登录
# ===========================================================================
async def close_session(account_id: int) -> None:
    c = SESSIONS.pop(account_id, None)
    if c:
        await c.close()


async def get_or_login(account_id: int, allow_rel_login: bool = True,
                       force_new_token: bool = False) -> GameClient | None:
    """取会话；无会话/已断开时自动登录。

    优先复用已缓存 gameserToken；无 token 或 token 失效时用账号密码重新获取。
    force_new_token: token 失效时强制重新走完整链路拿新 token。
    """
    if not force_new_token and account_id in SESSIONS and SESSIONS[account_id].connected:
        return SESSIONS[account_id]
    await close_session(account_id)
    acc = await fetch_one("SELECT * FROM accounts WHERE id=?", (account_id,))
    if not acc:
        return None
    host, port = await servers.game_server(acc["server_id"] or 1)
    username, token = acc["username"], acc["gameser_token"]
    if force_new_token:
        token = None  # 强制重新获取

    # 无缓存 token → 用账号密码自动登录获取
    if not token and allow_rel_login and acc["password"]:
        async with auth.login_lock(account_id):
            fresh = await fetch_one("SELECT gameser_token FROM accounts WHERE id=?", (account_id,))
            if fresh and fresh["gameser_token"]:
                token = fresh["gameser_token"]
            else:
                result = await auth.fetch_token(account_id, username, acc["password"],
                                                acc["server_id"] or 1)
                if not result.get("ok"):
                    return None
                token = result["token"]
        acc = await fetch_one("SELECT * FROM accounts WHERE id=?", (account_id,))
        username = acc["username"]

    if not token:
        return None
    try:
        c = await auth.login_game_server(host, port, username, token)
        await execute(
            "UPDATE accounts SET status='online', last_error=NULL, updated_at=datetime('now','localtime') WHERE id=?",
            (account_id,),
        )
        await auth.add_log(account_id, username, "login", "success", f"已连接游戏服 {host}:{port}")
        SESSIONS[account_id] = c
        return c
    except Exception as e:  # noqa: BLE001
        await execute(
            "UPDATE accounts SET status='error', last_error=?, updated_at=datetime('now','localtime') WHERE id=?",
            (str(e), account_id),
        )
        await auth.add_log(account_id, username, "login", "error", f"游戏服连接失败: {e}")
        # token 可能失效：清掉缓存，允许下次自动重登
        await execute("UPDATE accounts SET gameser_token=NULL WHERE id=?", (account_id,))
        return None


async def get_session_with_retry(account_id: int) -> GameClient | None:
    """优先复用会话；缓存 token 连接失败时自动清 token 并重新获取一次。"""
    c = await get_or_login(account_id)
    if c:
        return c
    acc = await fetch_one("SELECT password FROM accounts WHERE id=?", (account_id,))
    if acc and acc["password"]:
        await auth.add_log(account_id, None, "login", "warn",
                           "会话/token 可能失效，正在自动重新登录")
        return await get_or_login(account_id, force_new_token=True)
    return None


@router.post("/api/accounts/{account_id}/login")
async def api_login(account_id: int, request: Request):
    body: dict = {}
    try:
        body = await request.json()
    except Exception:  # noqa: BLE001
        pass
    captcha = body.get("captcha") if isinstance(body, dict) else None
    acc = await fetch_one("SELECT * FROM accounts WHERE id=?", (account_id,))
    if not acc:
        return JSONResponse({"ok": False, "error": "账号不存在"}, status_code=404)

    # 若有密码且无缓存 token，先走完整链路获取 token（加锁防并发）
    if not acc["gameser_token"] and acc["password"]:
        async with auth.login_lock(account_id):
            fresh = await fetch_one("SELECT gameser_token FROM accounts WHERE id=?", (account_id,))
            if fresh and fresh["gameser_token"]:
                pass  # 另一个并发请求已拿到 token
            else:
                result = await auth.fetch_token(account_id, acc["username"], acc["password"],
                                                acc["server_id"] or 1, captcha)
                if not result.get("ok"):
                    return JSONResponse(result, status_code=400)

    c = await get_session_with_retry(account_id)
    if not c:
        return JSONResponse({"ok": False, "error": "登录失败，请查看操作日志"}, status_code=400)
    return JSONResponse({"ok": True, "status": "online"})


@router.get("/api/accounts/{account_id}/cooldown")
async def api_cooldown(account_id: int):
    left = auth.cooldown_remaining(account_id)
    return JSONResponse({"cooldown": left})


@router.post("/api/accounts/{account_id}/logout")
async def api_logout(account_id: int):
    await close_session(account_id)
    await execute("UPDATE accounts SET status='idle' WHERE id=?", (account_id,))
    return JSONResponse({"ok": True})


# ===========================================================================
# 背包
# ===========================================================================
@router.post("/api/accounts/{account_id}/inventory/refresh")
async def api_inventory_refresh(account_id: int, category: int = Form(1)):
    c = await get_session_with_retry(account_id)
    if not c:
        acc = await fetch_one("SELECT username, password, gameser_token FROM accounts WHERE id=?", (account_id,))
        reason = ("未登录：请先点「登录」完成 4399 登录（账号无密码时需在账号设置里填密码）"
                  if acc and acc["password"] else "未登录：请先在账号设置里填写密码")
        await auth.add_log(account_id, acc["username"] if acc else None,
                           "inventory", "error", reason)
        return JSONResponse({"ok": False, "error": reason}, status_code=400)
    try:
        acc = await fetch_one("SELECT username FROM accounts WHERE id=?", (account_id,))
        items = await inventory.refresh_inventory(c, account_id, acc["username"], category)
        return JSONResponse({"ok": True, "count": len(items)})
    except Exception as e:  # noqa: BLE001
        await auth.add_log(account_id, None, "inventory", "error", f"{type(e).__name__}: {e}")
        return JSONResponse({"ok": False, "error": f"{type(e).__name__}: {e}"}, status_code=500)


# ===========================================================================
# 魂器捕捉
# ===========================================================================
@router.post("/api/accounts/{account_id}/soulcatch")
async def api_soulcatch(account_id: int, request: Request):
    data = await request.json()
    soul_id = int(data.get("soul_id", 0))
    catch_type = int(data.get("catch_type", 3))
    quality_type = int(data.get("quality_type", 0))
    count = min(int(data.get("count", 1)), 50)
    interval = float(data.get("interval", 1.0))
    # 参数校验（对照官方 propCatchGod 配置与 GodCatchPanel/GodItem 源码）
    valid_souls = {s["soul_id"]: s for s in soulcatch.catch_souls()}
    if soul_id not in valid_souls:
        return JSONResponse({"ok": False, "error": f"soulId {soul_id} 不在可捕捉武魂表（官方 propCatchGod 配置）"}, status_code=400)
    if quality_type not in (2, 3, 4, 5):
        return JSONResponse({"ok": False, "error": "qualityType 品质仅支持 2~5（品质 1 无产出）"}, status_code=400)
    if catch_type not in (1, 3):
        return JSONResponse({"ok": False, "error": "catchType 仅支持 1（普通捕捉）/ 3（进入地图捕捉）"}, status_code=400)
    if count < 1 or interval < 0.5:
        return JSONResponse({"ok": False, "error": "次数至少 1 次，间隔至少 0.5 秒"}, status_code=400)
    c = await get_session_with_retry(account_id)
    if not c:
        return JSONResponse({"ok": False, "error": "未连接（请先登录账号）"}, status_code=400)
    acc = await fetch_one("SELECT username FROM accounts WHERE id=?", (account_id,))
    task_key = f"catch:{account_id}"
    if task_key in TASKS and not TASKS[task_key].done():
        return JSONResponse({"ok": False, "error": "该账号已有捕捉任务运行中"}, status_code=409)

    async def run():
        try:
            results = await soulcatch.catch_loop(c, account_id, acc["username"],
                                                 soul_id, catch_type, quality_type, count, interval)
            ok = sum(1 for r in results if r.ok)
            await auth.add_log(account_id, acc["username"], "soulcatch_task", "success",
                               f"完成 {len(results)} 次，成功 {ok} 次")
        except Exception as e:  # noqa: BLE001
            await auth.add_log(account_id, acc["username"], "soulcatch_task", "error", str(e))

    TASKS[task_key] = asyncio.create_task(run())
    return JSONResponse({"ok": True, "message": "捕捉任务已启动"})


@router.get("/api/tasks")
async def api_tasks():
    return JSONResponse({k: "running" if not t.done() else "done" for k, t in TASKS.items()})


# ===========================================================================
# 图标缓存
# ===========================================================================
@router.get("/api/icons/{res_id}")
async def api_icon(res_id: int, refresh: int = 0):
    rec = await icons.get_icon(res_id, fetch=not refresh)
    return JSONResponse(rec)


@router.get("/icon-file/{res_id}")
async def icon_file(res_id: int):
    p = config.ICON_CACHE_DIR / f"icon_{res_id}.bin"
    if not p.exists():
        rec = await icons.get_icon(res_id)
        p = config.ICON_CACHE_DIR / Path(rec["file_path"]).name
    if not p.exists():
        raise HTTPException(404, "图标不存在")
    return Response(p.read_bytes(), media_type="image/png" if rec_ok(res_id) else "image/svg+xml")


def rec_ok(res_id: int) -> bool:
    # 简单判断：以文件头 PNG 签名区分（占位是 SVG 文本）
    p = config.ICON_CACHE_DIR / f"icon_{res_id}.bin"
    return p.exists() and p.read_bytes()[:4] == b"\x89PNG"
