FROM pgvector/pgvector:pg17

# PG17 三合一：vector（基镜像自带）+ AGE（源码编译）+ pg_search（ParadeDB deb）
# 引导环境：DockerHub 不可达 → 宿主下载产物 COPY 进来（build/ 目录）
# debian apt 源换 USTC（原源慢超时）；flex/bison 为 AGE 词法生成器硬依赖
RUN sed -i 's|deb.debian.org|mirrors.ustc.edu.cn|g' /etc/apt/sources.list.d/debian.sources 2>/dev/null \
    ; sed -i 's|deb.debian.org|mirrors.ustc.edu.cn|g' /etc/apt/sources.list 2>/dev/null \
    ; apt-get update \
    && apt-get install -y --no-install-recommends build-essential postgresql-server-dev-17 flex bison \
    && rm -rf /var/lib/apt/lists/*

# Apache AGE PG17 线 v1.7.0-rc0（源码 make install）
COPY build/age-PG17-v1.7.0-rc0 /age-src
RUN cd /age-src && make -j2 && make install && rm -rf /age-src

# ParadeDB pg_search 0.27.0（官方 deb，bookworm/arm64；依赖不足时 apt -f 补）
COPY build/pg-search.deb /tmp/pg-search.deb
RUN dpkg -i /tmp/pg-search.deb; apt-get update && apt-get -f install -y && dpkg -i /tmp/pg-search.deb && rm -f /tmp/pg-search.deb
