"""异步 TCP 游戏客户端：连接、心跳、收发、回包监听。

一个 GameClient 对应一个账号的一条到游戏服的 TCP 长连接。
收包通过 listener 回调分发（按协议号），供 soulcatch/inventory 等模块订阅。
"""
from __future__ import annotations

import asyncio
import logging
import time
from typing import Awaitable, Callable

from .. import config
from . import codec, commands

log = logging.getLogger("sjsj.client")

Listener = Callable[[int, bytes], Awaitable[None] | None]


class GameClient:
    """到单个游戏服的异步 TCP 客户端。"""

    def __init__(self, host: str, port: int, obfuscate: bool = True):
        self.host = host
        self.port = port
        # 游戏服发包需混淆(NetGameControl.realSendGameData)；登录服不混淆(NetLoginControl.sendLoginData)
        self.obfuscate = obfuscate
        self._reader: asyncio.StreamReader | None = None
        self._writer: asyncio.StreamWriter | None = None
        self._sn = 0                      # 发送序号 1..30000
        self._listeners: dict[int, list[Listener]] = {}
        self._recv_task: asyncio.Task | None = None
        self._heartbeat_task: asyncio.Task | None = None
        self._connected = False
        self._connect_monotonic = 0.0
        self._rx_buffer = bytearray()
        self.last_packets: dict[int, bytes] = {}   # 每个协议号最近一次回包（防监听竞态）

    # -- 连接管理 ----------------------------------------------------------
    @property
    def connected(self) -> bool:
        return self._connected

    async def connect(self) -> None:
        self._reader, self._writer = await asyncio.open_connection(self.host, self.port)
        self._connected = True
        self._rx_buffer.clear()
        import time as _time
        self._connect_monotonic = _time.monotonic()
        self._recv_task = asyncio.create_task(self._recv_loop())
        self._heartbeat_task = asyncio.create_task(self._heartbeat_loop())
        log.info("已连接游戏服 %s:%s", self.host, self.port)

    async def close(self) -> None:
        self._connected = False
        for task in (self._recv_task, self._heartbeat_task):
            if task:
                task.cancel()
        if self._writer:
            try:
                self._writer.close()
                await self._writer.wait_closed()
            except Exception:
                pass
        self._reader = self._writer = None
        log.info("连接关闭 %s:%s", self.host, self.port)

    # -- 发送序号 ----------------------------------------------------------
    def _next_sn(self) -> int:
        self._sn += 1
        if self._sn > 30000:
            self._sn = 1
        return self._sn

    # -- 发送 --------------------------------------------------------------
    async def send(self, body: bytes) -> None:
        """发送一个业务 body（游戏服自动混淆；登录服明文 + 长度头）。"""
        if not self._writer:
            raise ConnectionError("未连接")
        if self.obfuscate:
            frame = codec.encode_frame(body, self._next_sn())
        else:
            # 登录服：NetLoginControl.sendLoginData → encryptFunction(空) → FlSocket.sendData(长度头)
            frame = codec.encode_plain_frame(body)
        self._writer.write(frame)
        await self._writer.drain()

    # -- 收包监听 ----------------------------------------------------------
    def on(self, cmd: int, fn: Listener) -> None:
        """注册协议号处理器。多个处理器按注册顺序依次调用。"""
        self._listeners.setdefault(cmd, []).append(fn)

    async def wait_for(self, cmd: int, timeout: float = 5.0) -> bytes:
        """等待某个协议号的下一个回包，返回 payload（一次性）。"""
        fut: asyncio.Future[bytes] = asyncio.get_event_loop().create_future()

        def _handler(_cmd: int, payload: bytes) -> None:
            if not fut.done():
                fut.set_result(payload)

        self.on(cmd, _handler)
        try:
            return await asyncio.wait_for(fut, timeout)
        finally:
            # 移除一次性处理器
            if cmd in self._listeners and _handler in self._listeners[cmd]:
                self._listeners[cmd].remove(_handler)

    # -- 后台任务 ----------------------------------------------------------
    async def _recv_loop(self) -> None:
        assert self._reader is not None
        try:
            while self._connected:
                chunk = await self._reader.read(65536)
                if not chunk:
                    log.warning("服务器关闭连接 %s:%s（已收包=%s）",
                                self.host, self.port, sorted(self.last_packets.keys()))
                    self._connected = False
                    break
                self._rx_buffer.extend(chunk)
                packets, consumed = codec.split_packets(self._rx_buffer)
                codec.consume(self._rx_buffer, consumed)  # 保留残余半包，等待续传
                for cmd, payload in packets:
                    await self._dispatch(cmd, payload)
        except asyncio.CancelledError:
            pass
        except Exception as e:  # noqa: BLE001
            log.exception("收包循环异常: %s", e)
            self._connected = False

    async def _dispatch(self, cmd: int, payload: bytes) -> None:
        self.last_packets[cmd] = payload  # 先缓存，再分发（避免注册晚于回包导致丢失）
        handlers = self._listeners.get(cmd)
        if not handlers:
            log.debug("未处理协议号 %d (%d字节)", cmd, len(payload))
            return
        for fn in list(handlers):
            try:
                result = fn(cmd, payload)
                if asyncio.iscoroutine(result):
                    await result
            except Exception:  # noqa: BLE001
                log.exception("协议 %d 处理器异常", cmd)

    async def _heartbeat_loop(self) -> None:
        """保活长连接：立即发 pingTime(36878)，之后每 15s 发 pingTime + pingStep(36874,4参)。

        对照 NetGameControl.addTimerPing/pingTime/pingStep。此前误发空 36874，
        导致服务器校验失败、连接约 30s 后被关闭（背包会话复用即失败）。
        """
        import time as _time
        start = self._connect_monotonic
        server_arrive = start
        ping_cnt = 0
        try:
            if self._connected:
                await self.send(commands.ping_time())
            while self._connected:
                await asyncio.sleep(15)
                if not self._connected:
                    break
                now = _time.monotonic()
                start_ping_time = int((now - start) * 1000)
                arrive_delta = int((now - server_arrive) * 1000)
                await self.send(commands.ping_time())                       # 36878
                await self.send(commands.ping_step(                         # 36874
                    start_ping_time, arrive_delta, ping_cnt,
                    int(_time.time() * 1000)))
                ping_cnt += 1
        except asyncio.CancelledError:
            pass
        except Exception:  # noqa: BLE001
            log.exception("心跳异常")
