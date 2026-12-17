#!/usr/bin/env bash
# LingTai M3 验收：存储抽象双后端（Task 5；Ruling R-M3-4/7/10）。
# 三段全绿输出 ALL PASS、退出码 0；任一失败立即退出且信息带段落名。
#   A) sqlite 后端（永远跑）   显式 backend="sqlite" 起 serve → 核心链抽测：
#                             memory add→search 命中→PATCH 编辑→status 批准→
#                             generate 产 AGENTS.md 含条目→快照 lingtai-*.db 存在
#   B) PG 后端（挂 LINGTAI_ACCEPT_PG_DSN） 脚本自建 lingtai_accept_<pid> 独立库
#                             （收尾 WITH (FORCE) DROP，零残留），backend="postgres"
#                             起 serve → 与段 A 完全相同的断言序列 → 快照产物
#                             lingtai-*.dump 非空 → （pg_dump/pg_restore 可用时）
#                             灾备冒烟：pg_dump 产物 restore 进全新库 → 起 serve
#                             → /api/search 命中核心链条目（bm25 通道在恢复库
#                             上工作，M16 追加项 7）。
#                             env 未设 → SKIP(PG) 不 FAIL（R-M3-4：内网开发机未必
#                             有 PG）；pg_dump 不在 PATH → 仅快照/灾备冒烟两断言
#                             SKIP 提示（改断言启动日志有"快照不可用"warn）
#   C) 两后端等价抽检          同输入序列（3 条不同 type 记忆各自 status 流转 +
#                             一次 PATCH 编辑）分别打两库 → GET /api/memories/{id}
#                             响应逐字段 diff 一致（id 与时间戳字段除外——两库各自
#                             生成 ULID/写入时刻，且 PG 微秒/SQLite 纳秒精度差，
#                             T3 已记录）；另比对 scope 列表归一化集合；M91 T8
#                             追加 transcript 通道集合级等价（同输入段序列 POST
#                             /api/transcripts → /api/search transcript_hits 的
#                             session_id 集合两后端一致——集合级，勿引入跨后端
#                             顺序比较，M16 R-M16-3 口径）
# M16（spec §12.12-7，R-M16-2 修订）：段 B 的 PG 目标环境切 pgsearch 容器
#       （PG 服务端带 pg_search + pgvector；**2026-11-24 布局修订**：目标为
#       lingtai-pg17-all @15436——单容器两库矩阵的 pg_search 主路径库
#       lingtai_test），serve 配置不写
#       bm25_backend 键（缺省配置 = 真实缺省 pg_search 主路径——验收的就是
#       缺省行为）；tantivy 逃生舱路径（无 pg_search 的 PG）由 cargo 测试矩阵
#       承载（15436/lingtai_tantivy 库的既有夹具全部显式 bm25_backend="tantivy"，
#       LINGTAI_TEST_PG_DSN 门），本脚本不再覆盖。跨后端 BM25 口径（R-M16-3
#       集合级）：段 A/B 的 search 断言均为命中存在性（grep id），不比较跨后端
#       排序/分数——跨后端 BM25 分数体系不同（pg_search 无字段 boost、jieba
#       分词面有差），逐位可比的只有命中 id 集合；新增断言勿引入跨后端顺序比较。
# 说明：serve 用随机端口（空闲预检 + 冲突换端口重试，沿 accept-m2）；mktemp 数据
#       目录，不触碰 ./data；PG 段用独立 env（与 cargo 测试的 LINGTAI_TEST_PG_DSN
#       区分——验收自建自清独立库，不碰共享测试库）。
# §0 工具链门禁（T-C2，沿 accept-m2）：fmt --check 与 clippy -D warnings 先于
#       功能段跑——风格/静态告警不清零，后面的功能验收没有意义（fails fast）。
set -euo pipefail
cd "$(dirname "$0")/.."
BIN="$PWD/target/debug/lingtai"
WORK=$(mktemp -d)
mkdir -p "$WORK/data-sqlite" "$WORK/data-pg" "$WORK/data-pg-restore"

PG_DSN="${LINGTAI_ACCEPT_PG_DSN:-}"
PG_DB=""
PG_RDB="" # 灾备冒烟的恢复目标库（M16 追加项 7；trap 兜底自清）

SRV_A=""
SRV_B=""
SRV_C=""
cleanup() { # 杀尽子进程并回收，再清 PG 独立库与临时目录（全收，零残留）
  kill ${SRV_A:-} ${SRV_B:-} ${SRV_C:-} 2>/dev/null || true
  wait ${SRV_A:-} ${SRV_B:-} ${SRV_C:-} 2>/dev/null || true
  for db in "$PG_DB" "$PG_RDB"; do
    if [ -n "$db" ]; then
      # M4-A3（M3 终审 Info-4）：trap 清库 best-effort、失败不 FAIL（主收尾
      # 路径已 ON_ERROR_STOP 硬失败兜底），但须带出一行 stderr 提示（含 psql
      # 失败原因，不再静默留残库无信号）
      psql "$PG_DSN" -c "DROP DATABASE IF EXISTS $db WITH (FORCE)" \
        >/dev/null 2>"$WORK/psql-drop.log" \
        || echo "（警告：清理 PG 库 $db 失败（$(tail -1 "$WORK/psql-drop.log" 2>/dev/null)），请手工 DROP）" >&2
    fi
  done
  rm -rf "$WORK"
}
trap cleanup EXIT

