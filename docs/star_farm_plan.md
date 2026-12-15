# 刷星魂石（副本 160121）worker 端实现开发计划

> 范围：**只做「刷星魂石」这一个功能**（F4 语义），不含天命兽/日常副本等其它刷图。
> 本文档只做调查与方案，不含实现代码。

---

## 0. 调研基础

| 代码库 | 作用 | 结论 |
|---|---|---|
| `/opt/labubu/game/sjsj-client-source` | **真实客户端 AS3 源码**（与原 `sj-source` 逐字节一致，`diff -rq` 0 差异） | 协议字段、进本握手、场景推进、战斗发包的**唯一权威来源** |
| `/opt/labubu/game/sjsj-xiaoxion-client` | 运行中的挂机客户端（SWF hook + Electron） | F4 已验证的**行为语义**（状态机、停止条件、500ms 节拍） |
| `/opt/labubu/game/sjsj-cloud-game` | 目标项目（Rust worker / manage / web） | 协议客户端骨架已具备，**无任何副本·场景·战斗代码** |
| `/opt/labubu/game/sjsj-xiaoxion-client/pk-ai/data/skill_templates.json` | 从游戏配置抽出的技能表（135 武魂 × 技能槽） | 可直接当 worker 的技能 CD/范围/耗蓝数据源（免解 cfg） |
| `sj-server-reverse-notes.md`（历史文档） | 服务端逆向字段笔记 | 与本次源码核对，个别字段含义需修正（见 §2.4） |

---

## 1. 真实客户端「刷星魂」协议链路（源码实证）

### 1.1 副本与准入

- 目标副本 **PassID/Code = 160121**（玄冥谷·争夺元神（下），远航/冒险类），场景 `21710 → 21711 → 21712`。
- 客户端定位：`AdventureModel.getDataById(160121)` / `getTeamListByType(2)` 精确匹配（`hook/StarSoulDungeon.as`）。
- 准入五连检（`RoomControl.checkCanEnter` / `checkTime` / `checkLevelEnough` / `checkGPEnough` + `AdventureData.resetEnabled()`）。
- **次数**：`5376 getPassList → 5377`，布局 `u32 N, N×(i32 passId, i32 finishCount, u32 finishTimeNum)`；
  剩余额度 = `LimitGroupData.maxCnt(+vip/holiday 加成) − Σ finishCount(同 limitGroup 的所有 passId)`（`RoomControl.getAdventuneTime`，`RoomControl.as:1606`）。
- **活力**：`530 onSyncCount`，`i32 type, i32 value, i32 max`，`type==8 → nowVit/maxVit`（`game/CallbackReceiver.as:799`）。
- 配置属性来自 `AdventureData`（XML：`CountLimit/TimeLimit/IsLimitCount/Vit…`）。

### 1.2 进本握手（顺序、字段、错误码，全部源码实证）

```
C 28672 requestCreatRoom:  utf16(passWord="") + i32(roomType=160121) + utf16(roomName="<角色名>的航船")
S 28673 onCreatRoom:       i8 result
      result=0 → i32 sceneID + i32 roomType + utf16 roomName   （客户端置 isInRoom=true）
      result=1 房间类型不存在 / 3 活力不足(1606) / 4 武魂等级不符 …
C 5455 prepareLoad         （无 body）
S 5456 onPrepareLoad       （无 body → 本地开始"加载"）
C 5457 onLoadingResCompleted（无 body，资源加载完后发）
S 5458 onOtherLoadCompleted i8 result（0=成功 → AllCompleted；否则 Loading_Failure）
C 28720 requestStartAdventure（仅房主，无 body）
S 28721 onStartAdventure:  i8 result
      0  成功 → 关加载 UI + （未勾"跳过剧情"则播剧情）+ C 28680 requestChangeReadyState(0)
      2 未到开启时间 / 3 活力不足 / 4 等级·武魂不符 / 5 … / 12 每日次数用完 / 31 阵容不足 / 32 阵容重复
之后服务器推场景数据：5395 initPassData、805 readRoleList(自身 x/y/h/mapID)、791/775 怪物、793 切图等
（→ 阶段 0 抓包确认 28721 之后的准确先后，源码只保证"会来"，不保证顺序）
```

