"""执行者游戏栈配置：协议常量 + 共享数据路径。

路径约定：协议静态数据（prop_items.json / catch_souls.json / servers.json）
位于仓库根 data/ 目录，与总控/Web 共享。
"""
from __future__ import annotations

import os
from pathlib import Path

# 仓库根（services/worker/game → 上三级）
BASE_DIR = Path(__file__).resolve().parents[3]
DATA_DIR = Path(os.environ.get("SJSJ_DATA_DIR", BASE_DIR / "data"))
DATA_DIR.mkdir(parents=True, exist_ok=True)

# 发包混淆密钥：硬编码在 NetGameControl.realSendGameData
SEND_OBFUSCATE_KEY: str = "shabicaikaigua-tongtongsiquanjia"  # 28 字节

# 外层帧
ENGINE_HEAD_LENGTH = 4        # uint32 长度头（含自身 4 字节）
PACKET_TYPE_LENGTH = 2        # uint16 协议号
SPT_SNAPSHOT = 277            # 聚合包

# 魂器捕捉 godcatch
GODCATCH = {
    "CATCH_DATA": 1128, "CATCH_DATA_RET": 1129,
    "ENTER": 1130, "ENTER_RET": 1131,
    "CATCH": 1132, "CATCH_RET": 1133,
    "BUY_POWER": 1134, "BUY_POWER_RET": 1135,
    "APPRAISAL": 1136, "APPRAISAL_RET": 1137,
}

# 背包 goods
GOODS = {
    "GET_INFO": 1024, "REQUEST_ALL": 1067, "ALL_INFO": 1033,
    "CREATE_ITEM": 1036, "DEL_ITEM": 1035, "SET_ITEM": 1039, "NUM_CHANGE": 1070,
}
GOODS_CATEGORY = {1: "backpack", 2: "equipment", 5: "fashion", 6: "treasure"}

# 城池 kingdom
KINGDOM = {
    "RETRIVE_PRODUCT": 30472, "RETRIVE_PRODUCT_RET": 30473,
    "ALL_DATA": 30466, "ALL_DATA_RET": 30467, "RES_DATA": 30474,
}

# 登录 logon
LOGON = {
    "LOGIN_VERIFY": 2313, "SELECT_SERVER": 521, "LOGIN_GAME": 523,
    "RECONNECT": 537, "JOIN_GAME": 266,
    "PING": 36874, "PING_TIME": 36878, "SWITCH_RET": 292,
}

# 官方服务器列表
SERVER_XML_URL = "http://sjsj-client.wanwan4399.com/www_sjsj/resource/cfg/server.xml"
SERVER_CACHE_FILE = DATA_DIR / "servers.json"
SERVER_CACHE_TTL = 6 * 3600
