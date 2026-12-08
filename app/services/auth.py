"""登录握手服务：完整链路 ptlogin → check URL → 登录服(gameserToken) → 游戏服。

流程：
  1. ptlogin(账号/密码) → cookies
  2. check URL + cookies → game.html 参数 (uid/username/time/fcm/show/sig/url)
  3. TCP 连登录服 → 发 2313（平台分支，透传 sig）→ 收 gameserToken
  4. TCP 连游戏服 → 发 523(userName+gameserToken) → joinGame 266

gameserToken 缓存到 accounts.gameser_token，连接断开后可复用；
若 token 失效则重新走完整链路拿新 token（见 web/routes.get_or_login）。
"""
from __future__ import annotations

import asyncio
import logging
import struct

from .. import config
from ..protocol.client import GameClient
from ..protocol import commands
from ..db import connect_db, execute
from . import ptlogin, servers

log = logging.getLogger("sjsj.auth")


async def add_log(account_id: int | None, username: str | None,
                  action: str, level: str, detail: str) -> None:
    await execute(
        "INSERT INTO op_logs(account_id, username, action, level, detail) VALUES(?,?,?,?,?)",
        (account_id, username, action, level, detail),
    )


def _parse_gameser_token(payload: bytes) -> str | None:
    """登录服回包里读 gameserToken。

    NetLoginCallback.receiveGameSerKey: ServerList.gameserToken = readUTF()（UTF = uint16长度+字节）。
    回包前面可能有若干字段，尝试多种偏移。
    """
    if len(payload) < 2:
        return None
    # 尝试从每个可能的 uint16 长度位置解析出合法 UTF 字符串
    for pos in range(0, min(len(payload) - 2, 16)):
        n = struct.unpack_from("<H", payload, pos)[0]
        if 0 < n <= len(payload) - pos - 2:
            try:
                s = payload[pos + 2:pos + 2 + n].decode("utf-8")
                # token 通常是可打印串；放宽到任意非控制字符
                if s and all(ord(c) >= 32 for c in s):
                    return s
            except UnicodeDecodeError:
                continue
    return None


# 验证码待处理会话：account_id -> {cookies, captchaId}
_PENDING_CAPTCHA: dict[int, dict] = {}

# 登录互斥锁：防止多点/并发导致多个登录连接互相干扰并触发风控
_LOGIN_LOCKS: dict[int, asyncio.Lock] = {}


def login_lock(account_id: int) -> asyncio.Lock:
    return _LOGIN_LOCKS.setdefault(account_id, asyncio.Lock())


# 登录失败冷却：account_id -> (失败时间戳, 冷却秒数, 原因)
_LOGIN_COOLDOWN: dict[int, tuple[float, int, str]] = {}
RISK_COOLDOWN_SEC = 30 * 60      # 风控后建议 30 分钟
NORMAL_COOLDOWN_SEC = 60         # 普通失败 1 分钟


def cooldown_remaining(account_id: int) -> int:
    """返回剩余冷却秒数（0 表示可登录）。"""
    rec = _LOGIN_COOLDOWN.get(account_id)
    if not rec:
        return 0
    ts, secs, _ = rec
    left = int(secs - (__import__("time").time() - ts))
    return left if left > 0 else 0


def set_cooldown(account_id: int, reason: str, risk: bool = False) -> None:
    secs = RISK_COOLDOWN_SEC if risk else NORMAL_COOLDOWN_SEC
    _LOGIN_COOLDOWN[account_id] = (__import__("time").time(), secs, reason)


def clear_cooldown(account_id: int) -> None:
    _LOGIN_COOLDOWN.pop(account_id, None)


