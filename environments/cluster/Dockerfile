# M49(spec §4):lingtai 应用镜像(builder + 运行层两段)
# 基础镜像对齐宿主工具链(1.95,当前 Cargo.lock 解析版本):锁定依赖
# 集 rustc 地板最高 notify-types 2.3.1 → 1.91,rust:1.85-slim 编译必红
# (终审 Important-1 实跑发现的第二阻塞,与 openssl 依赖同修)
FROM rust:1.95-slim AS build
# 构建依赖:workspace reqwest 走 native-tls → openssl-sys,slim 镜像
# 无 openssl 头文件——pkg-config + libssl-dev 必装(终审 Important-1)
RUN apt-get update && apt-get install -y --no-install-recommends \
    pkg-config libssl-dev && rm -rf /var/lib/apt/lists/*
WORKDIR /app
COPY . .
RUN --mount=type=cache,target=/app/target cargo build --release && \
    cp target/release/lingtai /lingtai

FROM debian:trixie-slim
# 运行层对齐 build 阶段基(bullseye/bookworm 的 glibc 2.36 载不动 trixie
# 编出的 GLIBC_2.39+ 符号;trixie 的 openssl 运行包名 = libssl3t64)
RUN apt-get update && apt-get install -y --no-install-recommends \
    libssl3t64 ca-certificates && rm -rf /var/lib/apt/lists/*
COPY --from=build /lingtai /usr/local/bin/lingtai
EXPOSE 8420
ENTRYPOINT ["lingtai"]
