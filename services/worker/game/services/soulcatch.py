"""魂器捕捉服务（godcatch，协议 1128/1130/1132/1134）。

按源 hook（sjsj-xiaoxiong/ElectronHost/src/hook/mythkF5.as）语义迁移：
  1. 发 1128 拉取器灵数据 → 收 1129（灵力 power、各 soulId 的武魂/已收集碎片数据）
  2. 发 1130 requestEnterCatch(soulId, catchType) → 收 1131（result==0 进入成功）
  3. 图内自动挑【当前最高品质】(5→2) 发 1132 requestCatchGod(品质) → 收 1133
     （result==0 捕到，附 spirit_pri），连续捕捉直到 count 次 / 各品质捕完 / 时间到。
  4. 灵力不足可发 1134 购买 → 收 1135

回包 result 码（GodCatchCallback）：
  1131 ENTER: 0成功/1武魂没开天命神器/2灵力不足/3没捕获配置/4银两不足
  1133 CATCH: 0成功/1时间到/2捕捉太快/3没有该品质器灵/4该品质达上限
"""
from __future__ import annotations

import asyncio
import logging
import struct
import time
from dataclasses import dataclass, field

from .. import config
from ..protocol.client import GameClient
from ..protocol import commands
from .auth import TaskLogger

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
        f = config.DATA_DIR / "catch_souls.json"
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
_ROUND_CAP = 27  # 源码 propCatchGod TotalMax="0,15,8,3,1" 之和（每轮最多 27 个器灵）


def _progress_line(rounds: int, round_caught: int, total: int,
                   power: int, count: int) -> str:
    """一行动态进度：共多少次 / 剩余多少 / 当前批次数量 / 累计数量。"""
    if count and count > 0:
        goal = count * _ROUND_CAP
        remain = max(0, goal - total)
        head = f"共{goal}次 剩余{remain}次"
        rnd = f"{rounds}/{count}"
    else:
        head = "共∞次 剩余∞"
        rnd = f"{rounds}/∞"
    return (f"[魂器捕捉] 第{rnd}轮 | {head} | "
            f"本轮{round_caught}次 | 累计{total}次 | 灵力{power}")


async def fetch_god_data(client: GameClient, timeout: float = 5.0) -> GodData | None:
    """发 1128，等待 1129 回包，解析灵力与器灵存量。"""
    await client.send(commands.godcatch_data())
    payload = await client.wait_for(DATA_RET, timeout)
    return parse_god_data(payload)


def parse_god_data(payload: bytes) -> GodData:
    """1129 结构：power(u32) powerTime(u32) count(u32) 然后每项 soulId(u32) n(u32) n×[品质(u32),碎片数(u32)]。

    注意：每品质的数值是【累计已收集碎片数】（供鉴定用，>=100 表示可鉴定 1 次），
    并非"剩余可捕数"，因此不可用它来规划捕捉；本服务只用 power 判断能否进图。
    """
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


async def enter_catch(client: GameClient, logger: "TaskLogger",
                      soul_id: int, catch_type: int, timeout: float = 5.0) -> CatchResult:
    """发 1130 进入捕捉场景。"""
    await client.send(commands.godcatch_enter(soul_id, catch_type))
    payload = await client.wait_for(ENTER_RET, timeout)
    result, _ = _parse_enter_result(payload)
    msg = _ENTER_MSG.get(result, f"未知结果 {result}")
    logger.log("soulcatch_enter",
               "success" if result == 0 else "warn",
               f"soulId={soul_id} catchType={catch_type} -> {msg}")
    return CatchResult(ok=(result == 0), code=result, message=msg)


async def catch_one(client: GameClient, logger: "TaskLogger",
                    quality_type: int, timeout: float = 5.0) -> CatchResult:
    """发 1132 捕捉一次。"""
    await client.send(commands.godcatch_catch(quality_type))
    payload = await client.wait_for(CATCH_RET, timeout)
    result, spirit_pri = _parse_catch_result(payload)
    msg = _CATCH_MSG.get(result, f"未知结果 {result}")
    logger.log("soulcatch",
               "success" if result == 0 else "warn",
               f"qualityType={quality_type} -> {msg}" + (f" spirit_pri={spirit_pri}" if spirit_pri is not None else ""))
    return CatchResult(ok=(result == 0), code=result, message=msg, spirit_pri=spirit_pri)


