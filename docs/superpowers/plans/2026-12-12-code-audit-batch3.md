# 代码审计速修第三批 实施记录

> **给执行的 Agent：** 本文件是**实施后补记**——这一批没有先写计划再动手，是逐条「写失败测试 → 改实现 → 变异核验 → 提交」做下来的，事后把每个任务的落点、用例与读数补在这里，供复核与接手。步骤用复选框（`- [x]`）语法跟踪。

**目标：** 落实账本 `docs/specs/2026-12-12-code-audit-fixes.md` §八「遗留」的五条、§一标「第三批」的三条（#9 #10 #11）与「未复核」的三条安全项；并为「会话结束 hook 整文件上送」出设计稿（只设计，不实现）。

**架构：** 全部是既有域内的定点修改，不新增 crate。两处动了 store 契约（别名拆链、向量回填与强制重嵌）与一处新增契约方法（取走 kv 行）——都按「不写缺省实现、两后端 + 桥接 + 视图 + 三处测试替身随动」的既有税则走。新增一个配置键 `[server] trusted_proxies`，缺省空名单即原行为。设置页提示是纯前端增量，wire 不变。

**技术栈：** Rust 1.91 / edition 2024，axum 0.8，rmcp 3.12，rusqlite + sqlx（PG17），vanilla JS 前端（零构建），Docker（镜像与反代取证）。

**账本：** `docs/specs/2026-12-12-code-audit-fixes.md`（§八 遗留；§九 第三批与安全复核记档；§十 收口）
**设计稿：** `docs/specs/2026-12-13-session-end-hook-design.md`

## 全局约束

- 工作目录：工作树 `/private/tmp/lt-fix1-wt`，分支 `fix-audit-batch3`，基线 `9818405`（第二批的收口提交，自它叠起——第二批还没合入 main）。不动主检出 `/Users/hjx/workspace/lingtai`。
- 命令前缀：`export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:$PATH" CARGO_TARGET_DIR=/private/tmp/lt-fix1-target`；shell 的工作目录与导出的环境变量每条命令后都会复位，`cd` 与 DSN 必须与 cargo 写在同一条命令里。
- 结构性 git 事实一律用原始 `/usr/bin/git`；日志落 `/tmp`。
- 提交信息中文，前缀 `fix:` / `refactor:` / `docs:`，末行 `Refs: docs/specs/2026-12-12-code-audit-fixes.md`，不加署名尾注。**只提交到分支，不合并 main、不推送**。
- 双后端等价铁则；协议层错误文案英文且只加不改；界面中文文案不得含拉丁字母（`ZH_LATIN_EXEMPT` 按键豁免）。
- 改 `static/` 之后另跑 `scripts/ui-verify.sh`（全量门不执行任何 JS）。
- 变异核验一律「Python 驱动 + 备份副本 + 校验和比对」，不用 `git checkout` 恢复未提交改动。

---

### Task 1: 别名拆链改成带归属条件的删除（双后端）

**Files:** `crates/lingtai-store/src/backend/trait_def.rs`、`sqlite|pg/entity_graph.rs`、两份 `backend_bridge.rs`、`views.rs`、三处测试替身、`crates/lingtai-server/src/api/entities.rs`、`crates/lingtai-store/src/dual_tests/entity_graph.rs`、`docs/api*.md`

- [x] 契约 `unlink_entity_alias(alias, scope, canonical_id) -> bool`，两后端单条 `DELETE … WHERE alias = ? AND scope = ? AND canonical_id = ?`
- [x] 双后端用例 `entity_alias_unlink_requires_matching_canonical`：归属不符 → false 且别名行保留；相符 → 删除
- [x] 变异核验：去掉任一后端的归属条件即红
- [x] 提交 `f5d6dd98`

### Task 2: webhook 轮次按订阅隔离

**Files:** `crates/lingtai-server/src/webhook_sched.rs`、`crates/lingtai-server/tests/webhook_sched.rs`、`docs/architecture*.md`

- [x] 用例 `tick_isolates_subscription_whose_event_read_fails`：外部改坏一条事件 payload，A 的窗口里有它、B 的没有——本轮 B 照常收到、A 游标不动；修好脏行后 A 补投
- [x] `tick` 里单个订阅的读失败只记 error，继续同轮其它订阅
- [x] 变异核验：恢复成整轮中止即红
- [x] 提交 `7da08515`