> 参考：`room/Send.as:19,138,153,159`、`room/CallBackReceiver.as:52-82,85,800,807,812`、`control/room/RoomControl.as:1248,1763,1815,1855,1885`。

### 1.3 场景推进（走门 = 本功能的"过图"核心）

| 步骤 | 协议 | 说明（源码实证） |
|---|---|---|
| 门出现 | **S 28724** `i32 transportId` | `map/CallbackReceiver.as:294` → `MapTransportControl.showTransport(id)`：只显示 `id` 匹配的门，`MapGridControl.enableLimitSwitch(id)` 限制只能从该门切图 |
| 走到门 | 本地判定 | 玩家所在网格 cell 的值（≠0/1）即 `transportId`，`MoveAllPlayerControl.checkSwitchMap` 触发 `MAP_SWITCHID_CHANGE`（`MoveAllPlayerControl.as:750`） |
| 请求过图 | **C 5380** `i32 targetMapId` | `MapRequestControl.requestSwitchMap`（GameArea==2 且 mapData.type==2）→ `GAME_SWITCH_INSTANCE` → `map/Send.activeInstanceArea` → `requestNextScene(id)`（`map/Send.as:92,120`） |
| 切图失败 | **S 5587** `i16 reason` | `pass/CallbackReceiver.as:81` 重置 `isSendNextPass`，可重试 |
| 切图成功 | **S 793** `u32 mapId + u32 x + u32 y` | `map/CallbackReceiver.as:310`：更新 `GameData.me.mapID/x/y`、清场景层、`isSendNextPass=false` |
| 退出副本 | **C 5392** `i8`(1) | `map/Send.leaveInstance`（同时发连击数 5403、领奖提醒） |

> **门坐标来自本地地图资源**（不是协议）：`ResManager.parseMap` 解析 zlib 资源，格式为
> `[i32 长度][i32 mapId][i16 width][i16 height][i16 门数][门数×(i16 gridX, i16 gridY, i32 目标mapId)][blocks 位图]`（`sj_code/.../ResManager.as:96-141`）。
> 世界坐标 = `((gridXmin+gridXmax)/2 + 0.5) * mapGridW * 0.5`（`MapTransportControl.setTransportXY`）。
> **⇒ worker 必须离线拿到 21710/21711/21712 的地图资源**（阶段 0）。

### 1.4 战斗发包（字段级）

| 协议 | 方向 | 字段顺序（源码实证） |
|---|---|---|
| **769** Movement | C→S | `i32 x, i32 y, i16 h, i32 speed, i32 speedY, i32 dir, i32 panelDir, i32 actID, u8 flag`（`game/Send.as:64`，参数来自 `MessageControl.sendMeMoveCMD`） |
| **1282** playThrow | C→S | `u32 skillId, i32 x, i32 y, u8 dir, i32 targetX, i32 targetY, i32 posFlag, i32 a, i32 b, i32 c, i32 doubleHit, i32 bulletCount, N×(i32 x,i32 y), u8 WASD×4`（`fight/Send.as:40-110`；type11/12 技能有坐标覆写分支，type16 带子弹列表） |
| **36864** playerAttack（命中候选，服务端复核） | C→S | `i16 targetX, i16 targetY, i16 targetH, u32 skillId, u8 targetPanelDir, i32 doubleHit, i16 hitCount, ≤20×(i32 id, i32 x, i32 y, i32 xRange, i32 yRange, i32 flag, i32 actID), i16 objCount, ≤(20-hitCount)×i32 objId`（`fight/Send.as:129-186`） |
| 1304 flyItemHitAttack | C→S | 子弹命中候选（同族结构） |
| **1320** skillReleaseEndTime | C→S | `i32 uid, i32 absValue, i32 realValue`（蓄力技能结算；调用点在源码中未见，需抓包确认是否必发） |
| S→C 791/775 怪物列表、781 怪移动、784 离场、795 强制拉正(`u32 id,i16 x,y,h,speed,speedY`)、805 角色列表、1281/1292 属性、**36865** 攻击结果(伤害/finalHP)、36866 怪打人 | S→C | 解析器清单见 §5.2 |

