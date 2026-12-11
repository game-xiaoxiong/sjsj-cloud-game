"""城池自动维护：石料/肉自动采集 + 异兽营孵蛋，按【最大结束时间】自适应调度。

调度思路（用户指定）：
  - 开启后周期性检查：收取城池产出（石料33/肉块34）、给孵化池开蛋并补蛋；
  - 孵化池 103/104 各有结束时间，取【最大结束时间】作为下次唤醒；
  - 农场 25 格各有成熟时间，同样取【最大成熟时间】作为下次唤醒；
  - 两者合并后取最大值，睡到那个时间点再跑下一轮（期间定期心跳刷新进度）。

协议（均为小端 ByteArray）：
  30466 -> 30467   城池全量数据（资源段 + 建筑段）
  30470 -> 30471   播种(building, grid, farmId)
  30472 -> 30473   收取(building, grid)
  1180  -> 1181    异兽/蛋背包
  30600 -> 30601   放蛋/孵蛋(pond, eggSpecId)
  30602 -> 30603   开蛋/领取(pond)
"""
from __future__ import annotations

import asyncio
import logging
import struct
import time
from dataclasses import dataclass, field

from .. import config
from ..protocol import commands
from ..protocol.client import GameClient
from .auth import TaskLogger

log = logging.getLogger("sjsj.kingdom_auto")

K = config.KINGDOM
A = config.ANIMAL_CAMP

FARM_BUILDINGS = (2, 3)          # 2=采石场(石料33), 3=产粮坊(肉块34)
PONDS = (103, 104)               # 103=太清池, 104=太虚池
SEED_FOR_BUILDING = {2: 104, 3: 4}   # 石料种子 / 肉块种子
DEFAULT_GROW_SEC = 300           # 补种后未知成熟时间时的保守估算（小砂石/小黄鸡 300s）

ENTER_MSG = {
    1: "蛋不足", 0: "孵化已开始", -16: "材料不足", -13: "孵蛋中",
}
RETRIVE_MSG = {0: "开蛋成功", 1: "背包满"}


@dataclass
class FarmCell:
    farm_id: int
    ready_ts: int


@dataclass
class PondState:
    egg_id: int
    end_ts: int
    prop_id: int = 0
    quality: int = 0


@dataclass
class KingdomSnapshot:
    farms: dict[int, dict[int, FarmCell]] = field(default_factory=dict)
    ponds: dict[int, PondState] = field(default_factory=dict)


def parse_kingdom(payload: bytes) -> KingdomSnapshot:
    """解析 30467：result(i32) + playerId(u32) + 资源段 + 建筑段（只取需要的）。"""
    snap = KingdomSnapshot()
    if len(payload) < 8:
        return snap
    pos = 0

    def take(fmt: str) -> tuple:
        nonlocal pos
        size = struct.calcsize(fmt)
        if pos + size > len(payload):
            raise ValueError("payload too short")
        vals = struct.unpack_from(fmt, payload, pos)
        pos += size
        return vals

    try:
        (result,) = take("<i")
        if result != 1:
            return snap
        take("<I")  # playerId
        # 资源段：readArrayInfo(2) = count(i32) + N×(u32 key, u32 value)
        (res_count,) = take("<i")
        pos += max(0, res_count) * 8
        # 建筑段：count(i32) + 每项 short id + short level + 类型附加数据
        (build_count,) = take("<i")
        for _ in range(max(0, build_count)):
            (bid,) = take("<h")
            take("<h")  # level
            if bid in FARM_BUILDINGS or bid == 101:
                (n,) = take("<i")
                cells: dict[int, FarmCell] = {}
                for _ in range(max(0, n)):
                    (idx,) = take("<h")
                    (farm_id, ready_ts) = take("<ii")
                    cells[idx] = FarmCell(farm_id, ready_ts)
                snap.farms[bid] = cells
            elif bid == 102:
                take("<i")  # status
            elif bid in PONDS:
                egg_id, end_ts, prop_id, quality, _ability = take("<iiiii")
                snap.ponds[bid] = PondState(egg_id, end_ts, prop_id, quality)
            else:
                # 未知建筑的附加数据长度不确定，停止解析（后续段对自动化无用）
                break
    except (ValueError, struct.error) as e:
        log.warning("解析 30467 失败（已读 %d/%d 字节）: %s", pos, len(payload), e)
    return snap