### Task 3: 反代后的匿名限流——`[server] trusted_proxies`

**Files:** `crates/lingtai-server/src/{config.rs,config/tests.rs,rate_limit.rs,run.rs}`、`crates/lingtai-server/tests/serve.rs`、`config.example.toml`、`config.server.example.toml`、`environments/cluster/{nginx.conf,server-config.toml,README.md}`、`docs/{architecture,configuration,deployment}*.md`

- [x] 纯函数 `client_ip`：对端在名单内才读 `X-Forwarded-For`，自右向左第一个非受信地址；头缺失 / 坏条目 / 整链皆受信回落对端地址。单测 `cidr_parse_and_contains`、`client_ip_trusts_forwarded_for_only_from_trusted_proxy`
- [x] 配置解析 `effective_trusted_proxies`：写错的项启动即报错并指名原值
- [x] 真 HTTP 用例 `anon_ip_rate_limit_uses_forwarded_for_behind_trusted_proxy`
- [x] 集群栈守卫 `cluster_nginx_forwards_client_address`（`nginx.conf` 的 `X-Forwarded-For` 行）
- [x] 行为证据：真 serve + 真 nginx 容器 + 多客户端容器，六个阶段（读数见账本 §九 #3，原始输出 `/tmp/docaudit4/xff-evidence.txt`）
- [x] 提交 `8e99a8ef`

### Task 4: 官方镜像自带 `pg_dump`

**Files:** `Dockerfile`、`environments/cluster/Dockerfile`、`.github/workflows/release.yml`、`crates/lingtai-server/src/config/tests.rs`、`docs/{configuration,deployment}*.md`、`environments/cluster/README.md`

- [x] 两份 Dockerfile 各加一级 `postgres:17-<同底>` 阶段，只拷 `pg_dump` / `pg_restore` 与配套 libpq（不直装 `postgresql-client`——会连带 perl，多约 85 MB；拷法只增 7–8 MB）
- [x] 守卫测试 `shipped_images_bundle_pg_dump_17` 锁住取件与拷贝行
- [x] 发布流水线冒烟对真构建产物跑 `pg_dump --version`
- [x] 行为证据：两镜像各对 PG17 实例转储 → 恢复 → 读回 500 行；镜像内 serve 启动即写第一份快照（`/tmp/docaudit4/pgdump-verify-final.txt`）
- [x] 提交 `147f80b8`

### Task 5: 段向量回填 + `lingtai embed --force`

**Files:** `crates/lingtai-store/src/backend/trait_def.rs`、`sqlite|pg/retrieval.rs`、两份 `backend_bridge.rs`、`views.rs`、三处测试替身、`crates/lingtai-search/src/{engine.rs,engine/engine_backfill.rs}`、`crates/lingtai-memory/src/facade.rs`、`crates/lingtai-server/src/{api/admin.rs,backfill_sched.rs}`、`crates/lingtai-cli/src/cli/{args.rs,commands/embed.rs,i18n.rs,locales/cli.yml}`、`crates/lingtai-store/src/dual_tests/retrieval.rs`、`crates/lingtai-memory/tests/hybrid.rs`、`crates/lingtai-server/tests/serve.rs`、`docs/{api,configuration}*.md`

- [x] 契约 `transcripts_without_vector`（只取可入索引的活行，守卫与 BM25 段通道同义）：`transcripts_without_vector_returns_indexable_live_rows_only`
- [x] 回填只写向量不写段文档：`backfill_embeds_missing_transcript_vectors_without_duplicating_docs`
- [x] 契约 `reembed_step` + `memory_ids_after`：`reembed_step_walks_all_rows_with_cursor_and_overwrites`、`memory_ids_after_pages_in_id_order`
- [x] REST `force` / `cursor`：`embed_backfill_force_steps_with_cursor`
- [x] CLI：`embed_force_walks_cursor_until_null`
- [x] 变异核验：`mut_backfill_store.py`、`mut_reembed.py`、`mut_cli_force.py`
- [x] 提交 `c92c0a4d`

### Task 6: 设置页更换向量模型后的重嵌提示

