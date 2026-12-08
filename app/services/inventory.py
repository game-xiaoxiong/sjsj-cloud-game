"""背包读取服务（goods，协议 1067 → 1068）。

背包详细信息通过 1067 请求、1068 receiveAllGoodsInfo 下发，每项为
  readUTF specId + ByteArrayUtils.readGoodsInfo(...)
readGoodsInfo 公共前缀 16 字节（type/t_subType/index/curHeapNum/保留/limitTime），
之后按 type 分支（1/0=普通道具 2=装备孔 3=八卦 4=魂球 5=宝物）。

注意：物品名 name 和图标 resId 不在协议包内，客户端是拿 t_subType 查本地
PropItem 配置表（GameData.g_propList / getResXMLObject("PropItem")）得到的。
本服务先把 t_subType(=item_id)、数量、格子、类型入库；name/res_id 待接入
PropItem 模板配置后再补（见 docs/PROTOCOL.md）。
"""
from __future__ import annotations

import asyncio
import logging
import struct
from dataclasses import dataclass

from ..protocol.client import GameClient
from ..protocol import commands
from .auth import add_log

log = logging.getLogger("sjsj.inventory")

ALL_GOODS_INFO = 1068

# ---------------------------------------------------------------------------
# 道具模板表：t_subType -> {name, icon, ...}
# 来自官方 resource/cfg/cfg.data 的 propItem_object（2311 项，AMF3 解析提取，
# 见 data/prop_items.json；协议包内不下发物品名/图标，客户端也是查此表）。
# ---------------------------------------------------------------------------
from json import load as _json_load  # noqa: E402
from pathlib import Path as _Path  # noqa: E402

_PROP_ITEMS: dict[int, dict] | None = None


def _prop_items() -> dict[int, dict]:
    global _PROP_ITEMS
    if _PROP_ITEMS is None:
        f = _Path(__file__).resolve().parent.parent.parent / "data" / "prop_items.json"
        try:
            _PROP_ITEMS = {int(k): v for k, v in _json_load(open(f, encoding="utf-8")).items()}
        except Exception:  # noqa: BLE001
            log.exception("加载道具模板表失败（物品名将显示为 ID）")
            _PROP_ITEMS = {}
    return _PROP_ITEMS


def lookup_prop(t_sub_type: int) -> dict:
    """按 t_subType 查模板 {name, icon(数字), kind2...}。"""
    p = _prop_items().get(t_sub_type)
    if not p:
        return {}
    icon = str(p.get("icon") or "")
    icon_id = int(icon[5:]) if icon.startswith("icon_") and icon[5:].isdigit() else 0
    return {"name": p.get("name", ""), "icon_id": icon_id}


@dataclass
class Item:
    spec_id: str
    item_id: int = 0        # t_subType（模板 id，对应 PropItem 配置主键）
    name: str = ""          # 物品名（需 PropItem 配置，协议不下发）
    res_id: int = 0         # 图标资源 id（需 PropItem 配置）
    num: int = 0            # curHeapNum 堆叠数量
    slot: int = 0           # index 格子
    quality: int = 0        # 品质（魂球等有，普通道具无；暂置 0）
    type: int = 0           # readGoodsInfo 的 type 分支


# ---------------------------------------------------------------------------
# 字节读取器（全部小端，对齐 flash ByteArray）
# ---------------------------------------------------------------------------
class _R:
    def __init__(self, b: bytes):
        self.b = b
        self.p = 0

    def u8(self) -> int:
        v = self.b[self.p]; self.p += 1; return v

    def i8(self) -> int:
        v = struct.unpack_from("<b", self.b, self.p)[0]; self.p += 1; return v

    def u16(self) -> int:
        v = struct.unpack_from("<H", self.b, self.p)[0]; self.p += 2; return v

    def i16(self) -> int:
        v = struct.unpack_from("<h", self.b, self.p)[0]; self.p += 2; return v

    def u32(self) -> int:
        v = struct.unpack_from("<I", self.b, self.p)[0]; self.p += 4; return v

    def i32(self) -> int:
        v = struct.unpack_from("<i", self.b, self.p)[0]; self.p += 4; return v

    def boolean(self) -> bool:
        return self.u8() != 0

    def utf(self) -> str:
        n = self.u16()
        s = self.b[self.p:self.p + n].decode("utf-8", "replace"); self.p += n
        return s