async def fetch_token(account_id: int, username: str, password: str,
                      server_id: int, captcha: dict | None = None) -> dict:
    """完整登录拿 gameserToken，缓存入库。返回结果 dict。"""
    # 冷却检查（防频繁登录触发/加重风控）
    left = cooldown_remaining(account_id)
    if left > 0:
        return {"ok": False, "cooldown": left,
                "error": f"登录冷却中，请 {left // 60} 分 {left % 60} 秒后重试"}

    # 1. ptlogin（验证码重试时复用原会话 cookie）
    session_cookies = None
    if captcha:
        pending = _PENDING_CAPTCHA.get(account_id)
        if pending:
            session_cookies = pending.get("cookies")
    r = await ptlogin.invoke_ptlogin(username, password, captcha, session_cookies)
    if r.get("needCaptcha"):
        _PENDING_CAPTCHA[account_id] = {
            "cookies": r.get("cookies", {}),
            "captchaId": r.get("captchaId"),
        }
    if not r.get("ok"):
        err = str(r.get("error") or "")
        risk = ("频繁" in err) or ("限制" in err) or ("验证码" in err)
        set_cooldown(account_id, err, risk=risk)
        await add_log(account_id, username, "login", "error",
                      f"ptlogin 失败: {err}" + ("（已设置冷却，避免加重风控）" if risk else ""))
        r["cooldown"] = cooldown_remaining(account_id)
        return r
    cookies = r["cookies"]

    # 2. check URL → 游戏参数
    try:
        params = await ptlogin.fetch_game_params(cookies)
    except Exception as e:  # noqa: BLE001
        set_cooldown(account_id, str(e))
        await add_log(account_id, username, "login", "error", f"check URL 失败: {e}")
        return {"ok": False, "cooldown": cooldown_remaining(account_id),
                "error": f"获取游戏参数失败: {e}"}

    uid = int(params.get("uid") or 0)
    sig = params.get("sig") or ""
    game_username = params.get("username") or username
    # 源码: int(PlatformAuthData.time / 1000)，time 是毫秒 → 必须转成秒
    time_sec = int(float(params["time"]) / 1000) if params.get("time") else int(__import__("time").time())
    fcm = int(params.get("fcm") or 0)
    show = int(params.get("show") or 0)
    time_str = params.get("time") or str(int(__import__("time").time()))
    url = params.get("url") or ""  # 完整查询串（window.location.search.substring(1)）

    if not sig:
        set_cooldown(account_id, "缺少 sig", risk=True)
        await add_log(account_id, username, "login", "error",
                      "游戏参数缺少 sig（可能触发 4399 风控或会话失效）")
        return {"ok": False, "cooldown": cooldown_remaining(account_id),
                "error": "登录态异常：4399 未返回有效签名，请稍后重试或检查账号"}

    # 3. 连登录服，发 2313，收 gameserToken
    lhost, lport = await servers.login_server()
    lclient = GameClient(lhost, lport, obfuscate=False)
    try:
        await lclient.connect()
        body = commands.logon_login_verify_platform(
            time_sec, uid, game_username, sig, fcm, show, time_str, url)
        await lclient.send(body)
        # 等服务器列表回包（541），从中解析真实服务器/线路，发 521 选服 → 回 522 token
        await _wait_server_list(lclient, timeout=8.0)
        srv_list = parse_server_list(lclient.last_packets.get(541, b""))
        game_ip, game_port = await servers.game_server(server_id)
        line_id = 0
        if srv_list:
            # 优先匹配目标服主机名，否则取第一个服的第一条线路
            host_short = game_ip.split(".")[0]
            match = next((k for k in srv_list if k.split(".")[0] == host_short), None)
            if match:
                game_ip = match
                line_id, game_port = srv_list[match][0]
            else:
                first = next(iter(srv_list.values()))
                line_id, game_port = first[0]
        log.debug("选服 %s:%s lineId=%s（服务器列表 %d 组）", game_ip, game_port, line_id, len(srv_list))
        await lclient.send(commands.logon_select_server(game_ip, game_port, line_id))
        token = await _wait_token(lclient, timeout=8.0)
        if not token:
            # 诊断：记录 521 之后收到的所有协议号，便于定位 gameserToken 回包
            got = sorted(lclient.last_packets.keys())
            set_cooldown(account_id, "登录服未下发 token", risk=False)
            await add_log(account_id, username, "login", "error",
                          f"选服 {game_ip}:{game_port} line={line_id} 后未拿到 token；"
                          f"登录服回包协议号={got}；"
                          f"调试: uid={uid} sig_len={len(sig)} "
                          f"2313包长={len(body)} 541原始长={len(lclient.last_packets.get(541,b''))} "
                          f"服务器列表组数={len(srv_list)} 连接={lclient.connected}")
    except Exception as e:  # noqa: BLE001
        await add_log(account_id, username, "login", "error", f"登录服握手失败: {e}")
        return {"ok": False, "error": f"登录服握手失败: {e}"}
    finally:
        await lclient.close()

    if not token:
        left = cooldown_remaining(account_id)
        await add_log(account_id, username, "login", "error", "登录服未下发 gameserToken")
        return {"ok": False, "cooldown": left,
                "error": "登录服未下发 gameserToken（可能触发风控/需真机校准 522 回包）"}

    # 4. token 入库
    db = await connect_db()
    try:
        await db.execute(
            """UPDATE accounts SET gameser_token=?, player_id=CASE WHEN ? > 0 THEN ? ELSE player_id END,
               updated_at=datetime('now','localtime') WHERE id=?""",
            (token, uid, uid, account_id),
        )
        await db.commit()
    finally:
        await db.close()
    clear_cooldown(account_id)
    await add_log(account_id, username, "login", "success", f"已获取 gameserToken（uid={uid}）")
    return {"ok": True, "token": token, "uid": uid}