> 修正历史笔记：36864 的前 3 个 short 是**目标**位置（`sendSkillHitTestNowMsg` push 的是 `target.x/y/h`），候选条目是 `[id,x,y,h,xRange,yRange,actID]`，但发送时**跳过 h**、在 actID 前插一个 pass 特判 flag。

### 1.5 结算与领奖（评价/翻牌在协议层可完全替代）

```
S 5387 passResult: i8 result(0=失败) + REWARD_DATA（通关即弹结算）
S 5451 onAdventureFinish: i8 + 5×i32 + 4×u32 + N×(i32 playerId, 7×i32 经验) + u32 + i8   （评价数据，客户端 UI 用）
C 5388 sendPassReward(u32 index)   ← 倒计时到点客户端自动发 index=0（第一张免费牌），等价于"翻第一张"
C 5398 sendGetPassReward()         ← 关闭奖励面板/确认时发（领奖收尾）
C 5392 leaveInstance(1)            ← 退出（hook 的 tmLeave）
```
> 评价面板的快进/点牌/确定都是**纯客户端 UI**；worker 只需按上述 3 个包即可拿到奖励并退出。

### 1.6 状态与资源

| 用途 | 协议 |
|---|---|
| 读 7 色星魂碎片 | **C 1054 → S 1055**：`i32 resolveTimes, i32 N, N×(i32 itemId, i32 count)` → 写入 `g_orbmentList`，**碎片 id = 颜色×1000**（地1000…冰7000），上限 9999 |
| 活力 | S 530 type=8 |
| 吃活力果 | **C 1031** `i16 index[, i32 n, n×(i32 x,i32 y)]`（活力果 **itemId 12037**，`prop_items.json` 已有；index 来自背包 `1067→1068`） |
| 背包 | C 1067 → S 1068（worker 已实现） |
| 死亡 | S 5394 `i16 flag(1=已复活过)` → 有复活币则 **C 5381 sendSSos(i32 bagIndex)**（道具 subtype 14023）或 C 5407 VIP 复活 |

### 1.7 剧情与 5459（可跳过，但要留意）

- 剧情（`NewStoryModule`）**纯客户端**：只由 `CacheData.catchLookBattleStory==0` 决定是否播；hook 的 `tmUncheckStory()` 把它置 1 → **不播剧情**。worker 直接等价于"跳过剧情"，无对应发包。
- 唯一与剧情相关的发包：剧情步骤 `special` 含 **`AIOpen`** 时客户端发 **C 5459 requestAIStart**（`NewStoryCondition.as:62`），服务器以 **S 807 synAI `i32 monsterId + i8 aiState`** 回同步怪物 AI 状态；`PassControl/RoomControl` 在特定场景也会发 5459。
  **假设待验证**：5459 可能让该场景进入"AI 托管演出"（服务器自动打）。阶段 0 抓包验证：若 160121 的 AIOpen 步骤确实自动清怪，可大幅降低战斗机器人难度。

---

## 2. 运行客户端（hook F4）行为语义 —— worker 必须 1:1 复刻

状态机（`TianMingFarm.as`，500ms tick）：

```
TM_PREP(校验) → TM_SELECT(跳过剧情) → TM_ENTER(建房+进本, 8s, 连续2次失败停)
  → TM_LOADING(45s) → TM_FIGHT(300s, FarmFight 50ms 驱动) → TM_EVALUATE(12s)
  → TM_REWARD(15s, 翻第一张+确定) → TM_EXIT(6s, leaveInstance) → 回 PREP
```

停止条件（必须全部实现）：

1. 找不到 160121 或准入五连检任一不过 → **停**（不回退其它副本）
2. 活力 < `ad.vit`：`use_fruit=false` → 停；否则吃活力果（**最多 3 次、8s 间隔**）仍不足 → 停
3. 达到 `count`（0=无限）→ 停
4. **7 色碎片全部 9999** → 停
5. **死亡且无复活币** → 退出后停（有币则复活继续）
6. 连续 2 次进本失败 / 退出超时 / 战斗 300s 超时 → 停（星魂不跳本）
7. `max_duration` 兜底到期 → 停

战斗行为（`FarmFight.as`，未注册武魂走通用策略）：选最近目标 → 技能就绪就放（I 蓄力 / L / U）→ CD 期走位 → **优先走向 28724 给的传送门** → 793 切图时清状态。

