"""协议编解码层（纯 Python 复刻 sj-source 客户端的线格式）。

线格式总览（全部小端）：
- 外层帧：[uint32 长度(=4+body长度)] + [body]
- body（发送方向，经混淆）：[uint16 协议号(明文)] + [12B check] + [加密的业务数据] + [1B 异或校验和]
- body（接收方向，明文）：[uint16 协议号] + [业务数据]
- 协议号 277 = SPT_SNAPSHOT 聚合包：内含若干子包，需拆开

发送混淆算法（NetGameControl.realSendGameData）：
    key = "shabicaikaigua-tongtongsiquanjia"  (28字节，硬编码)
    check = sn(int32) + time(int32) + key(time - sn*5)(int32)   共12字节
    prev = 1
    对 check 12字节:      enc = (plain - key[i % 28]) ^ prev
    对 body 从第2字节起:  enc = (plain - key[(i + 12 - 2) % 28]) ^ prev
    每字节后 prev = enc；最终异或和 xor ^= 每个 enc 字节；末尾追加 xor(1字节)
"""
from __future__ import annotations

import struct
import time as _time
from typing import Iterable

from ..config import SEND_OBFUSCATE_KEY, ENGINE_HEAD_LENGTH, PACKET_TYPE_LENGTH, SPT_SNAPSHOT

_KEY = SEND_OBFUSCATE_KEY.encode("ascii")
_KEY_LEN = len(_KEY)  # 28


# ---------------------------------------------------------------------------
# 业务包（未混淆的 body）：[uint16 cmd] + payload
# ---------------------------------------------------------------------------
def build_body(cmd: int, payload: bytes = b"") -> bytes:
    """构造未混淆的业务包 body：2字节协议号 + 参数。"""
    return struct.pack("<H", cmd) + payload


# ---------------------------------------------------------------------------
# 发送：把业务 body 混淆成外层帧
# ---------------------------------------------------------------------------
def encode_frame(body: bytes, sn: int, now_ms: int | None = None) -> bytes:
    """把业务 body 混淆并加上外层长度头，返回可直接发送的字节流。

    body 必须以 2 字节协议号开头（由 build_body 构造）。
    sn: 发送序号（1..30000 自增，由 Session 维护）。
    now_ms: 毫秒时间戳，默认取当前时间。
    """
    if len(body) < 2:
        raise ValueError("body 至少包含 2 字节协议号")

    cmd = struct.unpack("<H", body[:2])[0]

    # 12 字节 check：sn + time + (time - sn*5)
    if now_ms is None:
        # 源码用 getTimer()（Flash 启动后的相对毫秒），值较小；这里用单调时钟近似。
        now_ms = int(_time.monotonic() * 1000)
    # AS3 writeInt 为有符号 32 位，做截断保护
    def _i32(v: int) -> int:
        v &= 0xFFFFFFFF
        return v - 0x100000000 if v >= 0x80000000 else v
    check = struct.pack("<iii", _i32(sn), _i32(now_ms), _i32(now_ms - sn * 5))

    out = bytearray()
    out += struct.pack("<H", cmd)          # 协议号明文
    xor = 0
    prev = 1
    # 加密 check 12 字节
    for i in range(len(check)):
        plain = check[i]
        enc = ((plain - _KEY[i % _KEY_LEN]) ^ prev) & 0xFF
        out.append(enc)
        xor ^= enc
        prev = enc
    # 加密 body（跳过前 2 字节协议号）
    for i in range(2, len(body)):
        plain = body[i]
        off = (i + len(check) - 2) % _KEY_LEN
        enc = ((plain - _KEY[off]) ^ prev) & 0xFF
        out.append(enc)
        xor ^= enc
        prev = enc
    out.append(xor & 0xFF)                 # 1 字节异或校验和

    # 外层帧：uint32 长度（含自身 4 字节）
    frame = struct.pack("<I", ENGINE_HEAD_LENGTH + len(out)) + bytes(out)
    return frame


# ---------------------------------------------------------------------------
# 接收：从字节流中拆分出明文业务包 [(cmd, payload), ...]
# ---------------------------------------------------------------------------
def split_packets(stream: bytes | bytearray) -> list[tuple[int, bytes]]:
    """按外层长度头切出所有**完整**包，返回 [(协议号, 明文payload), ...]。

    只消费完整包，残余半包留在原 stream 中等待下次数据续传。
    """
    buf = bytes(stream)
    packets: list[tuple[int, bytes]] = []
    pos = 0
    total = len(buf)

    while total - pos >= ENGINE_HEAD_LENGTH:
        length = struct.unpack_from("<I", buf, pos)[0]
        body_len = length - ENGINE_HEAD_LENGTH
        if body_len < 0 or body_len > 16 * 1024 * 1024:
            break  # 长度异常（防错位/恶意长度）
        if total - pos < ENGINE_HEAD_LENGTH + body_len:
            break  # 半包，等待续传
        pos += ENGINE_HEAD_LENGTH
        body = buf[pos:pos + body_len]
        pos += body_len
        if len(body) < PACKET_TYPE_LENGTH:
            continue
        cmd = struct.unpack_from("<H", body, 0)[0]
        payload = body[PACKET_TYPE_LENGTH:]
        if cmd == SPT_SNAPSHOT:
            packets.extend(_split_snapshot(payload))
        else:
            packets.append((cmd, payload))

    return packets, pos  # pos = 已消费字节数


def consume(stream: bytearray, n: int) -> None:
    """从接收缓冲区移除前 n 个已消费字节（保留剩余半包）。"""
    if n > 0:
        del stream[:n]


def _split_snapshot(payload: bytes) -> list[tuple[int, bytes]]:
    """拆 SPT_SNAPSHOT：[uint16 子包数] + N×([uint16 子长度(含自身2B)] + [uint16 子协议号] + 子数据)。"""
    out: list[tuple[int, bytes]] = []
    pos = 0
    total = len(payload)
    if total < 2:
        return out
    count = struct.unpack_from("<H", payload, pos)[0]
    pos += 2
    for _ in range(count):
        if total - pos < 2:
            break
        sub_len = struct.unpack_from("<H", payload, pos)[0] - 2
        pos += 2
        if sub_len < 0 or total - pos < sub_len:
            break
        sub = payload[pos:pos + sub_len]
        pos += sub_len
        if len(sub) < 2:
            continue
        sub_cmd = struct.unpack_from("<H", sub, 0)[0]
        out.append((sub_cmd, sub[2:]))
    return out


def encode_plain_frame(body: bytes) -> bytes:
    """明文帧（登录服方向）：[uint32 长度(=4+body)] + [body]，不做混淆。"""
    return struct.pack("<I", ENGINE_HEAD_LENGTH + len(body)) + body


def iter_frames(bodies: Iterable[bytes], sn_iter) -> list[bytes]:
    """批量把多个业务 body 编码成帧，sn 由迭代器依次提供。"""
    return [encode_frame(b, next(sn_iter)) for b in bodies]
