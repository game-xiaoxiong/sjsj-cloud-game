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
| `manage/` | 管理界面、HTTP API、任务调度、平台账号、执行者 WebSocket 接入、SQLite |
| `worker/` | 游戏协议客户端和任务执行 |

`web/assets/` 存放由 manage 编译时嵌入的页面模板、CSS 和 JS，不需要单独启动 web 服务。

## 运行时数据

- `data/jwt_secret` — manage 用于签发和验证平台用户 JWT
- `data/worker_token` — worker 与 manage 的 WebSocket 注册认证令牌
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
| B | `sjsj-worker` | `SJSJ_MANAGE_BASE=http://<A内网IP>:8800`；`SJSJ_DATA_DIR` 指向本地 data（含密钥/题库） |

管理界面、API 和 worker WebSocket 共用 `8800` 端口。远程部署应置于 TLS 反向代理之后。
