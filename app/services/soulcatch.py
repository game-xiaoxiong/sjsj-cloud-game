"""魂器捕捉服务（godcatch，协议 1128/1130/1132/1134）。

流程：
  1. 发 1128 拉取器灵数据 → 收 1129（灵力 power、各 soulId 已捕器灵存量）
  2. 发 1130 requestEnterCatch(soulId, catchType) → 收 1131（result==0 进入成功）
  3. 循环发 1132 requestCatchGod(qualityType) → 收 1133（result==0 捕到，附 spirit_pri）
  4. 灵力不足可发 1134 购买 → 收 1135

回包 result 码（GodCatchCallback）：
  1131 ENTER: 0成功/1武魂没开天命神器/2灵力不足/3没捕获配置/4银两不足
  1133 CATCH: 0成功/1时间到/2捕捉太快/3没有该品质器灵/4该品质达上限
"""
from __future__ import annotations

import asyncio
import logging
import struct
from dataclasses import dataclass, field

from ..protocol.client import GameClient
from ..protocol import commands
from .auth import add_log

log = logging.getLogger("sjsj.soulcatch")

ENTER_RET = 1131
CATCH_RET = 1133
DATA_RET = 1129
BUY_POWER_RET = 1135

# ---------------------------------------------------------------------------
# 可捕捉武魂表：来自官方 cfg.data propCatchGod_object（21 个），见 data/catch_souls.json。
# 协议 1130 的 soulId 必须取自此表；qualityType 实际枚举 2~5
# （totalMax="0,20,12,6,2" 为品质 1..5 的捕获上限，品质 1 上限为 0）。
# ---------------------------------------------------------------------------
from json import load as _json_load  # noqa: E402
from pathlib import Path as _Path  # noqa: E402

_CATCH_SOULS: list[dict] | None = None


def catch_souls() -> list[dict]:
    """官方可捕捉武魂配置 [{soul_id,name,scene,total_max,out_of_print...}]。"""
    global _CATCH_SOULS
    if _CATCH_SOULS is None:
        f = _Path(__file__).resolve().parent.parent.parent / "data" / "catch_souls.json"
        try:
            _CATCH_SOULS = _json_load(open(f, encoding="utf-8"))
        except Exception:  # noqa: BLE001
            log.exception("加载可捕捉武魂表失败")
            _CATCH_SOULS = []
    return _CATCH_SOULS


def catch_soul_options() -> list[dict]:
    """下拉选项：[{value, label}]（绝版武魂加标记）。"""
    out = []
    for s in catch_souls():
        oop = "（已绝版）" if s.get("out_of_print") else ""
        out.append({"value": s["soul_id"],
                    "label": f"{s['soul_id']} - {s['name']} [{s.get('scene','')}]{oop}"})
    return out


@dataclass
class CatchResult:
    ok: bool
    code: int
    message: str
    spirit_pri: int | None = None


@dataclass
class GodData:
    power: int = 0
    power_time: int = 0
    souls: dict[int, list[tuple[int, int]]] = field(default_factory=dict)  # soulId -> [(品质,数量)]


def _parse_enter_result(payload: bytes) -> tuple[int, int]:
    """1131 回包：result(uint)。

    result==0 时续读：soulId(uint), catchType(uint), totalMax[1..4](4×uint)
    —— 品质 1..5 的捕获上限（与配置表 TotalMax="0,20,12,6,2" 对应，索引 1..4）。
    """
    if len(payload) < 4:
        return -1, 0
    result = struct.unpack_from("<I", payload, 0)[0]
    if result == 0 and len(payload) >= 28:
        soul_id, catch_type = struct.unpack_from("<II", payload, 4)
        maxes = struct.unpack_from("<4I", payload, 12)
        log.info("进入捕捉成功 soulId=%s catchType=%s 品质上限[1..4]=%s",
                 soul_id, catch_type, maxes)
    return result, 0


