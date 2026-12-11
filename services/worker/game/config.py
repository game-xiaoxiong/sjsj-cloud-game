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
    "SET_PROD": 30470, "SET_PROD_RET": 30471,
    "ALL_DATA": 30466, "ALL_DATA_RET": 30467, "RES_DATA": 30474,
    "LEVEL_UP": 30468, "LEVEL_UP_RET": 30469,
}

# 异兽营孵蛋 animalCamp
ANIMAL_CAMP = {
    "BAG_ALL": 1180, "BAG_ALL_RET": 1181,
    "SET_PROD": 30600, "SET_PROD_RET": 30601,
    "RETRIVE": 30602, "RETRIVE_RET": 30603,
    "REDUCE_TIME": 30604, "REDUCE_TIME_RET": 30605,
}

# 登录 logon
LOGON = {
    "LOGIN_VERIFY": 2313, "SELECT_SERVER": 521, "LOGIN_GAME": 523,
    "RECONNECT": 537, "JOIN_GAME": 266,
    "PING": 36874, "PING_TIME": 36878, "SWITCH_RET": 292,
}

# 煮酒答题 bonFire（newFunc.bonFire.BonFireSend / BonFireCallback）
BONFIRE = {
    "STATUS": 9002,            # S->C 活动开启状态：status, rewardCount
    "COOK_DRINK_PROGRESS": 9003,  # S->C 品酒进度：progress, rewardStatus, rewardTime
    "COOK_DRINK_REWARD": 9004,    # C->S 领取品酒奖励
    "COOK_DRINK_REWARD_RET": 9005,  # S->C result, rewardCount
    "ANSWER_DATA": 9006,       # C->S 请求题目数据/下一题（无参）
    "ANSWER_DATA_RET": 9007,   # S->C answerStatus,statusEndTime,questionId,selectAnswerIndex,answerIndex,answerReward,questionIndex
    "ANSWER_SELECT": 9008,     # C->S 提交/开启答题：writeInt(param2) + writeInt(param1)
    "QUESTION_ANSWER_RET": 9009,  # S->C result, ?, selectAnswerIndex
    "ANSWER_RANK": 9010,       # C->S 答题排行
    "ANSWER_RANK_RET": 9011,   # S->C
    "TOAST_DATA": 9012,        # C->S 敬酒数据
    "TOAST_DATA_RET": 9013,    # S->C
    "TOAST_REWARD": 9014,      # C->S 领取敬酒奖励
    "TOAST_REWARD_RET": 9015,  # S->C
    "TOAST": 9016,             # C->S 敬酒
    "TOAST_RET": 9017,         # S->C
}
# 煮酒答题状态（answerStatus）
BONFIRE_ANS_ANSWERING = 1   # 正在答题（可提交）
BONFIRE_ANS_WAIT_NEXT = 2   # 已答，等待下一题
BONFIRE_ANS_DONE = 3        # 15 题全部完成

# 官方服务器列表
SERVER_XML_URL = "http://sjsj-client.wanwan4399.com/www_sjsj/resource/cfg/server.xml"
SERVER_CACHE_FILE = DATA_DIR / "servers.json"
SERVER_CACHE_TTL = 6 * 3600
