# lingtai 应用镜像(builder + 运行层两段)——集群栈 environments/cluster/ 用
# 基础镜像钉 rust:1.95-slim:工程 MSRV 声明是 1.91(代码已用 let 链等
# 1.88+ 语法;守卫 declared_msrv_covers_locked_dependencies 另查依赖地板),
# rust:1.85-slim 编译必红
FROM rust:1.95-slim AS build
# 构建依赖:workspace reqwest 走 native-tls → openssl-sys,slim 镜像
# 无 openssl 头文件——pkg-config + libssl-dev 必装
RUN apt-get update && apt-get install -y --no-install-recommends \
    pkg-config libssl-dev && rm -rf /var/lib/apt/lists/*
WORKDIR /app
COPY . .
# 不用 BuildKit 专用语法(RUN --mount 缓存挂载):参考开发机的 docker CLI
# 不带 buildx 组件——与根 Dockerfile「不做依赖分层缓存」同口径
RUN cargo build --release && cp target/release/lingtai /lingtai

FROM debian:trixie-slim
# 运行层对齐 build 阶段基(bullseye/bookworm 的 glibc 2.36 载不动 trixie
# 编出的 GLIBC_2.39+ 符号;trixie 的 openssl 运行包名 = libssl3t64)。
# compose 的 api 健康检查用 bash 的 /dev/tcp 探针——bash 随 debian 基础
# 镜像自带,无须另装
RUN apt-get update && apt-get install -y --no-install-recommends \
    libssl3t64 ca-certificates && rm -rf /var/lib/apt/lists/*
COPY --from=build /lingtai /usr/local/bin/lingtai
EXPOSE 8420
ENTRYPOINT ["lingtai"]
# compose 不写 command:零参启动即 serve,显式加载挂载进来的共享配置
# (serve 无配置路径环境变量,缺省退回 sqlite;无 CMD 时起的是裸 lingtai)
CMD ["serve", "--config", "/app/config.toml"]