async def run_soulcatch(client: GameClient, logger: "TaskLogger",
                        soul_id: int, count: int = 4, interval: float = 1.5,
                        catch_type: int = 3, progress_cb=None) -> tuple[list[CatchResult], str]:
    """按源 hook（mythkF5.as）语义捕捉：指定一个神器，进图后在时间窗口内连续抓满。

    一轮的时间机制（GodCatchMap.as）：
      - m_iAllTime = Time*1000（配置 60 秒 → 一轮 60 秒），每 m_iPerTime=AllTime/sum(TotalMax)
        ≈2.2 秒刷出 1 个器灵，一轮共 15+8+3+1=27 个（各品质 TotalMax 之和）；
      - 1133 ret=1 表示"时间到，不能再捕捉"，本轮结束；结算后重进下一轮。
    因此 count 是【进图轮数】，不是"抓几个器灵"：
      每轮进图后持续抓（不限次数），品质从 5 往下试、ret=3/4 自动降档，
      直到时间到(ret=1) 或该轮所有品质都无可抓；然后重进，直到灵力耗尽。
    count=0 表示一直重进到灵力耗尽（hook 默认最多 5 轮，每轮扣 1 点灵力）。
    返回 (结果列表, 摘要信息)。
    """
    results: list[CatchResult] = []
    max_rounds = count if count and count > 0 else 10 ** 9
    total, rounds = 0, 0
    by_quality: dict[int, int] = {}
    started = time.monotonic()
    summary = "未执行捕捉"
    logger.log("soulcatch_start", "info",
               f"soulId={soul_id} 轮数={count if count else '至灵力耗尽'} "
               f"间隔={interval}s catchType={catch_type}")
    while rounds < max_rounds:
        # 每轮开始重发 1128 读当前灵力（进图消耗由服务器扣，1131 不回传 power）
        data = await fetch_god_data(client)
        if data is None:
            summary = "拉取器灵数据(1128/1129)失败"
            break
        if data.power <= 0:
            summary = f"灵力用尽 power=0（共 {rounds} 轮，成功 {total} 次）"
            break
        # 进入本轮捕捉地图
        enter = await enter_catch(client, logger, soul_id, catch_type)
        results.append(enter)
        if not enter.ok:
            summary = f"第 {rounds + 1} 轮进入失败：{enter.message}（成功 {total} 次）"
            break
        rounds += 1
        round_caught, time_over, round_attempts = 0, False, 0
        logger.log("soulcatch_round", "info",
                   f"第 {rounds}/{max_rounds if count else '∞'} 轮开始：power={data.power} 累计成功={total}")
        if progress_cb:
            await progress_cb(_progress_line(rounds, 0, total, data.power, count))
        # 一轮内持续抓，不限次数：品质 5→2，各档抓到回包码 3/4 就降档，1 则本轮结束
        for q in range(5, 1, -1):
            while round_attempts < 100:  # 单轮保护上限（27 个器灵 + 重试余量）
                round_attempts += 1
                r = await catch_one(client, logger, q)
                results.append(r)
                if r.code == 2:  # 捕捉太快 → 稍等后重试一次
                    logger.log("soulcatch_retry", "warn",
                               f"品质{q} 捕捉太快，等待 {interval}s 重试")
                    await asyncio.sleep(interval)
                    r = await catch_one(client, logger, q)
                    results.append(r)
                if r.ok:
                    round_caught += 1
                    total += 1
                    by_quality[q] = by_quality.get(q, 0) + 1
                if r.code == 1:  # 时间到：本轮结束，有灵力就重进下一轮
                    logger.log("soulcatch_timeover", "info",
                               f"第 {rounds} 轮时间到：本轮成功={round_caught} 累计={total}")
                    time_over = True
                    break
                if r.code in (3, 4):  # 该品质无器灵 / 达本轮上限 → 降一档品质
                    logger.log("soulcatch_downgrade", "info",
                               f"品质{q} -> {r.message}，切换到下一档品质")
                    break
                if progress_cb:  # 动态进度行：本轮/累计/剩余实时刷新
                    await progress_cb(_progress_line(rounds, round_caught, total, data.power, count))
                await asyncio.sleep(interval)
            if time_over:
                break
        if round_caught == 0 and not time_over:
            summary = f"该武魂当前已无可捕器灵（共 {rounds} 轮，成功 {total} 次）"
            break
        # 本轮抓完/时间到且仍有灵力 → 重进下一轮（结算按钮只关窗、不发协议）
    else:
        summary = f"完成 {rounds}/{max_rounds} 轮（灵力仍足）"
    cost = time.monotonic() - started
    logger.log("soulcatch_done", "success" if total > 0 else "warn",
               f"{summary} | 轮数={rounds} 成功={total} "
               f"各品质={dict(sorted(by_quality.items()))} 耗时={cost:.1f}s")
    return results, summary