---

## 3. worker 现状与差距

| 项 | 现状 |
|---|---|
| 已有 | `proto/codec.rs`（混淆/分包/SPT_SNAPSHOT）、`proto/client.rs`（`on/wait_for/last_packet`）、`proto/commands.rs`（命令构造）、`game/{auth,inventory,soulcatch,quiz,kingdom_auto}`、`data/prop_items.json` |
| 已注册 action | `login / inventory_refresh / soulcatch / quiz / kingdom_auto`（`worker/src/executor.rs:149`） |
| **缺口** | ① 无 room/pass/map/fight 协议；② 无场景状态机与寻路；③ 无战斗循环；④ 无地图/技能静态数据；⑤ 无长循环任务的停止与进度语义（`kingdom_auto` 可作范本） |
| 接入点 | `worker/src/executor.rs` match、`manage/src/common.rs::all_actions()`、`web/src/main.rs` 路由 + `assets/templates/*` |
| 超时机制 | `TASK_TIMEOUT_SEC=900`，但 `running` 的 progress 会刷新 `updated_at` → 只要持续回进度就不会被误判 |

---

## 4. 目标设计

### 4.1 任务契约

```
action : "star_farm"
params : {
  "max_rounds": 0,          // 完成轮数上限，0=无限（对应面板"刷副本次数"）
  "use_fruit": true,        // 活力不足时吃活力果
  "stop_at_stone_cap": true,// 7 色碎片全 9999 时停止
  "max_duration": 0,        // 秒，0=无限
  "round_timeout": 300,     // 单轮战斗超时秒
  "combat_mode": "auto"     // auto（战斗机器人）| dry（只进本/退出，阶段2用）
}
result  : { "rounds": n, "stones": [7 色数量], "remain_counts": n,
            "last_pass_id": 160121, "stopped_reason": "...", "elapsed_sec": n }
progress: 每轮 + 每 60s 心跳 "[星魂石] 第N轮 | 碎片 地a 水b … | 活力 x/y"
```

### 4.2 模块划分（全部对齐现有风格）

```
worker/src/proto/commands.rs   追加 cmd 常量与构造器：
                               room_create(28672)/prepare_load(5455)/loading_done(5457)/
                               start_adventure(28720)/ready_state(28680)/
                               next_scene(5380)/leave_instance(5392)/pass_list(5376)/
                               pass_reward(5388)/get_pass_reward(5398)/revive(5381)/
                               orbment_bag(1054)/use_renew(1031)/movement(769)/
                               play_throw(1282)/player_attack(36864)
worker/src/proto/reader.rs     （新）公共小端读取器（utf/i8/i16/i32/u32/bool/skip），
                               去重 inventory.rs / kingdom_auto.rs 内的私有 R
worker/src/proto/parse.rs      （新）S→C 解析器 + 单测（hex 金样本）
                               28673/5456/5458/28721/5377/5395/805/791/775/781/784/795/
                               793/28724/5387/5451/5394/5587/1055/530/1281/1292/36865/807
worker/src/game/mapdata.rs     （新）解析地图资源（zlib + §1.3 格式）→ 可走网格 + 门坐标 + 寻路(A*)
worker/src/game/dungeon.rs     （新）进本→加载→开始→过图→结算→退出 的纯流程状态机
worker/src/game/combat.rs      （新）场景世界（自身/怪物坐标）+ 移动/施法/命中 + 走门
worker/src/game/star_farm.rs   （新）外层循环：PREP/活力果/轮数/停止条件/进度
worker/src/game/mod.rs         注册新模块
worker/src/executor.rs         match 加 "star_farm"（照 do_kingdom 写法）
manage/src/common.rs           all_actions() 加 "star_farm"
web/src/main.rs                POST /api/accounts/{id}/star/farm（照 api_kingdom_auto 校验）
web/assets/templates/star.html + base.html 导航 + console.html 快捷按钮/ACTION_LABEL
data/skill_templates.json      从 pk-ai 复制（技能 CD/范围/耗蓝）
data/maps/21710|21711|21712.* 地图资源（阶段 0 产出）
```

### 4.3 单轮状态机

