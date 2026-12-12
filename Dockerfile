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

# ---- PG 客户端级：取 PG17 的 pg_dump / pg_restore 与配套 libpq。PG 形态的
# 快照是 pg_dump -Fc 子进程——bookworm 自带的 Debian 客户端是 15，拒转储
# PG17 服务端。只拷三个文件（直装 postgresql-client 会连带 perl 等一串包）。
# 大版本须不低于服务端：服务端升到 17 以上时同步改这里，或设 PG_DUMP_BIN。
FROM postgres:17-bookworm AS pgclient
RUN mkdir -p /opt/pgbin /opt/pglib \
    && cp /usr/lib/postgresql/17/bin/pg_dump /usr/lib/postgresql/17/bin/pg_restore /opt/pgbin/ \
    && cp -L /usr/lib/*/libpq.so.5 /opt/pglib/

# ---- 运行级：debian-slim（有 shell 便于容器内排查；CA 证书束供 https
# 出站——webhook 投递 / LDAP / OAuth）；非 root（uid 1000）业界安全惯例。
# ca-certificates 之后的包是 pg_dump 17 的动态依赖（libpq 随上一级拷入）。
FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates \
        libssl3 libgssapi-krb5-2 libldap-2.5-0 liblz4-1 libzstd1 \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 1000 --create-home lingtai
COPY --from=pgclient /opt/pgbin/pg_dump /opt/pgbin/pg_restore /usr/local/bin/
COPY --from=pgclient /opt/pglib/libpq.so.5 /usr/local/lib/
# ldconfig 把 /usr/local/lib 的 libpq 登记进加载器缓存（pg_dump 按 SONAME 找它）
RUN ldconfig
COPY --from=build /src/target/release/lingtai /usr/local/bin/lingtai
USER lingtai
WORKDIR /home/lingtai
EXPOSE 8420
ENTRYPOINT ["/usr/local/bin/lingtai"]
CMD ["serve"]
