# M103（R4-E1）生产镜像——单二进制哲学的补充交付物。
# 构建级滚动 rust:1-slim-bookworm（Cargo.toml 的 rust-version 是锁定依赖集的
# 地板，由 CLI 守卫测试校验；钉旧版本会随依赖演进断构建）；
# glibc 承诺面在运行时层（bookworm-slim 2.36 ≥ M90 二进制的 2.35 基线）。
# 设计：docs/archive/specs/2026-12-06-lingtai-m103-deploy-ecosystem-design.md §一。
# 取舍注记：不做依赖分层缓存（cargo-chef 类工具）——镜像构建频率低
# （tag 触发），工具链面越薄越可靠，与 release.yml 二进制构建同哲学。

# ---- 构建级 ----
FROM rust:1-slim-bookworm AS build
RUN apt-get update && apt-get install -y --no-install-recommends \
    pkg-config libssl-dev build-essential \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY . .
RUN cargo build --release -p lingtai-cli

# ---- 运行级：debian-slim（有 shell 便于容器内排查；CA 证书束供 https
# 出站——webhook 投递 / LDAP / OAuth）；非 root（uid 1000）业界安全惯例。
FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 1000 --create-home lingtai
COPY --from=build /src/target/release/lingtai /usr/local/bin/lingtai
USER lingtai
WORKDIR /home/lingtai
EXPOSE 8420
ENTRYPOINT ["/usr/local/bin/lingtai"]
CMD ["serve"]