def _parse_catch_result(payload: bytes) -> tuple[int, int | None]:
    """1133 回包：result(uint)。result==0 续读 spirit_pri(uint)。"""
    if len(payload) < 4:
        return -1, None
    result = struct.unpack_from("<I", payload, 0)[0]
    spirit_pri = None
    if result == 0 and len(payload) >= 8:
        spirit_pri = struct.unpack_from("<I", payload, 4)[0]
    return result, spirit_pri


_ENTER_MSG = {0: "进入成功", 1: "武魂没开天命神器", 2: "灵力不足", 3: "没捕获配置", 4: "银两不足"}
_CATCH_MSG = {0: "捕捉成功", 1: "时间到", 2: "捕捉太快", 3: "没有该品质器灵", 4: "该品质达数量上限"}


async def fetch_god_data(client: GameClient, timeout: float = 5.0) -> GodData | None:
    """发 1128，等待 1129 回包，解析灵力与器灵存量。"""
    await client.send(commands.godcatch_data())
    payload = await client.wait_for(DATA_RET, timeout)
    return parse_god_data(payload)


def parse_god_data(payload: bytes) -> GodData:
    """1129 结构：power(u32) powerTime(u32) count(u32) 然后每项 soulId(u32) n(u32) n×[品质(u32),数量(u32)]。"""
    data = GodData()
    pos = 0
    need = 12
    if len(payload) < need:
        return data
    data.power, data.power_time, count = struct.unpack_from("<III", payload, pos)
    pos += 12
    for _ in range(count):
        if len(payload) < pos + 8:
            break
        soul_id, n = struct.unpack_from("<II", payload, pos)
        pos += 8
        items: list[tuple[int, int]] = []
        for _ in range(n):
            if len(payload) < pos + 8:
                break
            q, num = struct.unpack_from("<II", payload, pos)
            pos += 8
            items.append((q, num))
        data.souls[soul_id] = items
    return data


async def enter_catch(client: GameClient, account_id: int, username: str,
                      soul_id: int, catch_type: int, timeout: float = 5.0) -> CatchResult:
    """发 1130 进入捕捉场景。"""
    await client.send(commands.godcatch_enter(soul_id, catch_type))
    payload = await client.wait_for(ENTER_RET, timeout)
    result, _ = _parse_enter_result(payload)
    msg = _ENTER_MSG.get(result, f"未知结果 {result}")
    await add_log(account_id, username, "soulcatch_enter",
                  "success" if result == 0 else "warn",
                  f"soulId={soul_id} catchType={catch_type} -> {msg}")
    return CatchResult(ok=(result == 0), code=result, message=msg)


async def catch_one(client: GameClient, account_id: int, username: str,
                    quality_type: int, timeout: float = 5.0) -> CatchResult:
    """发 1132 捕捉一次。"""
    await client.send(commands.godcatch_catch(quality_type))
    payload = await client.wait_for(CATCH_RET, timeout)
    result, spirit_pri = _parse_catch_result(payload)
    msg = _CATCH_MSG.get(result, f"未知结果 {result}")
    await add_log(account_id, username, "soulcatch",
                  "success" if result == 0 else "warn",
                  f"qualityType={quality_type} -> {msg}" + (f" spirit_pri={spirit_pri}" if spirit_pri is not None else ""))
    return CatchResult(ok=(result == 0), code=result, message=msg, spirit_pri=spirit_pri)


async def catch_loop(client: GameClient, account_id: int, username: str,
                     soul_id: int, catch_type: int, quality_type: int,
                     max_count: int, interval: float = 1.0) -> list[CatchResult]:
    """进入场景后连续捕捉，直到 max_count 次或遇到不可继续的结果。"""
    results: list[CatchResult] = []
    enter = await enter_catch(client, account_id, username, soul_id, catch_type)
    if not enter.ok:
        results.append(enter)
        return results
    for _ in range(max_count):
        r = await catch_one(client, account_id, username, quality_type)
        results.append(r)
        if r.code in (1, 2, 3, 4):
            break
        await asyncio.sleep(interval)
    return results