# ---------------------------------------------------------------------------
# readGoodsInfo 全分支解析（严格对照 ByteArrayUtils.readGoodsInfo）
# ---------------------------------------------------------------------------
def _read_hashmap_ex(r: _R) -> None:
    """readHashMapEx(param,2,2,2)：readInt count + count×(readInt+readInt)。"""
    sz = r.i32()
    for _ in range(sz):
        r.i32(); r.i32()


def _read_goods_info(r: _R) -> Item:
    t = r.u8()
    t_sub = r.i32()
    index = r.u16()
    num = r.u32()
    r.u8()          # 保留字节
    r.i32()         # limitTimeStamp（readLeaveDay）
    it = Item(spec_id="", item_id=t_sub, num=num, slot=index, type=t)

    if t == 2:                       # 装备孔
        hc = r.u8()
        for _ in range(hc):
            r.i32()
        r.u8()                       # star
    elif t == 3:                     # 八卦/五行
        r.u8(); r.u8(); r.u8()       # wuXingType/Level/Gx
        for _ in range(8):
            r.u8()                   # baGuaArr
        for _ in range(8):
            r.u8()                   # guaXiangArr
        r.i32()                      # dreamSoul
        for _ in range(3):
            r.i32()                  # jadeSkillArr
    elif t == 4:                     # 魂球（超长分支）
        r.i16()                      # soulBallQuality
        r.i8()                       # soulBallLv
        r.i32()                      # soulBallExp
        for _ in range(6):
            r.i32()                  # soulBallSkillArr
        r.i32()                      # soulBallSkillPoint
        for _ in range(6):
            r.i32()                  # soulBallActiveSkill
        for _ in range(8):
            r.i32()                  # soulBallPassiveSkill
        for _ in range(4):
            r.i32()                  # extendAbility/Level/AbilityExp/waterProofSpirit
        for _ in range(4):
            r.i32()                  # lockState/2/3/superEvolutionType
        r.i32()                      # readWeaponSoul
        r.i32()                      # readInscription: inscriptionNum
        icnt = r.i32()
        for _ in range(icnt):
            r.i32()
        scnt = r.i32()               # readSoulTreasure
        for _ in range(scnt):
            r.utf()
        r.i32()                      # readAwakeInfo: awakeLevel
        _read_hashmap_ex(r)
        gflag = r.i32()              # readGodSelectedInfo
        if gflag == 1:
            gcnt = r.i32()
            for _ in range(gcnt):
                r.i32(); r.i32(); r.u32(); r.i32()
        itv = r.i32()                # iTraveler
        if itv > 1:
            for _ in range(3):
                r.u32(); r.u32()
            for _ in range(3):
                r.u32(); r.u32()
        ocnt = r.i32()               # orbment
        for _ in range(ocnt):
            r.i32(); r.i16(); r.i32()
        if ocnt > 0:
            r.i32()
        r.utf(); r.u32(); r.u32()    # soulSkin uid/item/time
        r.i32()                      # soulRebirth
        ssc = r.i32()                # soulSealList
        for _ in range(ssc):
            r.i32()
        r.i32()                      # soulPoint
        apc = r.i32()                # soulAddPointList
        for _ in range(apc):
            r.i32(); r.i32()
        bc = r.i32()                 # beastList
        for _ in range(bc):
            for _ in range(6):
                r.i32()
        r.i32()                      # beastSlot
        r.i32()                      # activeDoubleShape
        isp = r.i16()                # isStagePay
        if isp == 1:
            r.i16(); r.i16(); r.i16(); r.i32(); r.i32()
        r.utf()                      # deityWeaponId
        r.i32()                      # deityWeaponQuality
        r.i32()                      # deityWeaponHoleCount
        n1 = r.i32()
        for _ in range(n1):
            r.i32()
        n2 = r.i32()
        for _ in range(n2):
            r.i32()
        r.i32()                      # deityWeaponPassiveSkillId
        for _ in range(6):
            r.i32()                  # mask/maskStatus/foot/halo/water/waterTime
        for _ in range(3):
            r.i32()                  # practiceLock/SpecialAct/SpecialActTime
        r.i32()                      # SpecialAct2
        mc = r.i32()                 # mentalMethodList
        for _ in range(mc):
            r.utf(); r.i32(); r.i32(); r.i32(); r.i32()
        r.i32()                      # abilityBrokenLvl
        r.i32()                      # veteranSoulLimitTime
        r.boolean()                  # soulLockState50
        r.i32(); r.i32()             # soulCastingId/skill
        r.i16()                      # soulImproveQuality
        r.i32()                      # soulPointNum
        bkc = r.i32()                # backStone/awakeSkill
        for _ in range(bkc):
            r.i32(); r.i32()
        for _ in range(3):           # soulSkillEnhance
            r.i16(); r.i16(); r.i32(); r.i16(); r.i16()
            n = r.i16()
            for _ in range(n):
                r.i16(); r.i16(); r.i32(); r.i16()
        r.i16(); r.i16(); r.i16()    # soulForcePos/extendAbilityFirst/Second
    elif t == 5:                     # 宝物
        r.i32(); r.i32()             # treasureLevel/treasureEquip
    # type 1 / 0 / 其他：无附加字节
    return it


