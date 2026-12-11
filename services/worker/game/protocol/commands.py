"""协议命令构造器：把业务参数打包成 build_body 所需的 payload。

字段顺序严格对照 sj-source 各 Send 类（见 docs/PROTOCOL.md）。
所有多字节均小端；writeUTF = uint16 长度 + UTF-8 字节；writeUnsignedInt = uint32。
"""
from __future__ import annotations

import struct

from .codec import build_body
from ..config import ANIMAL_CAMP, BONFIRE, GODCATCH, GOODS, KINGDOM, LOGON


def _u8(v: int) -> bytes:
    return struct.pack("<B", v & 0xFF)


def _u16(v: int) -> bytes:
    return struct.pack("<H", v & 0xFFFF)


def _u32(v: int) -> bytes:
    return struct.pack("<I", v & 0xFFFFFFFF)


def _i32(v: int) -> bytes:
    return struct.pack("<i", v)


def _utf(s: str) -> bytes:
    b = s.encode("utf-8")
    return _u16(len(b)) + b


# ===========================================================================
# 魂器捕捉 godcatch
# ===========================================================================
def godcatch_data() -> bytes:
    """1128 拉取器灵数据/灵力，无参。"""
    return build_body(GODCATCH["CATCH_DATA"])


def godcatch_enter(soul_id: int, catch_type: int) -> bytes:
    """1130 进入捕捉场景：writeUnsignedInt(soulId) + writeUnsignedInt(catchType)。"""
    return build_body(GODCATCH["ENTER"], _u32(soul_id) + _u32(catch_type))


def godcatch_catch(quality_type: int) -> bytes:
    """1132 捕捉：writeUnsignedInt(qualityType)。"""
    return build_body(GODCATCH["CATCH"], _u32(quality_type))


def godcatch_buy_power() -> bytes:
    """1134 购买灵力，无参。"""
    return build_body(GODCATCH["BUY_POWER"])


def godcatch_appraisal(a: int, b: int, c: int) -> bytes:
    """1136 鉴定：3×writeUnsignedInt。"""
    return build_body(GODCATCH["APPRAISAL"], _u32(a) + _u32(b) + _u32(c))


# ===========================================================================
# 背包 goods
# ===========================================================================
def goods_get_info(category: int = 1) -> bytes:
    """1024 按分类请求道具列表：writeShort(category)。

    category: 1=背包 2=装备 5=时装 6=宝物（见 GOODS_CATEGORY）。
    """
    return build_body(GOODS["GET_INFO"], _u16(category))


def goods_request_all() -> bytes:
    """1067 请求所有物品，无参。"""
    return build_body(GOODS["REQUEST_ALL"])


# ===========================================================================
# 煮酒答题 bonFire（newFunc.bonFire.BonFireSend）
# ===========================================================================
def bonfire_start() -> bytes:
    """9008 开启答题：sendBonFireAnswerSelect(0, 1) → writeInt(param2=1) + writeInt(param1=0)。"""
    return build_body(BONFIRE["ANSWER_SELECT"], _i32(1) + _i32(0))


def bonfire_answer(selected: int) -> bytes:
    """9008 提交答案：sendBonFireAnswerSelect(selected, 0) → writeInt(param2=0) + writeInt(param1=selected)。

    selected: 1~4（A/B/C/D）。
    """
    return build_body(BONFIRE["ANSWER_SELECT"], _i32(0) + _i32(selected))


def bonfire_answer_data() -> bytes:
    """9006 请求题目数据 / 下一题（无参）。"""
    return build_body(BONFIRE["ANSWER_DATA"])


def bonfire_cook_drink_reward() -> bytes:
    """9004 领取品酒奖励（无参）。"""
    return build_body(BONFIRE["COOK_DRINK_REWARD"])


def bonfire_answer_rank() -> bytes:
    """9010 答题排行（无参）。"""
    return build_body(BONFIRE["ANSWER_RANK"])


# ===========================================================================
# 城池 kingdom（备用/扩展）
# ===========================================================================
def kingdom_all_data(player_id: int) -> bytes:
    """30466 查城池全量：writeUnsignedInt(playerId)。"""
    return build_body(KINGDOM["ALL_DATA"], _u32(player_id))


