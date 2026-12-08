"""全局配置：路径、协议常量、运行环境标注。

运行环境（本机已存在，无需重建）：
- Python: conda env `labubu` -> /opt/path/python/labubu/bin/python (3.15)
- Node:   fnm `labubu` 备注 -> /opt/path/node/node-versions/v26.14.0 (仅前端构建时才用，本项目默认不用)
"""
from __future__ import annotations

import os
from pathlib import Path

# ---------------------------------------------------------------------------
# 路径
# ---------------------------------------------------------------------------
BASE_DIR = Path(__file__).resolve().parent.parent      # 项目根 sjsj-cloud-game
DATA_DIR = BASE_DIR / "data"                            # 运行期数据
DB_PATH = DATA_DIR / "sjsj_cloud.db"                    # SQLite 数据库
ICON_CACHE_DIR = DATA_DIR / "icons"                     # 材料图标缓存目录
LOG_DIR = DATA_DIR / "logs"                             # 运行日志（可选）

for _d in (DATA_DIR, ICON_CACHE_DIR, LOG_DIR):
    _d.mkdir(parents=True, exist_ok=True)

# ---------------------------------------------------------------------------
# 协议常量（来自 sj-source 客户端源码逆向，见 docs/）
# ---------------------------------------------------------------------------
# 发包混淆密钥：硬编码在 NetGameControl.realSendGameData
SEND_OBFUSCATE_KEY: str = "shabicaikaigua-tongtongsiquanjia"  # 28 字节

# 外层帧
ENGINE_HEAD_LENGTH = 4        # uint32 长度头（含自身 4 字节）
PACKET_TYPE_LENGTH = 2        # uint16 协议号
SPT_SNAPSHOT = 277            # 聚合包：内含若干子包

# 字节序：全部小端（唯一例外 logon 里 8200/8202/8193 平台协议用大端，本项目暂不用）
ENDIAN = "little"

# ---------------------------------------------------------------------------
# 魂器捕捉 godcatch（net.protocol.godcatch）
# ---------------------------------------------------------------------------
GODCATCH = {
    "CATCH_DATA": 1128,        # C->S 拉取器灵数据/灵力
    "CATCH_DATA_RET": 1129,    # S->C
    "ENTER": 1130,             # C->S 进入捕捉场景 (soulId, catchType)
    "ENTER_RET": 1131,         # S->C result
    "CATCH": 1132,             # C->S 捕捉 (qualityType)
    "CATCH_RET": 1133,         # S->C result (+spirit_pri)
    "BUY_POWER": 1134,         # C->S 购买灵力
    "BUY_POWER_RET": 1135,     # S->C
    "APPRAISAL": 1136,         # C->S 鉴定
    "APPRAISAL_RET": 1137,     # S->C
}

# ---------------------------------------------------------------------------
# 背包 goods（net.protocol.goods）
# ---------------------------------------------------------------------------
GOODS = {
    "GET_INFO": 1024,          # C->S 按分类请求道具列表 (short type)
    "REQUEST_ALL": 1067,       # C->S 请求所有物品
    "ALL_INFO": 1033,          # S->C 全物品（含背包/装备/时装/宝物）
    "CREATE_ITEM": 1036,       # S->C 新增物品
    "DEL_ITEM": 1035,          # S->C 删除物品
    "SET_ITEM": 1039,          # S->C 设置/更新物品
    "NUM_CHANGE": 1070,        # S->C 数量变化
}
# getGoodsInfo 分类（receiveAllGoods switch (_loc2_-1)）
GOODS_CATEGORY = {1: "backpack", 2: "equipment", 5: "fashion", 6: "treasure"}

# ---------------------------------------------------------------------------
# 城池 kingdom（net.protocol.kingdom）—— 备用/未来扩展
# ---------------------------------------------------------------------------
KINGDOM = {
    "RETRIVE_PRODUCT": 30472,      # 收取产出(石头/肉块) buildingId+index
    "RETRIVE_PRODUCT_RET": 30473,  # result
    "ALL_DATA": 30466,             # 查城池全量
    "ALL_DATA_RET": 30467,
    "RES_DATA": 30474,             # 资源余额推送
}

# ---------------------------------------------------------------------------
# 登录 logon / 选服（net.protocol.logon / switchServer）
# ---------------------------------------------------------------------------
LOGON = {
    "LOGIN_VERIFY": 2313,      # 登录服验证（平台 sig 或 账密 token）
    "SELECT_SERVER": 521,      # 选线路
    "LOGIN_GAME": 523,         # 进游戏服 (userName, gameserToken)
    "RECONNECT": 537,          # 断线重连
    "JOIN_GAME": 266,          # joinGame
    "PING": 36874,             # pingStep 心跳（带 4×int32）
    "PING_TIME": 36878,        # pingTime 心跳（无参，连接后立即发）
    "SWITCH_RET": 292,         # 换服回包（下发 gameserToken）
}

# ---------------------------------------------------------------------------
# 官方服务器列表（自动拉取，无需用户填写 host/port）
# ---------------------------------------------------------------------------
SERVER_XML_URL = "http://sjsj-client.wanwan4399.com/www_sjsj/resource/cfg/server.xml"
SERVER_CACHE_FILE = DATA_DIR / "servers.json"     # 拉取结果缓存（含时间戳）
SERVER_CACHE_TTL = 6 * 3600                        # 缓存有效期（秒）

# ---------------------------------------------------------------------------
# Web 服务
# ---------------------------------------------------------------------------
HOST = os.environ.get("SJSJ_WEB_HOST", "0.0.0.0")
PORT = int(os.environ.get("SJSJ_WEB_PORT", "8765"))