def parse_all_goods(payload: bytes) -> list[Item]:
    """解析 1068 receiveAllGoodsInfo：readInt count + count×{readUTF specId + readGoodsInfo}。"""
    r = _R(payload)
    if len(payload) < 4:
        return []
    count = r.i32()
    items: list[Item] = []
    for _ in range(count):
        try:
            spec_id = r.utf()             # specId 在 readGoodsInfo 之前
            it = _read_goods_info(r)
            it.spec_id = spec_id
        except (struct.error, IndexError):
            log.warning("背包解析中途字段不足，已解析 %d 项", len(items))
            break
        if it.item_id != 0:               # 过滤空格子
            tpl = lookup_prop(it.item_id)
            it.name = tpl.get("name", "")
            it.res_id = tpl.get("icon_id", 0)
            items.append(it)
    return items


# 兼容旧名
parse_backpack = parse_all_goods


async def request_all(client: GameClient, timeout: float = 6.0) -> bytes:
    """获取全量物品 1068。

    优先用 join 时服务器主动推送的 1068 快照（缓存于 last_packets）；
    无快照时发 1067 请求并等待；1067 超时后回退快照（顶号/竞争下会话可能
    中途被服务器 reset，快照是唯一可靠数据源）。
    """
    snap = client.last_packets.get(ALL_GOODS_INFO)
    if snap:
        return snap
    try:
        await client.send(commands.goods_request_all())
        return await client.wait_for(ALL_GOODS_INFO, timeout)
    except asyncio.TimeoutError:
        snap = client.last_packets.get(ALL_GOODS_INFO)
        if snap:
            return snap
        raise


async def request_backpack(client: GameClient, category: int = 1, timeout: float = 6.0) -> bytes:
    """兼容入口：1068 已含全部分类物品，直接走 1067。"""
    return await request_all(client, timeout)


async def refresh_inventory(client: GameClient, account_id: int, username: str,
                            category: int = 1) -> list[Item]:
    """拉取背包全部物品并写库，返回解析出的物品列表。"""
    payload = await request_all(client)
    items = parse_all_goods(payload)
    await save_items(account_id, items, category)
    await add_log(account_id, username, "inventory",
                  "success" if items else "warn", f"读取背包 {len(items)} 项")
    return items


async def save_items(account_id: int, items: list[Item], category: str | int) -> None:
    from ..db import connect_db
    db = await connect_db()
    try:
        for it in items:
            await db.execute(
                """INSERT INTO inventory_items(account_id, spec_id, item_id, name, res_id,
                   category, num, index_slot, quality, extra, updated_at)
                   VALUES(?,?,?,?,?,?,?,?,?,?,datetime('now','localtime'))
                   ON CONFLICT(account_id, spec_id) DO UPDATE SET
                     item_id=excluded.item_id, name=excluded.name, res_id=excluded.res_id,
                     category=excluded.category, num=excluded.num, index_slot=excluded.index_slot,
                     updated_at=excluded.updated_at""",
                (account_id, it.spec_id, it.item_id, it.name, it.res_id,
                 GOODS_TYPE_NAME.get(it.type, "backpack"), it.num, it.slot, it.quality,
                 f'{{"type":{it.type}}}'),
            )
        await db.commit()
    finally:
        await db.close()


# readGoodsInfo type → 展示分类
GOODS_TYPE_NAME = {0: "backpack", 1: "backpack", 2: "equipment",
                   3: "bagua", 4: "soulball", 5: "treasure"}
# 保留旧常量兼容
GOODS_CATEGORY_NAME = {1: "backpack", 2: "equipment", 5: "fashion", 6: "treasure",
                       "1": "backpack", "2": "equipment", "5": "fashion", "6": "treasure"}
