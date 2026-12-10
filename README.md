# sjsj-cloud-game

《神将世界》Web 管理端：**Python 纯网络客户端**（不跑 Flash、不播动画），SQLite 本地存储，清新风格 + 移动端自适应。

> 主界面为**任务控制台**（三栏：账号列表 / 功能列表 / 任务日志），纯协议交互、无需页面操作。

## 运行环境（本机已存在，无需重建）

| 组件 | 位置 | 说明 |
|---|---|---|
| Python | conda env `labubu` → `/opt/path/python/labubu/bin/python` (3.15) | 已装 fastapi / uvicorn / jinja2 / aiosqlite / httpx / python-multipart |
| Node | fnm `labubu` 备注 → `/opt/path/node/node-versions/v26.14.0` | 本项目默认**不需要** Node（服务端渲染）；仅未来做 SPA 时用 |

启动（旧版单进程，保留兼容）：
```bash
/opt/path/python/labubu/bin/python /opt/labubu/game/sjsj-cloud-game/run.py
# 浏览器打开 http://localhost:8765
```

## 三服务架构（当前推荐）

原单进程拆成三个独立进程，职责分离：

| 服务 | 端口 | 职责 | 代码 |
|---|---|---|---|
| 总控 Master | **8800** | 任务调度分发、账号 CRUD、WebSocket 执行者管理、独占写主库 | `services/master` |
| 执行者 Worker | **本机 8766**（管理页） | 持有游戏服长连接，执行登录/背包/猎魂协议，结果回传；本机管理页配置 manage/账号/绑定 | `services/worker` |
| Web 管理平台 | **8765** | 页面渲染（只读共享库）、把操作转成任务提交给总控 | `services/web` |

数据流：`Web (HTTP) → 总控 (WS 推送) → 执行者 (游戏服) → 结果回传总控落库 → Web 只读展示`。

```bash
cd /opt/labubu/game/sjsj-cloud-game
PY=/opt/path/python/labubu/bin/python

# 1) 总控（HTTP API + WS /ws，默认 0.0.0.0:8800）
$PY -m services.master.main

# 2) 执行者（主动连总控；默认 ws://127.0.0.1:8800/ws）
$PY -m services.worker.main
# 可指定：SJSJ_EXECUTOR_ID=worker-1、SJSJ_MASTER_HOST/PORT

# 3) Web 管理平台（默认 8765）
$PY -m services.web.main
# 可指定：SJSJ_WEB_PORT、SJSJ_MASTER_HOST/PORT、SJSJ_DATA_DIR
```

多执行者：在另一台机器运行 worker，设置 `SJSJ_MASTER_HOST=<总控IP>` 即可；同一账号的任务会优先路由到已持有其游戏服会话的执行者。

主库 `data/sjsj_cloud.db` 由总控独占写，Web 只读；`tasks` 表记录 `pending → dispatched → running → done/failed` 全流程。执行者断线后总控自动释放账号绑定，任务保持 pending 等待重分发。

## 平台账号 / 执行者绑定 / 游戏密码

- **首屏登录页**：打开 Web（8765）先进入登录页，填**管理服务器地址**（如 `http://127.0.0.1:8800`）+ 平台账号密码；地址存浏览器 `localStorage`，下次自动带出。
  - 内置平台账号：`default / default`，**无过期时间**。
- **JWT + 过期时间**：登录成功由 manage 签 HS256 JWT（含 `exp`），后续 Web → manage 的 HTTP 都带 `Authorization: Bearer`。普通账号默认 7 天；到过期时间后无法使用功能，只能续费（支付功能暂未开发）。
  - `default` 账号可在控制台「用户管理」创建用户、改任意用户的 `expired_at`（`expired_at=0` 表示永不过期）。
  - JWT 密钥用环境变量 `SJSJ_JWT_SECRET` 覆盖（部署多机时 Web/manage/worker 需保持一致）。