def parse_egg_bag(payload: bytes) -> list[tuple[int, int]]:
    """解析 1181：result(i32) + count(i32) + N×[i32 index, UTF uid, u32 id, u32 num, u32 quality, u32 qualityId]。"""
    out: list[tuple[int, int]] = []
    if len(payload) < 8:
        return out
    pos = 0

    def take(fmt: str) -> tuple:
        nonlocal pos
        size = struct.calcsize(fmt)
        if pos + size > len(payload):
            raise ValueError("payload too short")
        vals = struct.unpack_from(fmt, payload, pos)
        pos += size
        return vals

    try:
        take("<i")  # result
        (count,) = take("<i")
        for _ in range(max(0, count)):
            take("<i")  # index
            (uid_len,) = take("<H")
            pos += uid_len  # UTF bytes
            (spec_id, num) = take("<II")
            take("<II")  # quality, qualityId
            if spec_id > 0 and num > 0:
                out.append((spec_id, num))
    except (ValueError, struct.error) as e:
        log.warning("解析 1181 失败: %s", e)
    return out


async def fetch_kingdom(client: GameClient, player_id: int = 0) -> KingdomSnapshot | None:
    await client.send(commands.kingdom_all_data(player_id))
    payload = await client.wait_for(K["ALL_DATA_RET"], 8.0)
    if payload is None:
        return None
    return parse_kingdom(payload)


async def fetch_egg_bag(client: GameClient) -> list[tuple[int, int]]:
    await client.send(commands.animal_bag_all())
    payload = await client.wait_for(A["BAG_ALL_RET"], 8.0)
    if payload is None:
        return []
    return parse_egg_bag(payload)


async def _sleep_with_heartbeat(seconds: float, progress_cb, note: str) -> None:
    """分段睡眠：每 60 秒发一次进度心跳，避免任务被超时扫描误杀。"""
    remain = max(0.0, seconds)
    while remain > 0:
        step = min(60.0, remain)
        await asyncio.sleep(step)
        remain -= step
        if progress_cb and remain > 0:
            await progress_cb(f"[城池维护] 等待下次唤醒（剩余 {int(remain)}s）— {note}")


def _progress(rounds: int, collected: int, hatched: int, opened: int,
              next_wake: int, collect: bool, hatch: bool) -> str:
    parts = ["[城池维护]"]
    parts.append(f"第{rounds}轮")
    if collect:
        parts.append(f"收取{collected}")
    if hatch:
        parts.append(f"开蛋{opened} 孵蛋{hatched}")
    if next_wake > 0:
        parts.append(f"下次唤醒 {time.strftime('%H:%M:%S', time.localtime(next_wake))}")
    return " | ".join(parts)