async def _wait_server_list(client: GameClient, timeout: float) -> bool:
    """等登录服下发**541 服务器列表**。

    注意：520(验证完成) 会先于 541 到达，不能用它作为完成信号，
    否则解析 541 时数据还没到，选服会退化成 line=0 导致失败。
    """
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
    """解析 541 下发的服务器列表：{主机名: [(lineId, port), ...]}。

    结构：若干段，每段 = [uint16 UTF长度][主机名][int32 线路数]
          + 线路数 × [int32 lineId][int32 port]，中间夹填充字节。
    """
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
    """等待登录服下发 gameserToken（协议 522 receiveGameSerKey）。

    先查已缓存回包防竞态；再注册监听（含多个候选协议号）。
    """
    # 先查缓存（回包可能早于监听注册到达）
    if 522 in client.last_packets:
        tok = _parse_gameser_token(client.last_packets[522])
        if tok:
            return tok

    fut: asyncio.Future[str | None] = asyncio.get_event_loop().create_future()

    def handler(cmd: int, payload: bytes) -> None:
        if fut.done():
            return
        tok = _parse_gameser_token(payload)
        if tok:
            fut.set_result(tok)

    # 522 = receiveGameSerKey（源码实证）；其余为候选兜底
    for cmd in (522, 292, 294, 303, 512, 513, 514, 517, 520, 525, 530, 531, 534, 541, 542):
        client.on(cmd, handler)
    try:
        return await asyncio.wait_for(fut, timeout)
    except asyncio.TimeoutError:
        # 超时再查一次缓存
        if 522 in client.last_packets:
            return _parse_gameser_token(client.last_packets[522])
        return None


async def login_game_server(host: str, port: int, username: str,
                            token: str) -> GameClient:
    """用 gameserToken 连接游戏服 + joinGame。

    注意：失效/已被使用的 token 不会让 523 报错，而是服务器随后异步关闭连接
    （recv 循环收到 EOF、零收包）。若不在此校验，调用方会拿到一个"看似连接成功、
    实则已死"的 client，导致后续 wait_for 超时。故 join 后短暂等待，确认连接
    仍存活且收到初始包；被拒则抛错，触发上层清 token + 重新获取。
    """
    client = GameClient(host, port)
    await client.connect()
    await client.send(commands.logon_login_game(username, token))
    await client.send(commands.logon_join_game())
    # 校验连接被接受：join 后等初始同步包下发，且连接未被判关闭
    for _ in range(10):                      # 最多 ~1.5s
        await asyncio.sleep(0.15)
        if not client.connected:
            break
        # 512(连接确认)/833 等初始包到达即认为登录被接受
        if 512 in client.last_packets or 833 in client.last_packets:
            break
    if not client.connected or not client.last_packets:
        await client.close()
        raise ConnectionError(
            f"游戏服拒绝会话（token 可能已失效）{host}:{port} 已收包={sorted(client.last_packets.keys())}")
    # join 后服务器会主动推送 1068（全量物品快照），等它缓存进 last_packets，
    # 供背包刷新直接使用（避免会话中途发 1067 因顶号/竞争被 reset 后无数据可用）
    for _ in range(16):                       # 最多 ~2.4s
        if not client.connected or 1068 in client.last_packets:
            break
        await asyncio.sleep(0.15)
    log.info("游戏服已登录 %s:%s user=%s 1068快照=%s", host, port, username,
             1068 in client.last_packets)
    return client