- **执行者（电脑）唯一标识**：worker 首次启动自动生成 UUID 写入 `data/worker_id.txt`，注册时上报 manage；控制台「执行者绑定」填该 UUID 即把电脑绑到当前平台账号。
  - worker 本机管理页：`http://127.0.0.1:8766`（端口可用 `SJSJ_WORKER_UI_PORT` 改）。只做三件事：看游戏账号列表（密码仅显示是否设置、可增删改）、绑定平台账号（输入平台账号密码，立即把本机 UUID 绑到该账号，密码不保存）、设置 manage 服务器地址（保存后热切换 WS，无需重启）。
  - 也可设置 `SJSJ_MANAGE_BASE` 环境变量指定 manage 地址；页面改动写入 `data/worker_config.json`（不提交）。
  - 一个执行者 UUID 只能绑一个平台用户；未绑定的执行者不会收到该用户账号的任务。
  - 游戏账号可指定 `executor_id`（添加账号时选择），未指定则 manage 自动挑当前用户绑定的空闲执行者。
  - 总控重启后执行者自动重连并重新申报账号绑定/在线状态，不会丢会话。
- **游戏密码只存执行者本地**：manage 库**不再保存游戏密码**（`accounts` 表已删除 `password` 列）。添加/修改游戏账号时密码经 manage 内存转发给执行者，落到执行者本机 `data/credentials.json`（权限 600）。登录任务由该执行者用本地密码完成 4399 登录。存量密码已迁移到该文件。

## 功能

- **账号管理**：添加/删除/备注/选区服（**无需手动填 host/port**，自动从官方 `server.xml` 拉取生产服务器）；设置密码后登录全自动
- **自动登录**：4399 ptlogin(AES) → check URL → 登录服 2313/521 → 自动获取并缓存 gameserToken；断线自动重登，无需手动填 token
- **验证码**：4399 风控要求时页面显示验证码图片，输入后自动重试
- **魂器捕捉**：godcatch 协议 1128/1130/1132，按 soulId/品质/次数执行，结果记日志
- **背包材料**：1067/join 快照 → **1068** 解析（`readGoodsInfo` 全分支：type 1/2/3/4/5），物品 `t_subType`/数量/格子/类型入库；按官方 cfg.data 模板表自动填**物品名**；已真机验证精确解析 191+ 项
- **图标缓存**：resId → 本地文件，首次加载后不再重复下载（无资源站时生成 SVG 占位）
- **煮酒答题**：bonFire 协议 9006/9008 自动答题 15 题。题库来自官方 `propBonfireAskAward`（`data/bonfire_questions.json`，373 题）；正确答案由服务端 9007 `answerIndex` 实时下发，本地知识库（`data/quiz_answers.json`）随每次判题持续学习——已学过的题按知识库答案作答，未学过的随机兜底，无需 AI/页面交互
- **操作日志**：所有账号操作写入 SQLite `op_logs`

## 协议依据（来自 sj-source 客户端源码逆向）

| 功能 | 命令号 | 说明 |
|---|---|---|
| 发包混淆 | — | 密钥 `shabicaikaigua-tongtongsiquanjia`（`NetGameControl.as:412`），收包明文 |
| 魂器数据 | 1128→1129 | 灵力 power、各 soulId 器灵存量 |
| 进入捕捉 | 1130→1131 | soulId, catchType；result=0 成功 |
| 捕捉 | 1132→1133 | qualityType；result=0 成功，附 spirit_pri |
| 背包列表 | 1067→**1068** | 全量物品，每项 `readUTF specId + readGoodsInfo`；1033 仅格子布局(subType+specId) |
| 游戏服心跳 | 36878 + 36874 | pingTime(无参) + pingStep(4×int32)，每 15s；发空 36874 会被断开 |
| 登录游戏服 | 523→joinGame 266 | 账号 + gameserToken |
| 煮酒答题 | 9006→9007 / 9008→9009 | 请求题目数据；提交/开启答题。9007：answerStatus,statusEndTime,questionId,selectAnswerIndex,answerIndex,answerReward,questionIndex；9008：writeInt(param2)+writeInt(param1)，开启(1,0)、答题(0,selected) |
| 生产服务器列表 | HTTP `server.xml` | `sjsj-client.wanwan4399.com/www_sjsj/resource/cfg/server.xml`，本地缓存 6h，失败用内置兜底 |

