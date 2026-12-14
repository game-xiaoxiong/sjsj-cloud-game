# sjsj-web 管理平台（三栏 UI :8765，数据全部经 manage HTTP API）
# 构建：docker build -t sjsj-web .
# 运行：docker run -p 8765:8765 -v sjsj-data:/data:ro \
#       -e SJSJ_MASTER_HOST=manage sjsj-web

# ---- 构建阶段（模板/静态资源 include_str! 内嵌，运行期零文件依赖）----
FROM rust:1-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
RUN mkdir -p src && echo 'fn main() {}' > src/main.rs \
    && cargo build --release && rm -rf src
COPY src ./src
COPY assets ./assets
RUN touch src/main.rs && cargo build --release

# ---- 运行阶段 ----
FROM debian:bookworm-slim
ENV SJSJ_DATA_DIR=/data \
    SJSJ_MASTER_HOST=manage \
    SJSJ_MASTER_PORT=8800 \
    SJSJ_WEB_PORT=8765 \
    RUST_LOG=info
COPY --from=build /src/target/release/sjsj-web /usr/local/bin/sjsj-web
VOLUME /data
EXPOSE 8765
ENTRYPOINT ["sjsj-web"]