**Files:** `crates/lingtai-server/static/{css/app.css,js/i18n.js,js/settings.js}`、`crates/lingtai-server/tests/static_ui.rs`、`scripts/ui-verify/suite-console.cjs`、`docs/api*.md`

- [x] 文案键 `set.reembed.hint` / `set.reembed.cmd`（zh/en），命令示例经 `ZH_LATIN_EXEMPT` 豁免
- [x] 浏览器级检查：换模型保存 → 出提示；首次配置不出；重复保存不堆叠；清除后消失。实现前红（提示元素不存在，其后 21 项连带未执行，130/131），实现后 152/152
- [x] 提交 `4c0dfb3d`

### Task 7: `lingtai-mcp` 的 `lib.rs` 拆分

**Files:** `crates/lingtai-mcp/src/{lib.rs,skill_render.rs,subscription.rs}`

- [x] skill 渲染 → `skill_render.rs`；订阅轮询循环 → `subscription.rs`；对外路径不变（crate 根再导出）
- [x] 1945 行 → 1645 行；lingtai-mcp 全部测试与订阅流存量用例读数不变
- [x] 提交 `52085a88`

### Task 8: 订阅流读失败退避

**Files:** `crates/lingtai-mcp/src/{subscription.rs,lib_tests.rs}`、`crates/lingtai-server/tests/mcp_stateless.rs`、`docs/{api,architecture}*.md`

- [x] 纯状态机 `PollBackoff`：`poll_backoff_doubles_per_failure_and_caps_at_60s`、`poll_backoff_resets_to_base_after_success`
- [x] 真 HTTP 集成：`subscription_poll_backs_off_while_event_reads_fail`、`subscription_poll_backs_off_while_supply_reads_fail`——上游恒 500 时 11 秒内只读 3–4 次（实现前 10 次 / 9 次），恢复后回到每秒一跳
- [x] 变异核验六个全被杀（`/tmp/docaudit4/backoff-mut.log`）；「不封顶」只有单测能抓——集成用例的观测窗够不着 60 秒
- [x] 提交 `12047273`

### Task 9: 安全三项复核与修复

**Files:** `crates/lingtai-server/src/auth.rs`、`crates/lingtai-server/locales/ui.yml`、`crates/lingtai-identity/src/oauth.rs`、`crates/lingtai-store/src/backend/trait_def.rs`、`sqlite|pg/stats_cache.rs`、两份 `backend_bridge.rs`、`views.rs`、三处测试替身、`crates/lingtai-store/src/dual_tests/stats_cache.rs`、`crates/lingtai-server/tests/{ldap_login,oauth_flow}.rs`、`docs/{architecture,deployment}*.md`

- [x] `/login` 表单拒跨站提交：`login_form_cross_site_post_is_rejected`（实现前红）
- [x] refresh 记录按 SHA-256 存储：`refresh_record_stored_under_hashed_key`
- [x] 轮换原子化：契约 `take_dream_state`（`DELETE … RETURNING`），双后端 `take_dream_state_atomic_equivalent_across_backends`（含 8 路并发取同一键恰有一个拿到值）；`refresh_rotation_single_winner_under_concurrent_use`（实现前 8 路并发 7 路得手）
- [x] 变异核验六项：五项转红，一项信息性（sqlite 锁内「先读后删」仍绿——连接锁本身串行）。原始输出 `/tmp/docaudit4/sec-mut.log`、`sec-mut3.log`
- [x] `?token=` 的收紧没有做——会改变链接登录的行为，三个选项列在账本 §九 等裁定
- [x] 提交 `464490fb`

### Task 10: 会话结束 hook 根治——设计稿

**Files:** `docs/specs/2026-12-13-session-end-hook-design.md`（新）、`docs/integrations*.md` §6.3、`crates/lingtai-server/src/ingest_sched.rs` 模块头、账本 §九、`docs/specs/README.md`

