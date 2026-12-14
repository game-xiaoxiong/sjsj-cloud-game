# 神将世界云控 · Rust 三服务

纯 Rust 实现的三服务云控平台，互相零代码依赖，全部通过 **HTTP API + WebSocket 长连接**对接。

```
┌──────────────┐  HTTP API（JWT 鉴权）   ┌──────────────┐
│   sjsj-web   │ ──────────────────────▶│ sjsj-manage  │
│  管理平台UI   │                        │  任务调度/用户 │
└──────────────┘                        └──────┬───────┘
                                               │ WebSocket 长连接
                                               │ (worker_token 认证)
                                        ┌──────▼───────┐
                                        │ sjsj-worker  │
                                        │ 游戏协议客户端 │──▶ 4399 游戏服
                                        └──────────────┘
```

## 三个独立项目

| 项目 | 职责 | 依赖 | 对接 |
|---|---|---|---|
| `manage/` | 总控：任务 CRUD/调度、平台用户(JWT)、执行者 WS 接入、SQLite | 无 | web→HTTP；worker→WS |
| `worker/` | 执行者：游戏协议栈（登录/魂器/答题/背包/城池）、任务执行 | 无 | manage→WS + HTTP |
| `web/` | 管理平台：三栏控制台页面、API 转发 | 无 | manage→HTTP |

**运行时共享**（非代码依赖，按部署约定放置）：
- `data/jwt_secret` — web 与 manage 共享（web 只读，验证平台用户 JWT）
- `data/worker_token` — worker 与 manage 共享（WS 注册认证）
- `data/servers.json` / `catch_souls.json` — 静态数据缓存（worker/web 各自读取）
- manage 独占写 `data/sjsj_cloud.db`；web 全部经 manage API 读数据，不碰数据库

## 构建

```bash
export PATH="/opt/path/rust/cargo/bin:$PATH"
cd manage && cargo build --release   # → target/release/sjsj-manage
cd worker  && cargo build --release   # → target/release/sjsj-worker
cd web     && cargo build --release   # → target/release/sjsj-web
```

模板与静态资源全部 `include_str!` 内嵌，部署只需一个二进制 + data 目录。

## 部署（云上双机）

| 机器 | 运行 | 环境 |
|---|---|---|
| A（轻量） | `sjsj-manage` + `sjsj-web` | `SJSJ_MASTER_HOST=0.0.0.0`（内网）；`SJSJ_DATA_DIR` 指向共享 data |
| B | `sjsj-worker` | `SJSJ_MANAGE_BASE=http://<A内网IP>:8800`；`SJSJ_DATA_DIR` 指向本地 data（含密钥/题库） |

worker 与 manage 之间走 WS（`data/worker_token` 两边一致）；远程部署须置于 TLS 反代之后。

## 端口

- manage: 8800（HTTP + WS /ws）
- web: 8765
- worker 本机管理页: 8766（仅 127.0.0.1）

## 数据流

1. web 登录 → manage `/api/auth/login` → JWT 存 cookie
2. web 提交任务 → manage `/api/tasks` → 调度器按账号绑定/最少账号选执行者 → WS 推送
3. worker 执行（游戏协议）→ WS 回传 `task_update`（running/done/failed + 进度 message）
4. web 页面/JS 每 3s 轮询任务状态刷新进度
