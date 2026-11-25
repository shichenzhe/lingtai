# M49(spec §4):lingtai 应用镜像(builder + 运行层两段)
FROM rust:1.85-slim AS build
WORKDIR /app
# 国内源加速(沿 environments/pg17-all Dockerfile USTC 先例;可按环境删)
RUN mkdir -p /usr/local/cargo/registry
COPY . .
RUN --mount=type=cache,target=/app/target cargo build --release && \
    cp target/release/lingtai /lingtai

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
    libssl3 ca-certificates && rm -rf /var/lib/apt/lists/*
COPY --from=build /lingtai /usr/local/bin/lingtai
EXPOSE 8420
ENTRYPOINT ["lingtai"]