def kingdom_retrive_product(building_id: int, index: int) -> bytes:
    """30472 收取产出(石头/肉块)：writeInt(buildingId) + writeInt(index)。"""
    return build_body(KINGDOM["RETRIVE_PRODUCT"], _i32(building_id) + _i32(index))


def kingdom_set_product(building_id: int, index: int, farm_id: int) -> bytes:
    """30470 播种：writeInt(buildingId) + writeInt(grid) + writeInt(farmId)。"""
    return build_body(KINGDOM["SET_PROD"],
                      _i32(building_id) + _i32(index) + _i32(farm_id))


# 异兽营孵蛋 animalCamp
def animal_bag_all() -> bytes:
    """1180 拉取异兽/蛋背包，无参。"""
    return build_body(ANIMAL_CAMP["BAG_ALL"])


def animal_set_prod(pond_id: int, egg_spec_id: int) -> bytes:
    """30600 放蛋/开始孵蛋：writeUnsignedInt(pond) + writeUnsignedInt(eggSpecId)。"""
    return build_body(ANIMAL_CAMP["SET_PROD"], _u32(pond_id) + _u32(egg_spec_id))


def animal_retrieve(pond_id: int) -> bytes:
    """30602 开蛋/领取：writeUnsignedInt(pond)。"""
    return build_body(ANIMAL_CAMP["RETRIVE"], _u32(pond_id))


# ===========================================================================
# 登录 logon / 选服
# ===========================================================================
def logon_login_verify_platform(time_sec: int, uid: int, username: str,
                                sig: str, fcm: int, show: int,
                                time_str: str, url: str) -> bytes:
    """2313 平台登录验证（uid != 0 分支），字段顺序见 NetLoginControl.login。"""
    payload = (
        _u32(time_sec)
        + _i32(uid)
        + _utf(username)
        + _utf(sig)
        + _i32(fcm)
        + _u32(1)
        + _i32(show)
        + _utf(time_str)
        + _utf(url)
        + _i32(1)
    )
    return build_body(LOGON["LOGIN_VERIFY"], payload)


def logon_login_verify_account(time_: int, uid: int, username: str,
                               token: str, limit: int) -> bytes:
    """2313 账密登录验证（uid == 0 分支）。"""
    payload = _u32(time_) + _i32(uid) + _utf(username) + _utf(token) + _i32(limit) + _u32(0)
    return build_body(LOGON["LOGIN_VERIFY"], payload)


def logon_select_server(ip: str, port: int, line_id: int) -> bytes:
    """521 选线路：writeUTF(ip) + writeInt(port) + writeInt(lineId)。"""
    return build_body(LOGON["SELECT_SERVER"], _utf(ip) + _i32(port) + _i32(line_id))


def logon_login_game(username: str, gameser_token: str) -> bytes:
    """523 进游戏服：writeUTF(userName) + writeUTF(gameserToken)。"""
    return build_body(LOGON["LOGIN_GAME"], _utf(username) + _utf(gameser_token))


def logon_join_game() -> bytes:
    """266 joinGame，无参。"""
    return build_body(LOGON["JOIN_GAME"])


def ping_time() -> bytes:
    """36878 pingTime：无参，连接后立即发一次，之后每 15s 与 pingStep 一起发。"""
    return build_body(LOGON["PING_TIME"])


def ping_step(start_ping_time: int, server_arrive: int, ping_cnt: int, now_ms: int) -> bytes:
    """36874 pingStep：4×writeInt，每 15s 发一次（NetGameControl.pingStep）。

    start_ping_time: getTimer()-startPingTime（连接以来的毫秒）
    server_arrive:   pingStartTime-serverPingArriveTime
    ping_cnt:        累计计数
    now_ms:          当前墙钟毫秒 % 10000000
    """
    return build_body(LOGON["PING"],
                      _i32(start_ping_time) + _i32(server_arrive)
                      + _i32(ping_cnt) + _i32(now_ms % 10000000))


def ping() -> bytes:
    """兼容旧名：返回无参 pingTime(36878)。"""
    return ping_time()
