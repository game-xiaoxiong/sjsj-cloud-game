"""执行者侧登录服务（无 DB 版）：ptlogin → 登录服 token → 游戏服会话。

与原 app/services/auth.py 的差异：
- 不写数据库：执行过程日志收集到 TaskLogger，随任务结果回传总控落库
- token 不入库：会话与 token 由 executor 内存管理，总控仅存账号凭据
"""
from __future__ import annotations

import asyncio
import logging
import struct
import time

from .. import config  # noqa: F401
from ..protocol.client import GameClient
from ..protocol import commands
from . import ptlogin, servers

log = logging.getLogger("sjsj.worker.auth")


class TaskLogger:
    """任务执行过程日志收集器（回传总控 → op_logs）。"""

    def __init__(self, account_id: int, username: str):
        self.account_id = account_id
        self.username = username
        self.logs: list[dict] = []

    def log(self, action: str, level: str, detail: str) -> None:
        self.logs.append({"action": action, "level": level, "detail": detail})

    def as_list(self) -> list[dict]:
        return self.logs


def _parse_gameser_token(payload: bytes) -> str | None:
    """登录服回包里读 gameserToken（522 receiveGameSerKey: readUTF）。"""
    if len(payload) < 2:
        return None
    for pos in range(0, min(len(payload) - 2, 16)):
        n = struct.unpack_from("<H", payload, pos)[0]
        if 0 < n <= len(payload) - pos - 2:
            try:
                s = payload[pos + 2:pos + 2 + n].decode("utf-8")
                if s and all(ord(c) >= 32 for c in s):
                    return s
            except UnicodeDecodeError:
                continue
    return None


# 验证码待处理会话：account_id -> {cookies, captchaId}
_PENDING_CAPTCHA: dict[int, dict] = {}
_LOGIN_LOCKS: dict[int, asyncio.Lock] = {}

# 登录失败冷却（进程内存）：account_id -> (失败时间戳, 冷却秒数, 原因)
_LOGIN_COOLDOWN: dict[int, tuple[float, int, str]] = {}
RISK_COOLDOWN_SEC = 30 * 60
NORMAL_COOLDOWN_SEC = 60


def login_lock(account_id: int) -> asyncio.Lock:
    return _LOGIN_LOCKS.setdefault(account_id, asyncio.Lock())


def cooldown_remaining(account_id: int) -> int:
    rec = _LOGIN_COOLDOWN.get(account_id)
    if not rec:
        return 0
    ts, secs, _ = rec
    left = int(secs - (time.time() - ts))
    return left if left > 0 else 0


def set_cooldown(account_id: int, reason: str, risk: bool = False) -> None:
    secs = RISK_COOLDOWN_SEC if risk else NORMAL_COOLDOWN_SEC
    _LOGIN_COOLDOWN[account_id] = (time.time(), secs, reason)


def clear_cooldown(account_id: int) -> None:
    _LOGIN_COOLDOWN.pop(account_id, None)


async def fetch_token(account_id: int, username: str, password: str,
                     server_id: int, logger: TaskLogger,
                     captcha: dict | None = None) -> dict:
    """完整登录链路拿 gameserToken（结果含 ok/token/uid/cooldown）。"""
    left = cooldown_remaining(account_id)
    if left > 0:
        return {"ok": False, "cooldown": left,
                "error": f"登录冷却中，请 {left // 60} 分 {left % 60} 秒后重试"}

    # 1. ptlogin
    session_cookies = None
    if captcha:
        pending = _PENDING_CAPTCHA.get(account_id)
        if pending:
            session_cookies = pending.get("cookies")
    r = await ptlogin.invoke_ptlogin(username, password, captcha, session_cookies)
    if r.get("needCaptcha"):
        _PENDING_CAPTCHA[account_id] = {"cookies": r.get("cookies", {}),
                                        "captchaId": r.get("captchaId")}
    if not r.get("ok"):
        err = str(r.get("error") or "")
        risk = ("频繁" in err) or ("限制" in err) or ("验证码" in err)
        set_cooldown(account_id, err, risk=risk)
        logger.log("login", "error", f"ptlogin 失败: {err}" + ("（已设冷却防加重风控）" if risk else ""))
        r["cooldown"] = cooldown_remaining(account_id)
        return r
    cookies = r["cookies"]

    # 2. check URL → 游戏参数
    try:
        params = await ptlogin.fetch_game_params(cookies)
    except Exception as e:  # noqa: BLE001
        set_cooldown(account_id, str(e))
        logger.log("login", "error", f"check URL 失败: {e}")
        return {"ok": False, "cooldown": cooldown_remaining(account_id),
                "error": f"获取游戏参数失败: {e}"}

    uid = int(params.get("uid") or 0)
    sig = params.get("sig") or ""
    game_username = params.get("username") or username
    time_sec = int(float(params["time"]) / 1000) if params.get("time") else int(time.time())
    fcm = int(params.get("fcm") or 0)
    show = int(params.get("show") or 0)
    time_str = params.get("time") or str(int(time.time()))
    url = params.get("url") or ""

    if not sig:
        set_cooldown(account_id, "缺少 sig", risk=True)
        logger.log("login", "error", "游戏参数缺少 sig（可能触发 4399 风控或会话失效）")
        return {"ok": False, "cooldown": cooldown_remaining(account_id),
                "error": "登录态异常：4399 未返回有效签名，请稍后重试"}

    # 3. 登录服 2313 → 541 → 521 → 522 token
    lhost, lport = await servers.login_server()
    lclient = GameClient(lhost, lport, obfuscate=False)
    token = None
    try:
        await lclient.connect()
        body = commands.logon_login_verify_platform(
            time_sec, uid, game_username, sig, fcm, show, time_str, url)
        await lclient.send(body)
        await _wait_server_list(lclient, timeout=8.0)
        srv_list = parse_server_list(lclient.last_packets.get(541, b""))
        game_ip, game_port = await servers.game_server(server_id)
        line_id = 0
        if srv_list:
            host_short = game_ip.split(".")[0]
            match = next((k for k in srv_list if k.split(".")[0] == host_short), None)
            if match:
                game_ip = match
                line_id, game_port = srv_list[match][0]
            else:
                first = next(iter(srv_list.values()))
                line_id, game_port = first[0]
        await lclient.send(commands.logon_select_server(game_ip, game_port, line_id))
        token = await _wait_token(lclient, timeout=8.0)
        if not token:
            got = sorted(lclient.last_packets.keys())
            set_cooldown(account_id, "登录服未下发 token")
            logger.log("login", "error",
                       f"选服 {game_ip}:{game_port} line={line_id} 后未拿到 token；"
                       f"登录服回包协议号={got}")
    except Exception as e:  # noqa: BLE001
        logger.log("login", "error", f"登录服握手失败: {e}")
        return {"ok": False, "error": f"登录服握手失败: {e}"}
    finally:
        await lclient.close()

    if not token:
        return {"ok": False, "cooldown": cooldown_remaining(account_id),
                "error": "登录服未下发 gameserToken（可能触发风控）"}

    clear_cooldown(account_id)
    logger.log("login", "success", f"已获取 gameserToken（uid={uid}）")
    return {"ok": True, "token": token, "uid": uid}


