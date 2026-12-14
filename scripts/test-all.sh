#!/usr/bin/env bash
# LingTai 全量验证固化脚本（M42 Task 4——M35 以来散落验证命令的单一
# 标准入口）：workspace 双 DSN 测试 + example 单测 + clippy + fmt 四段，
# 全绿输出 ALL PASS、退出码 0；任一段失败 fail-fast 立即退出且信息带
# 段落名（沿 accept 脚本骨架风格）。
#
# 日志与退出标记（T2 concern 3 教训——后台跑静默终止难察觉）：输出全程
# tee 进日志文件（缺省 target/test-all.log，env LINGTAI_TEST_ALL_LOG 可
# 覆盖路径），结束时打显式 `== test-all EXIT rc=N ==` 标记行（stdout +
# 日志双落；SIGINT/SIGTERM 也打标记后退出）——日志尾无 EXIT 行 = 进程
# 被静默终止（SIGKILL / OOM），须排查而不是当成功。
#
# 计时与启动守卫（R6-D-②）：每段结束打用时行、EXIT 标记行前打 total 行
# （EXIT 行格式不变，仍是完成标记）；启动时宿主 load1>4 打 WARN——IO 饥饿
# 会令慢用例假死、表象同代码挂死（批 15b 实证），错峰重跑优于排查代码
# （2026-12-14 起落盘索引提交不再逐文件 fsync，该前提减弱；守卫保留）；
# 启动时另自检 PG 测试实例 lingtai% 库的残留外部连接（psql 缺席走容器垫
# 片）——在跑的另一轮共存会互 truncate、中断残留半开连接会卡死单写者守
# 卫，均为环境假象非代码回归。
# WARN 非硬失败，不改变任何退出语义。
#
# 口径钉死（T2 评审 Info-1，本脚本选 --all-targets）：段 1 用
# `cargo test --workspace --all-targets`（993/0/34 基线，M42-T2 评审实测
# ——example 单测 36 个一并执行）；plain `cargo test --workspace`
# 是 957/0/34 口径（不含 example 目标——cargo 对 example 目标裸 test 只
# 编译不执行，M19 教训）。M42 小件池全落地后本仓基线为 997/0/34（T3
# serve 钉死 +1、T4 seed 校验 +3）。段 2 仍独立跑 `--examples`——教训
# 的显式提醒段 + 双保险（即使有人日后把段 1 改回 plain，example 单测
# 仍进门）。
#
# DSN 缺省值（2026-11-24 起**单容器三库矩阵**：lingtai-pg17-all @15436
# ——PG17 三合一 age+pg_search+vector 同实例，三矩阵以 database 隔离，
# 替代此前 15432/15433/15434 三容器布局）可 env 覆盖——沿既有环境变量名，
# 已 export 的值优先：
#   LINGTAI_TEST_PG_DSN        缺省 @15436/lingtai_tantivy（tantivy 逃生舱路径）
#   LINGTAI_TEST_PGSEARCH_DSN  缺省 @15436/lingtai_test（pg_search 主路径）
#   LINGTAI_TEST_AGE_DSN       缺省 @15436/lingtai_age（AGE 图引擎）
#   LINGTAI_TEST_NEO4J_URI     缺省**不再注入**（R-PERF-1，2026-12-02 用户裁定
#                              「Neo4j 暂不需要，保留适配代码即可」）——未设置时
#                              Neo4j 用例 skip-warn 立即跳过（graph.rs neo4j_env
#                              守卫）；要跑真库矩阵时显式注入
#                              `LINGTAI_TEST_NEO4J_URI=neo4j://…` 即可，适配代码零改动。
#   LINGTAI_TEST_LDAP_URL      缺省 openldap @1389（M50 LDAP 真库矩阵）
# 注意：
#   1. 本脚本恒注入并 export 三路 PG DSN 与 LDAP URL（下方 `:=` 段），用例的
#      「env 未设即跳过」门恒不触发——**容器未起 = 响亮红**（PG 用例 panic
#      于「已设但连接失败」，LDAP 真库用例对着死端口断言失败），不是降级。
#      静默跳过（skip-warn、测试数不变）只发生在裸 `cargo test` 且环境
#      变量未设时；Neo4j 不在缺省矩阵（未设 URI 即 skip-warn）。判读口径：
#      本脚本全绿 = 双后端 + LDAP 真跑了；裸 cargo test 全绿 ≠ 真跑了。
#      跑前确认容器活着
#      （docker --context colima-dev ps——PG 面 = lingtai-pg17-all @15436
#      一容器（Neo4j @17687 已随 R-PERF-1 退出常驻矩阵，显式注入 URI 才跑）；
#      LDAP 面 = lingtai-openldap-test @1389，**非常驻**
#      ——测试矩阵惯例跑前起跑完 down，起停见 environments/ldap/README.md；
#      实例级引导〔lingtai_ro 角色 / lingtai_noext /
#      lingtai_test_restore 库 / lingtai_age 建 age 扩展与图〕容器重建后
#      须重做，机器级步骤见项目记忆 lingtai-pg-test-env）。
#   2. LINGTAI_TEST_PG_RESTORE_DSN 勿配只读用户（lingtai_ro 会在快照
#      restore 用例 42501 红，T2 评审 Info-2）——不配即从主 DSN 派生
#      owner 用户，缺省即可，无需设置。
#   3. 三库严格分立勿混指：tantivy 库（lingtai_tantivy）上不容 PgSearch
#      模式 connect（会建 idx_memories_bm25 污染「逃生舱不建索引」对照
#      断言——pg_connect_fails_without_pg_search 已前置守卫跳过，但任何
#      手动 PgSearch 模式连接仍会污染，污染后 drop+create 重置该库即可）。
set -euo pipefail
cd "$(dirname "$0")/.."