```
PREP     5376→5377 查次数；530 查活力；1054→1055 读碎片；不满足→按 §2 停止或吃果
ENTER    28672 →28673(0) →5455 →5456 →5457 →5458(0) →28720 →28721(0)
         失败按错误码分类（12=次数用完→停；3=活力→回 PREP；4=等级→停）
LOAD     等 793/805 到位 + 5395 initPassData（阶段 0 确认顺序），45s 超时
FIGHT    combat 循环：怪物(791/775/781/784/36865) → 移动(769) → 施法(1282+36864)
         收 28724 → 走门 → 发 5380 → 收 793 重置场景状态
         300s 超时 / 5394 无币 → 按 §2 处理
SETTLE   收 5387(≠0) → 发 5388(0) → 发 5398
EXIT     发 5392(1) → 回 PREP（轮数+1，回传进度）
```

---

## 5. 分阶段开发计划

### P0 · 数据与抓包（前置，约 1 天）

**步骤**
1. 抓一轮真实 F4 双向流量作"金样本"：
   - S→C：用现成 `hook/farm/NetCapture.as`（`mytNetcapToggle()`），热点协议扩到 `5377/5387/5451/28724/793/1055/530/791/781/36865/5395/28721`；
   - C→S：给 `SendData.sendGameData`（或 `NetGameControl.realSendGameData`）加同款打点；不可行则在 worker 侧起本地 TCP 代理（复用 `codec` 解密）录真实客户端出包。
2. 拿地图资源：从游戏资源代理/客户端缓存取 zlib 地图包，按 §1.3 格式解析，导出 `data/maps/2171{0,1,2}.json`（门 grid/坐标 + 可走网格）。
3. 技能表：复制 `sjsj-xiaoxion-client/pk-ai/data/skill_templates.json` → `data/`。
4. 验证两个未知数：① **28724 的 id 是否 == 5380 的参数（目标 mapId）**；② **5459 AIOpen 是否让服务器自动清怪**；③ 28721 之后场景数据的实际顺序。

**验收**：`docs/star_farm-protocol.md`（字段级实测）+ 3 份地图 json + hex fixture 若干。

### P1 · 协议基础（约 1 天）
`reader.rs` / `parse.rs` / `commands.rs` 全部补齐，**每个解析器配单测**（用 P0 hex 当 fixture）。
**验收**：`cargo test` 全绿，能离线回放金样本。

### P2 · 进出本链路（不打怪，约 1–2 天）
`dungeon.rs` 实现 §4.3 的 PREP→ENTER→LOAD→（跳过战斗）→SETTLE→EXIT。
**验收**：单账号跑 3 轮 `combat_mode=dry`：房间/加载/开始/退出全部成功、`5377` 次数正确扣减、不掉线、`1055` 碎片数有变化或至少流程闭环。
> 这一步最快暴露进本握手的未知点，必须先于战斗。

### P3 · 战斗机器人（约 2–4 天，风险最高）
`combat.rs`：
1. 场景世界：`HashMap<id,{x,y,hp,maxhp,classID}>` + 自身坐标（805/795）+ MP/属性（1281/1292）。
2. 移动：单轴优先分步发 769（对齐客户端 `goTo` 只按一根轴，避免斜向卡墙），speed 取抓包值。
3. 输出：就绪技能 → 1282 + 36864（候选 ≤20，字段按 §1.4）；子弹技能补 1304。
4. 走门：28724 → A* 到门坐标 → 5380 → 793 重置。
5. 死亡：5394 → 有复活币(14023) 发 5381，否则按 §2 停。
6. 先做"最近怪 + 就绪技能 + 走门"最小策略；武魂专属策略（`SoulCombatRegistry` 那套）后置。

**验收**：单账号 1 轮真通关，`36865` 有伤害、怪物死亡、能过 3 张图、能进结算。

### P4 · 外层循环（约 1 天）
`star_farm.rs`：§4.1 契约 + §2 全部停止条件 + 进度回调（每轮/60s 心跳，保证不被判 900s 超时）。
**验收**：`max_rounds=3` 稳定跑完；人为断活力/断次数能按语义停并给出 `stopped_reason`。