async def _wait_server_list(client: GameClient, timeout: float) -> bool:
    """等 541 服务器列表（520 会先到，不能作为完成信号）。"""
    if 541 in client.last_packets:
        return True
    fut: asyncio.Future[bool] = asyncio.get_event_loop().create_future()

    def handler(cmd: int, _payload: bytes) -> None:
        if cmd == 541 and not fut.done():
            fut.set_result(True)

    client.on(541, handler)
    try:
        return await asyncio.wait_for(fut, timeout)
    except asyncio.TimeoutError:
        return False


def parse_server_list(payload: bytes) -> dict[str, list[tuple[int, int]]]:
    """解析 541 服务器列表：{主机名: [(lineId, port), ...]}。"""
    result: dict[str, list[tuple[int, int]]] = {}
    pos = 0
    total = len(payload)
    while pos + 2 <= total:
        n = struct.unpack_from("<H", payload, pos)[0]
        if n == 0 or n > 100 or pos + 2 + n > total:
            pos += 1
            continue
        try:
            name = payload[pos + 2:pos + 2 + n].decode("ascii")
        except UnicodeDecodeError:
            pos += 1
            continue
        if not name.startswith("sj-gs"):
            pos += 1
            continue
        pos += 2 + n
        if pos + 4 > total:
            break
        count = struct.unpack_from("<i", payload, pos)[0]
        pos += 4
        lines: list[tuple[int, int]] = []
        for _ in range(count):
            if pos + 8 > total:
                break
            line_id, port = struct.unpack_from("<ii", payload, pos)
            pos += 8
            if 1000 < port < 65536:
                lines.append((line_id, port))
        if lines:
            result[name] = lines
    return result


async def _wait_token(client: GameClient, timeout: float) -> str | None:
    """等待 522 gameserToken。"""
    if 522 in client.last_packets:
        tok = _parse_gameser_token(client.last_packets[522])
        if tok:
            return tok
    fut: asyncio.Future[str | None] = asyncio.get_event_loop().create_future()

    def handler(_cmd: int, payload: bytes) -> None:
        if fut.done():
            return
        tok = _parse_gameser_token(payload)
        if tok:
            fut.set_result(tok)

    for cmd in (522, 292, 294, 303, 512, 513, 514, 517, 520, 525, 530, 531, 534, 541, 542):
        client.on(cmd, handler)
    try:
        return await asyncio.wait_for(fut, timeout)
    except asyncio.TimeoutError:
        if 522 in client.last_packets:
            return _parse_gameser_token(client.last_packets[522])
        return None


async def login_game_server(host: str, port: int, username: str,
                            token: str) -> GameClient:
    """用 gameserToken 连接游戏服 + joinGame（含会话接受校验与 1068 快照等待）。"""
    client = GameClient(host, port)
    await client.connect()
    await client.send(commands.logon_login_game(username, token))
    await client.send(commands.logon_join_game())
    for _ in range(10):
        await asyncio.sleep(0.15)
        if not client.connected:
            break
        if 512 in client.last_packets or 833 in client.last_packets:
            break
    if not client.connected or not client.last_packets:
        await client.close()
        raise ConnectionError(
            f"游戏服拒绝会话（token 可能已失效）{host}:{port} 已收包={sorted(client.last_packets.keys())}")
    for _ in range(16):
        if not client.connected or 1068 in client.last_packets:
            break
        await asyncio.sleep(0.15)
    log.info("游戏服已登录 %s:%s user=%s 1068快照=%s", host, port, username,
             1068 in client.last_packets)
    return client