async def run_kingdom_auto(client: GameClient, logger: "TaskLogger",
                           *, collect: bool = True, hatch: bool = True,
                           max_rounds: int = 0, max_duration: float = 0,
                           min_interval: float = 3.0, player_id: int = 0,
                           progress_cb=None) -> dict:
    """按最大结束时间循环执行：收取石料/肉 + 开蛋/孵蛋。

    max_rounds / max_duration 为 0 时表示不限（持续运行）。
    返回统计 dict。
    """
    started = time.time()
    rounds = collected = hatched = opened = 0
    summary = "未执行"
    logger.log("kingdom_auto_start", "info",
               f"采集={collect} 孵蛋={hatch} 轮数={max_rounds or '∞'} "
               f"时长={max_duration or '∞'}s 最小间隔={min_interval}s")

    while True:
        if max_rounds and rounds >= max_rounds:
            summary = f"完成 {rounds} 轮"
            break
        if max_duration and time.time() - started >= max_duration:
            summary = f"达到时长上限 {int(max_duration)}s"
            break

        now = int(time.time())
        snap = await fetch_kingdom(client, player_id)
        if snap is None:
            summary = "拉取城池数据(30466/30467)失败"
            break
        rounds += 1
        next_wake = now + int(min_interval)

        # ---- 石料/肉：成熟收取、空位补种 ----
        if collect:
            for bid in FARM_BUILDINGS:
                cells = snap.farms.get(bid, {})
                for idx, cell in sorted(cells.items()):
                    if cell.farm_id == 0:  # 空位 → 补种
                        await client.send(commands.kingdom_set_product(
                            bid, idx, SEED_FOR_BUILDING[bid]))
                        logger.log("kingdom_farm", "info",
                                   f"补种 建筑{bid} 格{idx} farmId={SEED_FOR_BUILDING[bid]}")
                        next_wake = max(next_wake, now + DEFAULT_GROW_SEC)
                    elif cell.ready_ts > 0 and cell.ready_ts <= now:  # 成熟 → 收取
                        await client.send(commands.kingdom_retrive_product(bid, idx))
                        collected += 1
                        logger.log("kingdom_farm", "success",
                                   f"收取 建筑{bid} 格{idx} farmId={cell.farm_id}")
                        # 收取后变空位，下一轮补种
                    elif cell.ready_ts > now:
                        next_wake = max(next_wake, cell.ready_ts)

        # ---- 异兽孵蛋：完成开蛋、空池补蛋、孵化中取最大结束时间 ----
        if hatch:
            bag = await fetch_egg_bag(client)
            eggs = list(bag)
            for pond in PONDS:
                st = snap.ponds.get(pond)
                egg_id = st.egg_id if st else 0
                end_ts = st.end_ts if st else 0
                if egg_id > 0 and end_ts > now:
                    # 孵化中 → 按最大结束时间等待
                    next_wake = max(next_wake, end_ts)
                    logger.log("kingdom_hatch", "info",
                               f"孵蛋池{pond} 孵化中，剩余 {end_ts - now}s")
                    continue
                if end_ts > 0 and end_ts <= now:
                    # 完成 → 开蛋
                    await client.send(commands.animal_retrieve(pond))
                    payload = await client.wait_for(A["RETRIVE_RET"], 8.0)
                    code = struct.unpack_from("<i", payload, 0)[0] if payload and len(payload) >= 4 else -1
                    logger.log("kingdom_hatch", "success" if code == 0 else "warn",
                               f"孵蛋池{pond} 开蛋 -> {RETRIVE_MSG.get(code, code)}")
                    if code == 0:
                        opened += 1
                if eggs:
                    spec_id, _num = eggs.pop(0)
                    await client.send(commands.animal_set_prod(pond, spec_id))
                    payload = await client.wait_for(A["SET_PROD_RET"], 8.0)
                    code = struct.unpack_from("<i", payload, 0)[0] if payload and len(payload) >= 4 else -1
                    logger.log("kingdom_hatch", "success" if code == 0 else "warn",
                               f"孵蛋池{pond} 放蛋 spec={spec_id} -> {ENTER_MSG.get(code, code)}")
                    if code == 0:
                        hatched += 1
                        # 若服务器在回包第 4 个 int 给出结束时间，直接用；否则下轮从 30467 读
                        if payload and len(payload) >= 16:
                            server_end = struct.unpack_from("<i", payload, 12)[0]
                            if server_end > now:
                                next_wake = max(next_wake, server_end)

        line = _progress(rounds, collected, hatched, opened, next_wake, collect, hatch)
        logger.log("kingdom_auto_round", "info", line)
        if progress_cb:
            await progress_cb(line)

        # 睡到最大结束时间（含心跳）
        await _sleep_with_heartbeat(
            max(1.0, next_wake - time.time()), progress_cb,
            f"收取{collected} 开蛋{opened} 孵蛋{hatched}")

    cost = int(time.time() - started)
    result = {"rounds": rounds, "collected": collected,
              "hatched": hatched, "opened": opened,
              "duration": cost, "summary": summary}
    logger.log("kingdom_auto_done", "success" if (collected or opened or hatched) else "warn",
               f"{summary} | 收取={collected} 开蛋={opened} 孵蛋={hatched} 耗时={cost}s")
    if progress_cb:
        await progress_cb(f"[城池维护] 完成：{summary} | 收取{collected} 开蛋{opened} 孵蛋{hatched}")
    return result
