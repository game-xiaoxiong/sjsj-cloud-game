# sjsj-worker 执行者（连总控 WS + 跑游戏协议任务，本机管理页 :8766）
# 构建：docker build -t sjsj-worker .
# 运行：docker run -p 8766:8766 -v sjsj-data:/data \
#       -e SJSJ_MANAGE_BASE=http://manage:8800 sjsj-worker

# ---- 构建阶段 ----
FROM rust:1-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
RUN mkdir -p src && echo 'fn main() {}' > src/main.rs \
    && cargo build --release && rm -rf src
COPY src ./src
# worker_ui.html 由 include_str! 编译期内嵌
COPY assets ./assets
RUN touch src/main.rs && cargo build --release

# ---- 运行阶段 ----
FROM debian:bookworm-slim
ENV SJSJ_DATA_DIR=/data \
    SJSJ_MANAGE_BASE=http://manage:8800 \
    SJSJ_WORKER_UI_HOST=0.0.0.0 \
    SJSJ_WORKER_UI_PORT=8766 \
    RUST_LOG=info
COPY --from=build /src/target/release/sjsj-worker /usr/local/bin/sjsj-worker
VOLUME /data
EXPOSE 8766
ENTRYPOINT ["sjsj-worker"]