线格式：`[uint32 长度][uint16 协议号][业务数据]`，全小端；发送方向业务数据经"减法+异或"滚动混淆（见 `app/protocol/codec.py`）。

## 目录

```
app/
├── config.py          配置/常量/环境标注
├── db.py              SQLite 建表与访问
├── protocol/
│   ├── codec.py       编解码（长度头+混淆+SPT_SNAPSHOT拆包）
│   ├── client.py      异步 TCP 客户端（心跳/回包监听）
│   └── commands.py    各协议包构造器
├── services/
│   ├── auth.py        登录握手
│   ├── soulcatch.py   魂器捕捉
│   ├── inventory.py   背包读取与入库
│   └── icons.py       图标缓存
└── web/
    ├── main.py / routes.py
    ├── templates/      Jinja2 页面
    └── static/         CSS(清新风格) + JS
data/                   SQLite + 图标缓存（运行期生成）
services/               三服务拆分
├── common/             端口/消息协议/动作常量
├── master/             总控：调度器、任务 API、WS 接入、主库
├── worker/             执行者：WS 客户端、会话管理、游戏协议栈
└── web/                Web 管理平台：只读渲染 + 任务提交
```

## 待真机校准项（诚实标注）

1. **图标资源**：客户端图标是 `icon_<resId>` 内嵌 swf，无独立 PNG URL。若你有 4399 图标资源站地址，配置 `config.ICON_BASE_URL` 即可启用真实下载；否则用 SVG 占位。
2. **物品名/图标模板**：协议 1068 不含 name/resId。已从官方 `resource/cfg/cfg.data`（版本 2_379_0_143824）提取 **propItem_object（2311 项）** → `data/prop_items.json`：cfg.data 为 zlib + 索引区（name→offset）+ AMF3 数据区，`_object` 配置头为 `0x0a <U29> 01` + 键值对（提取工具见 `tools/_amf3.py`、`tools/_extract_props.py`）。背包刷新时按 t_subType 自动填 name（已验证：12123→星彩召唤令、12047→初级魂力结晶等）。图标 ResId 形如 `icon_50001`，内嵌 swf 资源，Web 端用 SVG 占位。
3. **背包解析**：`readGoodsInfo` 全分支（type 1/2/3/4/5）已实现并用真机 1068 包验证，多次 `consumed == len(payload)` 精确解析到末尾；type 4（魂球）字段最多，已逐字段对照 `ByteArrayUtils.readGoodsInfo`。
4. **gameserToken 生命周期**：token 为一次性/易失效。已实现：会话被服务器拒（零收包关闭）时自动检测 → 清 token → 重新走完整链路拿新 token（`login_game_server` 校验 + `get_session_with_retry` 重试）。
5. **服务器地址**：自动从官方 `server.xml` 拉取（本地缓存 6 小时，失败用内置兜底），添加账号时只需选区服 1~16，无需填写 host/port。
6. **4399 风控**：频繁登录会触发"账号或密码错误（频繁登录可能触发限制）"，请间隔一段时间后重试；验证码会在页面弹出输入框。已加登录冷却（风控 30min / 普通 1min）防反复触发。
7. **AES 加密**：用系统 `/usr/bin/openssl`（LibreSSL）实现，已与 JS 版字节级验证一致（固定 salt、加 `-A` 去换行）。
8. **发包校验和**：`encode_frame` 的异或校验和初值必须为 **0**（源码 `NetGameControl.as:417` `_loc5_=0`），prev 初值为 1。此 bug 曾导致游戏服静默丢包、无任何响应。