echo "== 0) 工具链门禁（fmt --check + clippy -D warnings）=="
cargo fmt --all -- --check \
  || { echo "FAIL(0 工具链门禁): cargo fmt 有未格式化块（跑 cargo fmt --all 后重试）"; exit 1; }
cargo clippy --workspace --all-targets -- -D warnings \
  || { echo "FAIL(0 工具链门禁): clippy 存在告警（清零后重试）"; exit 1; }

# 随机空闲端口（20 次 × 25000-44999 随机探测；连接被拒 rc=7 即空闲）
free_port() {
  local p rc
  for _ in $(seq 20); do
    p=$((RANDOM % 20000 + 25000))
    set +e
    curl -s -o /dev/null --connect-timeout 1 --max-time 2 "http://127.0.0.1:$p/"
    rc=$?
    set -e
    if [ "$rc" -eq 7 ]; then echo "$p"; return 0; fi
  done
  return 1
}

# 轮询 URL 至就绪（$1=URL $2=日志文件；超时打印尾部）。缺省 100 次×0.2s
# （PG 段含建库迁移余量）。
wait_http() {
  local i t=${WAIT_HTTP_TRIES:-100}
  for i in $(seq "$t"); do
    curl -s -o /dev/null --connect-timeout 1 "$1" && return 0
    sleep 0.2
  done
  echo "（$1 $((t / 5))s 内未就绪；日志尾部：）" >&2
  tail -5 "$2" >&2 2>/dev/null || true
  return 1
}

cargo build -q -p lingtai-cli

# ---- 前置探测 ----
# pg_dump 可用性（与 pg.rs snapshot_to 的 PG_DUMP_BIN 口径一致）：缺失只影响
# 段 B 快照/灾备冒烟两断言（SKIP 提示），不影响起库与核心链。pg_restore 同法
# 探测（M16 追加项 7 灾备冒烟依赖；缺失仅该冒烟 SKIP）。
PG_DUMP_OK=0
if command -v "${PG_DUMP_BIN:-pg_dump}" >/dev/null 2>&1; then PG_DUMP_OK=1; fi
if [ "$PG_DUMP_OK" = 0 ]; then
  echo "（提示：pg_dump 不在 PATH——段 B 快照与灾备冒烟断言将 SKIP（两者依赖 pg_dump））"
fi
PG_RESTORE_OK=0
if command -v "${PG_RESTORE_BIN:-pg_restore}" >/dev/null 2>&1; then PG_RESTORE_OK=1; fi
if [ "$PG_RESTORE_OK" = 0 ]; then
  echo "（提示：pg_restore 不在 PATH——段 B 灾备冒烟断言将 SKIP（仅它依赖 pg_restore））"
