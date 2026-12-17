# 神将世界云控 · Rust 服务

管理界面、任务 API 和 worker 接入由同一个 manage 服务提供；worker 通过 **WebSocket 长连接**接入。

```
┌───────────────────────────────┐       ┌───────────────┐
│ sjsj-manage                   │◀──────│ sjsj-worker   │
│ UI + HTTP API + 调度 + WS     │       │ 游戏协议客户端 │──▶ 4399 游戏服
└───────────────────────────────┘       └───────────────┘
```

## 两个运行服务

| 项目 | 职责 |
|---|---|
| `manage/` | 管理界面、HTTP API、任务调度、平台账号、worker 注册和 SQLite |
| `worker/` | 本机游戏账号管理、游戏协议客户端和任务执行 |

`web/assets/` 存放由 manage 编译时嵌入的页面模板、CSS 和 JS，不需要单独启动 web 服务。

## 运行时数据

- `data/jwt_secret` — manage 用于签发和验证平台用户 JWT
- manage 数据库保存 worker 绑定、worker 账号名称和任务元数据；不保存游戏账号密码
- worker 本地 `data/credentials.json` 保存游戏账号名称、登录名和密码
- worker 本地 `data/worker_config.json` 保存 manage 地址和 worker 专属重连令牌
- `data/servers.json`、`data/catch_souls.json` — 静态配置
- manage 写入 `data/sjsj_cloud.db`

## 构建

```bash
export PATH="/opt/path/rust/cargo/bin:$PATH"
cd manage && cargo build --release   # UI + API + WS → target/release/sjsj-manage
cd worker && cargo build --release   # → target/release/sjsj-worker
```

页面模板和静态资源内嵌在 manage 二进制中。

## 部署

| 机器 | 服务 | 环境 |
|---|---|---|
| A（轻量） | `sjsj-manage` | `SJSJ_MASTER_HOST=0.0.0.0`；`SJSJ_DATA_DIR` 指向 data |
| B | `sjsj-worker` | 在 worker 本机管理页配置 manage 地址；`SJSJ_DATA_DIR` 指向本地 data（含游戏账号/题库） |

管理界面、API 和 worker WebSocket 共用 `8800` 端口。远程部署应置于 TLS 反向代理之后。

## 首次绑定 worker

1. 在 manage 登录一个有效期内的平台账号，在首页生成一次性 worker 注册密钥（10 分钟有效）。
2. 打开 worker 本机管理页 `http://127.0.0.1:8766`，填写 manage 地址和注册密钥，保存后重启 worker。
3. worker 首次连接后自动绑定到生成密钥的平台账号，并保存专属重连令牌。之后重连不再使用注册密钥。
4. 在 worker 本机页添加游戏账号名称、游戏登录名和密码。密码只保存在 worker；manage 同步并显示账号名称。

每个平台账号只能绑定一个 worker，每个 worker 也只能归属一个平台账号。一个 worker 可以管理多个游戏账号。任务控制台仅显示 worker 已同步的账号名称；未绑定 worker 的账号不能提交任务。
