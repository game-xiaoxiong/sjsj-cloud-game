# sjsj-manage 总控服务（HTTP :8800 + WS /ws）
# 构建：docker build -t sjsj-manage .
# 运行：docker run -p 8800:8800 -v sjsj-data:/data sjsj-manage

# ---- 构建阶段（rusqlite bundled 需要 gcc，用完整 rust 镜像）----
FROM rust:1-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
# 先只编译依赖（利用层缓存，源码变更不触发依赖重编）
RUN mkdir -p src && echo 'fn main() {}' > src/main.rs \
    && cargo build --release && rm -rf src
COPY src ./src
RUN touch src/main.rs && cargo build --release

# ---- 运行阶段（无 OpenSSL 依赖：全链路只走 HTTP + 裸 TCP）----
FROM debian:bookworm-slim
ENV SJSJ_DATA_DIR=/data \
    SJSJ_MASTER_HOST=0.0.0.0 \
    SJSJ_MASTER_PORT=8800 \
    RUST_LOG=info
COPY --from=build /src/target/release/sjsj-manage /usr/local/bin/sjsj-manage
VOLUME /data
EXPOSE 8800
ENTRYPOINT ["sjsj-manage"]