command -v cargo >/dev/null 2>&1 \
  || { echo "FAIL(准备): 缺 cargo（rust 工具链未装/不在 PATH）"; exit 1; }

LOG="${LINGTAI_TEST_ALL_LOG:-target/test-all.log}"
mkdir -p "$(dirname "$LOG")"
: > "$LOG"

# 显式标记行：stdout + 日志双落（EXIT 标记是后台静默终止的探测面）
mark() {
  echo "== test-all $* ==" | tee -a "$LOG"
}

# 段执行器：命令输出 tee 进日志（pipefail 传播失败 → fail-fast 带段名）；
# 段末打用时行（R6-D-② 计时埋点）
seg() { # $1=段名 $2..=命令
  local name=$1 t0; shift
  t0=$(date +%s)
  "$@" 2>&1 | tee -a "$LOG" \
    || { mark "FAIL($name) —— 完整输出见 $LOG"; exit 1; }
  mark "段 $name 用时 $(( $(date +%s) - t0 ))s"
}

T0=$(date +%s)
trap 'rc=$?; mark "总计用时 $(( $(date +%s) - T0 ))s"; mark "EXIT rc=$rc (log: $LOG)"' EXIT
trap 'mark "INTERRUPTED (SIGINT)"; exit 130' INT
trap 'mark "TERMINATED (SIGTERM)"; exit 143' TERM

# DSN 缺省（:= 未设或为空才落缺省——env 已 export 的覆盖值优先）
: "${LINGTAI_TEST_PG_DSN:=postgres://lingtai:lingtai@127.0.0.1:15436/lingtai_tantivy}"
: "${LINGTAI_TEST_PGSEARCH_DSN:=postgres://lingtai:lingtai@127.0.0.1:15436/lingtai_test}"
: "${LINGTAI_TEST_AGE_DSN:=postgres://lingtai:lingtai@127.0.0.1:15436/lingtai_age}"
# R-PERF-1（2026-12-02）：LINGTAI_TEST_NEO4J_URI 缺省注入移除——用户裁定
# 「Neo4j 暂不需要，保留适配代码即可」。外部已 export 时环境继承自然生效
# （要跑真库矩阵：LINGTAI_TEST_NEO4J_URI=neo4j://neo4j:…@127.0.0.1:17687）。
: "${LINGTAI_TEST_LDAP_URL:=ldap://127.0.0.1:1389}"
export LINGTAI_TEST_PG_DSN LINGTAI_TEST_PGSEARCH_DSN LINGTAI_TEST_AGE_DSN LINGTAI_TEST_LDAP_URL