- [x] 现行脚本实测（合成会话记录 + 假服务端，脚本 `/tmp/docaudit4/se-end-exp.py` 未入库）：超过约 1 MiB 的会话主投递发不出去；60 MB 时光拼载荷就 1.51 秒；有积压时本次会话排在旧请求后面
- [x] 核实 Claude Code 官方 hooks 参考：SessionEnd 缺省预算 1.5 秒、到时取消、`async` 在 `-p` 收尾被杀、慢活应起完全脱离的进程
- [x] 设计稿：十二条坐实的问题、五个候选方案、推荐方案 C（只登记 + 后台投递走适配器路径）、业界对标、迁移、八处裁定点、四项开工前须实测的行为门
- [x] 更正「三面同键幂等收敛」的不实说法（文档两语 + 一处模块头注释）
- [ ] 裁定之后的实施——另写实施计划

### Task 12: 独立审查处置（11 条）

独立审查（只读）范围 `9818405..c3a3294a`。逐条回码核实后处置——没有照单全收的，也没有不核实就改的；明细（核实结论、变异读数、端到端读数）在账本 §十。

**Files:** `crates/lingtai-store/src/backend/trait_def.rs`、`sqlite|pg/retrieval.rs`、两份 `backend_bridge.rs`、`views.rs`、三处测试替身、`crates/lingtai-search/src/engine/engine_backfill.rs`、`crates/lingtai-memory/src/ledger.rs`、`crates/lingtai-memory/tests/{hybrid.rs,backfill_matrix.rs}`、`crates/lingtai-store/src/dual_tests/retrieval.rs`、`crates/lingtai-identity/src/oauth.rs`、`crates/lingtai-server/tests/oauth_flow.rs`、`crates/lingtai-store/src/sqlite/{stats_cache.rs,tests/export_purge.rs}`、`crates/lingtai-server/src/rate_limit.rs`、`crates/lingtai-cli/src/cli/{args.rs,commands/embed.rs,commands/auth_tests.rs,i18n.rs}`、`crates/lingtai-cli/locales/cli.yml`、`crates/lingtai-server/static/js/settings.js`、`scripts/ui-verify/{run.cjs,suite-console.cjs}`、`docs/{api,architecture,configuration}*.md`

- [x] F1（重要）段向量只对在场的活段行写——契约 `transcript_upsert_vec_live`，缺席或已清理返回 false 且不落行；采集联动与回填都走它。变异 N1 / N2 / N3 被杀，N7 证实后果（占位行让 SQLite 形态重新开门面失败）
- [x] F4 段回填按页取、按游标推进（N4 被杀）；F9 键形守卫「`-pNNN` 结尾」补用例（N5 / N6 被杀）——与 F1 同在提交 `29233070`
- [x] F2 旧版明文键的 refresh 记录兼容（O1–O3 被杀）；F6 取走 kv 时空值按不存在处理——提交 `8190ee5c`
- [x] F7 网段解析认 IPv4 映射地址——提交 `96e60b62`
- [x] F8 强制重嵌的续跑游标与旧服务端识别（C1–C4 被杀；真命令行端到端六个场景）；F3 / F10 的文档更正——提交 `32afc6e3`
- [x] F11 清除覆盖、回落到另一个模型时保留重嵌提示（浏览器级先红 152/153 后绿 153/153）；「清除后另配一个模型」「刷新后不保留」记为已知局限——提交 `7283aa8a`
- [x] F5 回填与重嵌的双后端矩阵用例 `backfill_matrix.rs`（N8：只改坏 PG 一侧即 pg 臂红）——提交 `90cf1fcd`
- [ ] 账本 §十 的裁定项：重嵌提示做服务端记录、`--force` 收紧到超管、refresh 宽限窗、docs 孤儿清理后摘索引

### Task 11: 全量门、收口记档

- [x] `scripts/test-all.sh` 全量门：审查处置前在 `c3a3294a` 上 ALL PASS（99 目标，2235 / 0，726 秒）；审查处置后在代码头 `90cf1fcd` 上 ALL PASS（100 目标，2245 / 0，716 秒）
- [x] `cargo build -p lingtai-cli` 后 `scripts/ui-verify.sh --form both --suite all`：`c3a3294a` 上 625/625；`90cf1fcd` 上 627/627
- [x] 独立审查与处置：Task 12
- [x] 账本 §十、`docs/testing.md` 用例数与向量回填用例族、配置与架构文档随动、`docs/specs/README.md` 状态
- [ ] 里程碑索引两语补行——合并进 main 时再补（做法同第一、二批）