### P5 · 平台接入（约 0.5–1 天）
manage 白名单、web 路由与页面（7 色碎片卡片 + 参数表单 + 日志轮询）、导航与快捷按钮。

### P6 · 灰度与回归（约 1 天）
单账号跑 1 天看碎片增速/掉线率/被拉正次数 → 小批量放开 → 每次改动跑 hex 回放单测。

**合计约 7–10 天**（P3 是唯一可能大幅膨胀的部分）。

---

## 6. 风险与对策

| 风险 | 影响 | 对策 |
|---|---|---|
| **服务端移动/命中校验强度未知**（速度、距离、命中率是否复核） | 发了包不掉血、被 795 反复拉正 | P0 抓包对照真实客户端的 769 节奏与 36864 字段；先"贴脸原地输出"兜底；必要时回放真实参数 |
| **过图位置校验**（5380 是否校验站位/网格） | 卡在第一张图 | P0 验证 28724 id==5380 参数；走门必须真走到门坐标（有地图数据） |
| **AIOpen / 剧情推进条件** | 第二张图清不了怪 | P0 验证 5459；若需剧情触发，按 `StoryId=160121` 步骤表补发 5459 |
| 地图资源拿不到 | 无法走门 | 备选：本地 TCP 代理抓客户端加载的地图包；或从游戏 www 静态资源直接下载 |
| 技能 CD/耗蓝数据缺失 | 施法被拒 | 用 `skill_templates.json`；缺失时退化为普攻/不放该技能 |
| 副本次数/限次组误判 | 误以为还能刷 | 一律以 `5377` 实际返回 + `28721` 错误码 12 为准 |
| 同账号并发任务 | 会话冲突 | 沿用 `Executor.sessions` 单会话，靠 manage 绑定串行 |
| 900s 任务超时 | 长循环被判失败 | 每轮 + 每 60s 必发 progress（已有机制） |

---

## 7. 测试清单

1. `proto/parse` 单测：每个 S→C 解析器 + 金样本回放。
2. P2 dry-run：进→出 3 轮，核对 `5377` 次数与 `5392` 退出。
3. P3 单轮真打：与客户端 F4 日志逐段对照（进本/切图/结算时间点）。
4. 停止条件逐条注入测试：次数耗尽、活力为 0、碎片 9999、死亡无币、连续进本失败、`max_rounds`。
5. 断线重连/心跳：长跑 1 天观察掉线率。

---

## 8. 当前实现进度（2026-12-14，仅实现未运行）

### 已完成：协议层 + P2 dry-run + 三端接入

| 文件 | 内容 |
|---|---|
| `worker/src/proto/reader.rs`（新） | 公共小端读取器，15 用例全过 |
| `worker/src/proto/parse.rs`（新） | 源码可确定解析器（28673/5458/28721/5377/5387/5394/5587/807/793/28724/530/1055/5451）+ 单测 |
| `worker/src/proto/commands.rs` | 33 协议号 + 14 构造器（28672/5455/5457/28720/28680/5376/5388/5398/5381/5380/5392/1031/1054/5459/769/1282/36864） |
| `worker/src/game/star_farm.rs`（新） | 外层循环：PREP(次数/碎片/活力+吃果3次) → ENTER 完整握手 → LOAD(等 5395/805/793) → dry EXIT(5392)；停止条件 6 条；进度回调 |
| `worker/src/game/mod.rs` / `executor.rs` | 注册 `star_farm`，`match` 加 `"star_farm"`（`do_star_farm`） |
| `manage/src/common.rs` | `all_actions()` 加 `"star_farm"` |
| `web/src/main.rs` + `templates/star.html` + `base.html` | `/star` 页面、`POST /api/accounts/{id}/star/farm`（参数校验）、导航「星魂石」 |

### 已知限制（明确，不静默）
- `combat_mode=auto` 返回明确失败「战斗模式未实现：需抓包金样本」，不会空跑。
- 场景/战斗解析器（805/791/775/781/784/795/1281/1292/36865/36866/5395）与走门（28724→5380）依赖抓包，未实现。
- 单测仅 1 个失败 `codec::tests::snapshot_split`，属改动前已存在的 `codec.rs` 问题，与本功能无关。

### 构建
`cargo build`（worker/manage/web 三 crate）全部通过。