fi
if [ -n "$PG_DSN" ]; then
  command -v python3 >/dev/null 2>&1 \
    || { echo "FAIL(准备): LINGTAI_ACCEPT_PG_DSN 已设但缺 python3（段 C 逐字段 diff 依赖）"; exit 1; }
  if ! command -v psql >/dev/null 2>&1; then
    # 宿主无 psql：DSN 指向本机缺省容器布局（lingtai-pg17-all @15436）时自动落
    # 容器垫片（批 15b 实证方案固化，垫片目录随 WORK 收尾自清）。DSN 重写必须在
    # 垫片内部做——serve 与 psql 共用同一宿主视角 DSN，不能改环境变量本身。
    # pg_dump/pg_restore 不垫：快照/灾备冒烟两断言按脚本设计 SKIP 不 FAIL。
    case "$PG_DSN" in
      *127.0.0.1:15436/*)
        if command -v docker >/dev/null 2>&1; then
          mkdir -p "$WORK/accept-bin"
          cat > "$WORK/accept-bin/psql" <<EOS
#!/usr/bin/env bash
args=()
for a in "\$@"; do
  args+=("\${a//127.0.0.1:15436/localhost:5432}")
done
exec docker --context ${LINGTAI_ACCEPT_DOCKER_CTX:-colima-dev} exec -i ${LINGTAI_ACCEPT_PG_CONTAINER:-lingtai-pg17-all} psql "\${args[@]}"
EOS
          chmod +x "$WORK/accept-bin/psql"
          PATH="$WORK/accept-bin:$PATH"; export PATH
          echo "（提示：宿主无 psql——已自动落容器垫片（docker exec ${LINGTAI_ACCEPT_PG_CONTAINER:-lingtai-pg17-all}，DSN 进容器前重写 15436→5432））"
        else
          echo "FAIL(准备): LINGTAI_ACCEPT_PG_DSN 已设但缺 psql 且无 docker 可落容器垫片（段 B 自建/自清独立库依赖）"; exit 1
        fi ;;
      *)
        echo "FAIL(准备): LINGTAI_ACCEPT_PG_DSN 已设但缺 psql（DSN 非缺省容器布局 127.0.0.1:15436，无法自动垫片）"; exit 1 ;;
    esac
  fi
  case "$PG_DSN" in
    *"://"*) ;;
    *) echo "FAIL(准备): LINGTAI_ACCEPT_PG_DSN 需 URL 形 DSN（postgres://user:pass@host:port/db）"; exit 1 ;;
  esac
  echo "（PG 段启用：独立库 + 段 C 等价抽检）"
else
  echo "SKIP(PG): LINGTAI_ACCEPT_PG_DSN 未设——段 B 与段 C 跳过，仅段 A（sqlite）验收（R-M3-4：不 FAIL）"
fi

# 随机端口起 serve（冲突换端口，至多 3 次）；成功置 LAST_SRV/LAST_URL/LAST_LOG。
# serve 以 -l info 起：能力日志行（M3-4）在此级别才可见，就绪后断言其内容，
# 确认段 B 打的真是 PG（防配置写错静默落回 sqlite 之外的库型）。
# $1=配置模板（__PORT__ 占位） $2=配置/日志名 $3=能力日志期望行
start_serve() {
  local tmpl=$1 name=$2 cap=$3 attempt log port
  for attempt in 1 2 3; do
    port=$(free_port) || { echo "FAIL(准备): 20 次随机端口均被占用"; exit 1; }
    sed "s|__PORT__|$port|" "$tmpl" > "$WORK/$name.toml"
    log="$WORK/$name$attempt.log"
    "$BIN" -l info serve --config "$WORK/$name.toml" >"$log" 2>&1 & LAST_SRV=$!
    if wait_http "http://127.0.0.1:$port/api/index" "$log"; then
      grep -q "$cap" "$log" \
        || { echo "FAIL(准备): $name 能力日志缺『${cap}』（后端配置起错？）"; tail -5 "$log" >&2; exit 1; }
      LAST_URL="http://127.0.0.1:$port"
      LAST_LOG="$log"
      return 0
    fi
    echo "（serve 第 $attempt 次未就绪（端口 $port 疑似冲突），换端口重试）" >&2
    kill "$LAST_SRV" 2>/dev/null || true
    wait "$LAST_SRV" 2>/dev/null || true
    LAST_SRV=""
  done
  echo "FAIL(准备): $name 3 次尝试均未就绪"; exit 1
}

# ---- 核心链抽测（段 A/B 共用同一断言序列）----
# $1=URL $2=段落名（日志/产物前缀）；核心链条目 id 落全局 CORE_CHAIN_ID
# （M16 追加项 7：段 B 灾备冒烟在恢复库上重搜该 id 断言命中）
run_core_chain() {
  local url=$1 seg=$2 id resp
  id=$(LINGTAI_URL=$url "$BIN" memory add \
    "M3 验收核心链语义规则：双后端走同一条断言链，正文带检索锚点 m3core。" \
    --type semantic --title "M3验收-核心链规则" --scope personal:accept \
    2>"$WORK/save-$seg.log" | awk '{print $NF}') \
    || { echo "FAIL($seg): memory add 语义规则失败"; tail -5 "$WORK/save-$seg.log" >&2; exit 1; }
  [ -n "$id" ] || { echo "FAIL($seg): memory add 未返回 ULID"; exit 1; }
  CORE_CHAIN_ID="$id"
  curl -s "$url/api/search?q=m3core" | grep -q "$id" \
    || { echo "FAIL($seg): search 未命中 memory add 条目（锚点 m3core）"; exit 1; }
  resp=$(curl -sf -X PATCH "$url/api/memories/$id" -H 'content-type: application/json' \
    -d '{"body":"M3 验收核心链语义规则（编辑后）：PATCH 改写正文，仍带锚点 m3core。"}') \
    || { echo "FAIL($seg): PATCH 编辑失败"; exit 1; }
  printf '%s' "$resp" | grep -q "编辑后" \
    || { echo "FAIL($seg): PATCH 响应缺编辑后正文"; exit 1; }
  curl -sf -o /dev/null -X POST "$url/api/memories/$id/status" \
    -H 'content-type: application/json' -d '{"status":"active"}' \
    || { echo "FAIL($seg): status 批准（pending→active）失败"; exit 1; }
  LINGTAI_URL=$url "$BIN" generate --target agents-md --out "$WORK/AGENTS-$seg.md" \
    >"$WORK/gen-$seg.log" 2>&1 \
    || { echo "FAIL($seg): generate 失败"; tail -5 "$WORK/gen-$seg.log" >&2; exit 1; }
  grep -q "M3验收-核心链规则" "$WORK/AGENTS-$seg.md" \
    || { echo "FAIL($seg): AGENTS.md 缺核心链条目标题"; exit 1; }
  grep -q "来源: $id" "$WORK/AGENTS-$seg.md" \
    || { echo "FAIL($seg): AGENTS.md 缺来源 id（${id}）"; exit 1; }
}

# ---- 段 C 等价序列的小工具（REST、固定输入；$1=URL …）----
rest_add() { # $2=type $3=title $4=body [$5=occurred_at 显式值] → stdout=新条目 ULID
  local occ=''
  [ -n "${5:-}" ] && occ=",\"occurred_at\":\"$5\""
  curl -sf -X POST "$1/api/memories" -H 'content-type: application/json' \
    -d "{\"type\":\"$2\",\"title\":\"$3\",\"body\":\"$4\",\"scope\":\"personal:accept\",\"tags\":[\"m3-eq\"]$occ}" \
    | python3 -c 'import json,sys; print(json.load(sys.stdin)["id"])'
}
rest_patch_body() { # $2=id $3=新正文
  curl -sf -o /dev/null -X PATCH "$1/api/memories/$2" -H 'content-type: application/json' \
    -d "{\"body\":\"$3\"}"
}
rest_status() { # $2=id $3=目标状态
  curl -sf -o /dev/null -X POST "$1/api/memories/$2/status" \
    -H 'content-type: application/json' -d "{\"status\":\"$3\"}"
}

# 同输入序列：3 条不同 type 的记忆各自走不同 status 流转（条目 1 另加 PATCH 编辑），
# 终态 GET /api/memories/{id} 响应原样落盘。$1=URL $2=输出前缀
run_eq_sequence() {
  local url=$1 pfx=$2 id
  # 条目 1 semantic：save → PATCH 编辑 → pending→active
  id=$(rest_add "$url" semantic "M3等价-规则一" "语义规则正文一：锚点 eqone。") \
    || { echo "FAIL(C 等价抽检): 条目 1 save 失败（${url}）"; exit 1; }
  rest_patch_body "$url" "$id" "语义规则正文一（编辑后）：锚点 eqone。" \
    || { echo "FAIL(C 等价抽检): 条目 1 PATCH 失败"; exit 1; }
  rest_status "$url" "$id" active \
    || { echo "FAIL(C 等价抽检): 条目 1 批准失败"; exit 1; }
  curl -sf "$url/api/memories/$id" > "$pfx-1.json" \
    || { echo "FAIL(C 等价抽检): 条目 1 GET 失败"; exit 1; }
  # 条目 2 procedural：pending→active→conflict→active（多步流转）
  id=$(rest_add "$url" procedural "M3等价-流程二" "流程正文二：锚点 eqtwo。") \
    || { echo "FAIL(C 等价抽检): 条目 2 save 失败（${url}）"; exit 1; }
  rest_status "$url" "$id" active \
    || { echo "FAIL(C 等价抽检): 条目 2 批准失败"; exit 1; }
  rest_status "$url" "$id" conflict \
    || { echo "FAIL(C 等价抽检): 条目 2 标记 conflict 失败"; exit 1; }
  rest_status "$url" "$id" active \
    || { echo "FAIL(C 等价抽检): 条目 2 conflict 裁决失败"; exit 1; }
  curl -sf "$url/api/memories/$id" > "$pfx-2.json" \
    || { echo "FAIL(C 等价抽检): 条目 2 GET 失败"; exit 1; }
  # 条目 3 feedback：pending→active→archived（终态归档）
  id=$(rest_add "$url" feedback "M3等价-反馈三" "反馈正文三：锚点 eqthree。") \
    || { echo "FAIL(C 等价抽检): 条目 3 save 失败（${url}）"; exit 1; }
  rest_status "$url" "$id" active \
    || { echo "FAIL(C 等价抽检): 条目 3 批准失败"; exit 1; }
  rest_status "$url" "$id" archived \
    || { echo "FAIL(C 等价抽检): 条目 3 归档失败"; exit 1; }
  curl -sf "$url/api/memories/$id" > "$pfx-3.json" \
    || { echo "FAIL(C 等价抽检): 条目 3 GET 失败"; exit 1; }
  # 条目 4 episodic：显式 occurred_at（批 J 挂账——显式发生时间的行
  # 参与逐字段 diff；store 微秒钉后两后端落库读回逐字节同串）
  id=$(rest_add "$url" episodic "M3等价-显式发生四" "显式发生正文四：锚点 eqfour。" "2024-03-12T01:00:00.123456Z") \
    || { echo "FAIL(C 等价抽检): 条目 4 save 失败（${url}）"; exit 1; }
  rest_status "$url" "$id" active \
    || { echo "FAIL(C 等价抽检): 条目 4 批准失败"; exit 1; }
  curl -sf "$url/api/memories/$id" > "$pfx-4.json" \
    || { echo "FAIL(C 等价抽检): 条目 4 GET 失败"; exit 1; }
}

# ---- M91 T8（SDD 计划 2026-11-29-lingtai-m91 Task 8 Files 授权；R-M91-12
# 拆段第一段）：transcript 通道等价序列（两后端同输入段直写）——两会话
# 各一段，共享检索锚 m91txeq + 各自独占正文；显式 at（确定性——事件
# 时间归一由 serve 门面校验）。session_id 避开 "-p" 键域（R-M91-7 docs
# 段默认不进索引的守卫面）。段索引写入同步 commit（capture 联动单点），
# POST 返回即可检索。$1=URL
post_transcript_seq() {
  local url=$1
  curl -sf -X POST "$url/api/transcripts" -H 'content-type: application/json' \
    -d '{"machine":"accept-m3","project":"m91-eq","session_id":"m91-eq-s1-w001","agent":"accept","content":"[U] M91 等价段一：共享锚点 m91txeq，会话一的部署排障记录。","at":"2026-11-20T10:00:00Z"}' \
    | grep -q '"status":"exact"' \
    || { echo "FAIL(C 等价抽检): transcript 段一写入失败（${url}）"; exit 1; }
  curl -sf -X POST "$url/api/transcripts" -H 'content-type: application/json' \
    -d '{"machine":"accept-m3","project":"m91-eq","session_id":"m91-eq-s2-w001","agent":"accept","content":"[A] M91 等价段二：共享锚点 m91txeq，会话二的环境搭建记录。","at":"2026-11-21T09:30:00Z"}' \
    | grep -q '"status":"exact"' \
    || { echo "FAIL(C 等价抽检): transcript 段二写入失败（${url}）"; exit 1; }
}

# ============ 段 A：sqlite 后端（永远跑）============
echo "== A) sqlite 后端核心链（backend = \"sqlite\"）=="
cat > "$WORK/serve-sqlite.toml.in" <<EOF
[server]
bind = "127.0.0.1:__PORT__"

[storage]
backend = "sqlite"
data_dir = "$WORK/data-sqlite"

# M91 T8（Task 8 Files 授权）：两后端同开 transcript 通道——段 C 的
# transcript_hits 集合级等价断言需要通道就绪（缺省 false = 键恒缺席，
# 段 C 无从断言）；A/B 段核心链断言均系 memory 面（grep id），additive
# 键零影响。
[search]
transcript_enabled = true

[backup]
strategy = "snapshot"
interval_secs = 2
keep = 5
EOF
start_serve "$WORK/serve-sqlite.toml.in" serve-sqlite "storage=sqlite vectors=sqlite-vec"
SRV_A=$LAST_SRV
URL_A=$LAST_URL
run_core_chain "$URL_A" "A sqlite 后端"
sleep 2 # 备份循环启动即产首份快照；显式等待首拍落盘（与段 B 对称，M3 终审 Minor-2）
SNAP_A=$(find "$WORK/data-sqlite/backups" -name 'lingtai-*.db' 2>/dev/null | head -1 || true)
[ -n "$SNAP_A" ] \
  || { echo "FAIL(A sqlite 后端): backups/ 无 lingtai-*.db 快照"; exit 1; }

# ============ 段 B：PG 后端（挂 LINGTAI_ACCEPT_PG_DSN，未设 SKIP）============
if [ -z "$PG_DSN" ]; then
  echo "== B) PG 后端核心链 =="
  echo "SKIP(PG): LINGTAI_ACCEPT_PG_DSN 未设，段 B 跳过（R-M3-4：不 FAIL）"
else
  PG_DB="lingtai_accept_$$"
  APP_DSN="${PG_DSN%/*}/$PG_DB"
  echo "== B) PG 后端核心链（backend = \"postgres\"，独立库 ${PG_DB}）=="
  # 自建独立库（同 pid 重跑先清残留）+ pgvector 扩展（R-M3-3 部署前提；
  # serve 连接侧的 CREATE EXTENSION IF NOT EXISTS 为双保险）。
  # M16（R-M16-2 修订；2026-11-24 布局修订）：本段目标环境为带 pg_search
  # 的 PG 服务端（lingtai-pg17-all @15436）；pg_search 扩展与 bm25 索引
  # （migration v9）由 serve 连接侧自建（connect 教义：CREATE EXTENSION +
  # 迁移 + 自愈校验），脚本无须预建。stderr 落文件：DROP IF EXISTS 的良性
  # NOTICE 不刷屏，失败时才回显。
  PGCONNECT_TIMEOUT=10 psql "$PG_DSN" -v ON_ERROR_STOP=1 \
      -c "DROP DATABASE IF EXISTS $PG_DB WITH (FORCE)" -c "CREATE DATABASE $PG_DB" \
      >/dev/null 2>"$WORK/psql-create.log" \
    || { echo "FAIL(B PG 后端): 自建独立库 ${PG_DB} 失败（DSN 角色 CREATEDB 权限？）"; cat "$WORK/psql-create.log" >&2; exit 1; }
  PGCONNECT_TIMEOUT=10 psql "$APP_DSN" -v ON_ERROR_STOP=1 \
      -c "CREATE EXTENSION IF NOT EXISTS vector" >/dev/null 2>"$WORK/psql-ext.log" \
    || { echo "FAIL(B PG 后端): CREATE EXTENSION vector 失败（服务端缺 pgvector？R-M3-3）"; cat "$WORK/psql-ext.log" >&2; exit 1; }

  cat > "$WORK/serve-pg.toml.in" <<EOF
[server]
bind = "127.0.0.1:__PORT__"

[storage]
backend = "postgres"
data_dir = "$WORK/data-pg"

[storage.postgres]
dsn = "$APP_DSN"
# M16（spec §12.12-5，R-M16-2 修订）：bm25_backend 键整个不写——缺省配置 =
# 真实缺省 pg_search 主路径（connect 自建 pg_search 扩展 + bm25 索引，
# 启动 extversion ≥ 0.25 代际门）；tantivy 逃生舱路径由 cargo 测试矩阵
# （LINGTAI_TEST_PG_DSN @15436/lingtai_tantivy 的显式 tantivy 夹具）承载，本脚本不覆盖

# M91 T8（Task 8 Files 授权）：与段 A 对称同开 transcript 通道（段 C
# 集合级等价断言的通道前提；PG 侧段索引 = pg_search v24 主路径）
[search]
transcript_enabled = true

[backup]
strategy = "snapshot"
interval_secs = 2
keep = 5
EOF
  start_serve "$WORK/serve-pg.toml.in" serve-pg "storage=postgres vectors=pgvector"
  SRV_B=$LAST_SRV
  URL_B=$LAST_URL
  run_core_chain "$URL_B" "B PG 后端" # 与段 A 完全相同的断言序列
  sleep 2 # 备份循环启动即产首份快照；稍等确保 pg_dump 落盘
  if [ "$PG_DUMP_OK" = 1 ]; then
    SNAP_B=$(find "$WORK/data-pg/backups" -name 'lingtai-*.dump' 2>/dev/null | sort | tail -1 || true)
    if [ -z "$SNAP_B" ]; then
      echo "FAIL(B PG 后端): backups/ 无 lingtai-*.dump 快照"; tail -5 "$LAST_LOG" >&2; exit 1
    fi
    [ -s "$SNAP_B" ] \
      || { echo "FAIL(B PG 后端): 快照产物为空文件（${SNAP_B}）"; exit 1; }
    echo "  快照产物非空：$(basename "$SNAP_B")"

    # ---- 灾备冒烟（M16 追加项 7 / Task A 评审 F5 裁定，progress.md）：
    # pg_search 形态库的 pg_dump -Fc 产物内嵌 bm25 索引 DDL 与扩展项——
    # pg_dump → 全新库 restore → serve connect（缺省 pg_search：迁移账已记
    # v9 + 自愈校验索引在场）→ /api/search 命中核心链条目（bm25 通道在
    # 恢复库上承担检索）。pg_restore 缺失仅本冒烟 SKIP。已知良性噪声：
    # paradedb 镜像的全新库（template1 已带 paradedb schema）恢复时
    # "schema \"paradedb\" already exists" 一条被 ignore（与 pg.rs
    # pg_snapshot_dump_and_restore 同口径）——除此之外的 error 硬失败。
    if [ "$PG_RESTORE_OK" = 1 ]; then
      PG_RDB="lingtai_accept_restore_$$"
      RST_DSN="${PG_DSN%/*}/$PG_RDB"
      # F1（task-B review）：pg_restore 的 argv 不带密码——与 pg.rs
      # strip_dsn_password + PGPASSWORD env 教义对齐（argv 对 ps 全员可见，
      # env 只对本机进程可见）。无密码段 DSN 时 PGPASSWORD 为空串等价未设。
      RST_DSN_CLEAN=$(printf '%s' "$RST_DSN" | sed -E 's#(://[^:/@]+):[^@]*@#\1@#')
      RST_PW=$(printf '%s' "$RST_DSN" | sed -nE 's#^[a-z+]+://[^:/@]+:([^@]*)@.*$#\1#p')
      PGCONNECT_TIMEOUT=10 psql "$PG_DSN" -v ON_ERROR_STOP=1 -c "CREATE DATABASE $PG_RDB" \
        >/dev/null 2>"$WORK/psql-rcreate.log" \
        || { echo "FAIL(B 灾备冒烟): 自建恢复目标库 ${PG_RDB} 失败"; cat "$WORK/psql-rcreate.log" >&2; exit 1; }
      set +e
      PGPASSWORD="$RST_PW" "${PG_RESTORE_BIN:-pg_restore}" --dbname "$RST_DSN_CLEAN" --no-owner --no-privileges \
        "$SNAP_B" >"$WORK/pg-restore.log" 2>&1
      RST_RC=$?
      set -e
      # 过滤良性 paradedb schema 冲突行后必须零 error；rc≠0 还须带 errors
      # ignored 收尾（pg_restore 对被忽略错误的固定退出形态）
      ERRS=$(grep '^pg_restore: error:' "$WORK/pg-restore.log" \
        | grep -v 'schema "paradedb" already exists' || true)
      if [ -n "$ERRS" ]; then
        echo "FAIL(B 灾备冒烟): pg_restore 出现预期外错误："; printf '%s\n' "$ERRS" >&2; exit 1
      fi
      if [ "$RST_RC" -ne 0 ] && ! grep -q 'errors ignored on restore' "$WORK/pg-restore.log"; then
        echo "FAIL(B 灾备冒烟): pg_restore 退出码 ${RST_RC} 且无 errors ignored 收尾"; tail -5 "$WORK/pg-restore.log" >&2; exit 1
      fi
      cat > "$WORK/serve-pg-restore.toml.in" <<EOF
[server]
bind = "127.0.0.1:__PORT__"

[storage]
backend = "postgres"
data_dir = "$WORK/data-pg-restore"

[storage.postgres]
dsn = "$RST_DSN"
# 同段 B 主配置：bm25_backend 不写 = 缺省 pg_search（恢复库自带 bm25 索引）

[backup]
strategy = "snapshot"
interval_secs = 2
keep = 5
EOF
      start_serve "$WORK/serve-pg-restore.toml.in" serve-pg-restore "storage=postgres vectors=pgvector"
      SRV_C=$LAST_SRV
      curl -s "$LAST_URL/api/search?q=m3core" | grep -q "$CORE_CHAIN_ID" \
        || { echo "FAIL(B 灾备冒烟): 恢复库 search 未命中核心链条目（bm25 通道，锚点 m3core，id ${CORE_CHAIN_ID}）"; exit 1; }
      echo "  灾备冒烟：dump→全新库 restore→connect→bm25 命中 ${CORE_CHAIN_ID} ✓"
      kill "$SRV_C" 2>/dev/null || true
      wait "$SRV_C" 2>/dev/null || true
      SRV_C=""
      psql "$PG_DSN" -v ON_ERROR_STOP=1 -c "DROP DATABASE IF EXISTS $PG_RDB WITH (FORCE)" >/dev/null \
        || { echo "FAIL(B 灾备冒烟): DROP DATABASE $PG_RDB 失败（残留库需手工清理）"; exit 1; }
      PG_RDB=""
    else
      echo "SKIP(B 灾备冒烟): pg_restore 不在 PATH——dump→restore→bm25 命中断言跳过"
    fi
  else
    # pg_dump 缺失：快照断言 SKIP，但启动日志应有对应的"快照不可用"warn（M3-4）
    grep -q "快照不可用" "$LAST_LOG" \
      || { echo "FAIL(B PG 后端): pg_dump 缺失时启动日志应有『快照不可用』warn"; tail -5 "$LAST_LOG" >&2; exit 1; }
    echo "SKIP(B PG 快照): pg_dump 不在 PATH——快照与灾备冒烟断言跳过（已核对启动 warn）"
  fi
fi

# ============ 段 C：两后端等价抽检（依赖 A/B 两库同时在线）============
echo "== C) 两后端等价抽检（同输入序列 → REST 响应逐字段一致）=="
if [ -z "$PG_DSN" ]; then
  echo "SKIP(C 等价抽检): LINGTAI_ACCEPT_PG_DSN 未设（需两后端同时在线），段 C 跳过"
else
  # 逐字段 diff：剔除 id/modified_at（两库各自生成 ULID 与写入时刻）；occurred_at
  #  条件参与——显式播种的行两后端逐字节相等（store 微秒钉后可等）参与 diff，
  #  缺省回写的行（= 各自写入时刻）不等、剔除并计注（批 J 挂账：显式发生时间参与 diff）
  cat > "$WORK/eqdiff.py" <<'PY'
import json, sys

DROP = ("id", "modified_at", "created_at")

def norm(path):
    with open(path, encoding="utf-8") as f:
        d = json.load(f)
    for k in DROP:
        d.pop(k, None)
    return d

a, b, label = norm(sys.argv[1]), norm(sys.argv[2]), sys.argv[3]
if a.get("occurred_at") != b.get("occurred_at"):
    # 缺省回写行（= 各自写入时刻，天然不等）：剔除该键，diff 不受影响
    # 显式播种行两后端逐字节相等（store 微秒钉）——保留参与逐字段比对
    a.pop("occurred_at", None)
    b.pop("occurred_at", None)
if a != b:
    for k in sorted(set(a) | set(b)):
        if a.get(k) != b.get(k):
            print(f"  字段 {k} 不一致：sqlite={a.get(k)!r} postgres={b.get(k)!r}")
    sys.exit(1)
print(f"  第 {label} 条：逐字段一致（{', '.join(sorted(a))}）")
PY
  cat > "$WORK/eqdiff-list.py" <<'PY'
import json, sys

# 列表版恒剔除 occurred_at（缺省回写行天然不等；显式行的参与走单条版 diff）
DROP = ("id", "modified_at", "created_at", "occurred_at")

def norm_set(path):
    with open(path, encoding="utf-8") as f:
        items = json.load(f)
    out = []
    for d in items:
        for k in DROP:
            d.pop(k, None)
        out.append(json.dumps(d, ensure_ascii=False, sort_keys=True))
    return sorted(out)

a, b = norm_set(sys.argv[1]), norm_set(sys.argv[2])
if a != b:
    print("  sqlite 侧独有：", *[f"\n    {x}" for x in a if x not in b])
    print("  postgres 侧独有：", *[f"\n    {x}" for x in b if x not in a])
    sys.exit(1)
print(f"  scope 列表：{len(a)} 条，两后端归一化集合一致")
PY
  run_eq_sequence "$URL_A" "$WORK/eq-a"
  run_eq_sequence "$URL_B" "$WORK/eq-b"
  for i in 1 2 3 4; do
    python3 "$WORK/eqdiff.py" "$WORK/eq-a-$i.json" "$WORK/eq-b-$i.json" "$i" \
      || { echo "FAIL(C 等价抽检): 第 $i 条记忆两后端 REST 响应不一致"; exit 1; }
  done
  curl -s "$URL_A/api/memories?scope=personal:accept&limit=100" > "$WORK/eq-a-list.json"
  curl -s "$URL_B/api/memories?scope=personal:accept&limit=100" > "$WORK/eq-b-list.json"
  python3 "$WORK/eqdiff-list.py" "$WORK/eq-a-list.json" "$WORK/eq-b-list.json" \
    || { echo "FAIL(C 等价抽检): scope 列表两后端归一化集合不一致"; exit 1; }

  # ---- M91 T8：transcript 通道集合级等价——同输入段序列两后端各写两段
  # （共享锚点 m91txeq）→ /api/search 的 transcript_hits **session_id 集合**
  # 一致 + 非空断言（防空转假绿）。**只比集合不比顺序**（M16 R-M16-3：
  # pg_search 与 tantivy 分数体系不同，snippet 渲染又含名次序号与请求
  # 时刻相关的相对标注——逐位可比的只有命中集合）----
  cat > "$WORK/eqdiff-tr.py" <<'PY'
import json, sys

def sessions(path):
    with open(path, encoding="utf-8") as f:
        d = json.load(f)
    return sorted(h["session_id"] for h in d.get("transcript_hits", []))

a, b = sessions(sys.argv[1]), sessions(sys.argv[2])
if not a:
    print("  transcript_hits 为空——通道未命中（配置/索引联动回归？）")
    sys.exit(1)
if a != b:
    print("  sqlite 侧 session_id 集：", a)
    print("  postgres 侧 session_id 集：", b)
    sys.exit(1)
print(f"  transcript 通道：{len(a)} 段命中，两后端 session_id 集合一致")
PY
  post_transcript_seq "$URL_A"
  post_transcript_seq "$URL_B"
  curl -s "$URL_A/api/search?q=m91txeq" > "$WORK/eq-a-tr.json"
  curl -s "$URL_B/api/search?q=m91txeq" > "$WORK/eq-b-tr.json"
  python3 "$WORK/eqdiff-tr.py" "$WORK/eq-a-tr.json" "$WORK/eq-b-tr.json" \
    || { echo "FAIL(C 等价抽检): transcript 通道两后端 session_id 集合不一致"; exit 1; }

  # ---- 收尾：PG 独立库自清（trap 兜底失败路径）----
  echo "== 收尾) 清理 PG 独立库 $PG_DB =="
  kill "$SRV_B" 2>/dev/null || true
  wait "$SRV_B" 2>/dev/null || true
  SRV_B=""
  psql "$PG_DSN" -v ON_ERROR_STOP=1 -c "DROP DATABASE IF EXISTS $PG_DB WITH (FORCE)" >/dev/null \
    || { echo "FAIL(收尾): DROP DATABASE $PG_DB 失败（残留库需手工清理）"; exit 1; }
  PG_DB=""
fi

echo "ALL PASS"