# 启动守卫（R6-D-②）：宿主 load1>4 时慢用例（tantivy 串行写等）会 IO 饥饿
# 假死、表象同代码挂死（批 15b 实证）——WARN 建议错峰，非硬失败
# （2026-12-14 起落盘索引提交不再逐文件 fsync，该前提减弱；守卫保留）
LOAD1=$(uptime | sed -E 's/.*load averages?: //' | awk '{print $1}' | tr -d ',')
case "${LOAD1:-}" in
  '' | *[!0-9.]*) ;; # 解析失败（异形平台）静默放过
  *)
    if awk -v l="$LOAD1" 'BEGIN { exit (l > 4) ? 0 : 1 }'; then
      mark "WARN: 宿主 load1=${LOAD1} > 4——慢用例可能 IO 饥饿假死，先看负载错峰而非排查代码回归；继续执行"
    fi ;;
esac

# PG 测试实例残留连接自检：上一轮测试进程被杀后的半开连接会令单写者守卫
# 锁滞留（connect 即拒/计数翻倍假红），与在跑的另一轮全量共存则会互 truncate
# 假失败——均为环境假象非代码回归（复盘沉淀）。WARN 非硬失败（沿 load 守卫
# 口径）；psql 缺失走容器垫片，容器也没起则静默放过（PG 用例此时本就连不上，会红）。
pg_activity_check() {
  local q="SELECT count(*) FROM pg_stat_activity WHERE datname LIKE 'lingtai%' AND pid <> pg_backend_pid()" out
  if command -v psql >/dev/null 2>&1; then
    out=$(psql "$LINGTAI_TEST_PGSEARCH_DSN" -tAc "$q" 2>/dev/null || true)
  elif command -v docker >/dev/null 2>&1 \
    && docker --context colima-dev inspect lingtai-pg17-all >/dev/null 2>&1; then
    out=$(docker --context colima-dev exec lingtai-pg17-all psql \
      "$(printf '%s' "$LINGTAI_TEST_PGSEARCH_DSN" | sed 's|127.0.0.1:15436|localhost:5432|')" \
      -tAc "$q" 2>/dev/null || true)
  else
    return 0
  fi
  case "${out:-}" in
    '' | *[!0-9]*) ;; # 查询失败/输出异形：静默放过，不阻塞全量
    0) ;;
    *)
      mark "WARN: PG 测试实例 lingtai% 库残留 ${out} 条外部连接——在跑的另一轮全量共存会互 truncate 假红，中断残留半开连接会锁死单写者守卫（connect 即拒）；先排队或清连接（pg_terminate_backend）再跑更稳；继续执行" ;;
  esac
}
pg_activity_check

echo "== 1) workspace 测试（单容器三库：PG-逃生舱 15436/lingtai_tantivy / PGSEARCH 15436/lingtai_test / AGE 15436/lingtai_age / LDAP 1389（非常驻，未起即红）；NEO4J 按 R-PERF-1 缺省不注入（显式设 URI 才跑）；--all-targets 口径；--show-output 使 skip-warn 进日志——libtest 默认捕获会吞掉通过用例的 stderr，grep 降级信号才有效〔M42-T4 评审 Med-1〕）==" | tee -a "$LOG"
seg "1 workspace" cargo test --workspace --all-targets -- --show-output

echo "== 2) example 单测（--examples 独立段——plain workspace 不跑 example 单测，M19 教训）==" | tee -a "$LOG"
seg "2 examples" cargo test -p lingtai-cli --examples -- --show-output

echo "== 3) clippy（--workspace --all-targets，-D warnings）==" | tee -a "$LOG"
seg "3 clippy" cargo clippy --workspace --all-targets -- -D warnings

echo "== 4) fmt --check ==" | tee -a "$LOG"
seg "4 fmt" cargo fmt --all -- --check

mark "ALL PASS"
