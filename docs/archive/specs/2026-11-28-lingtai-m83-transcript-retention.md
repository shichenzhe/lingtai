# M83 spec：transcripts 保留策略（A8——原始会话自动过期 + 溯源链保护）

**立项**：竞品差距第二轮 backlog A8（2026-11-28 追加，9657b41）。
**改号**（2026-11-28 撞号协调裁定）：本线原占号 M82，与 m82-llm-model-split 线（15:46 先开）撞号——按「先开先得」M82 让渡该线，本线改号 **M83**（第五次撞号改号先例；全程含提交历史、裁决号 R-M83-*、docs 回标统一改号）。
**用户裁定**：缺省 30 天、**硬默认启用**（R-M83-1）；首轮清理前启动日志打存量预警；M56 export 是逃生舱。
**业界锚点**（2026-11-28 调研）：Claude Code 本地 30 天默认 `cleanupPeriodDays`/云端 30 天；Codex Chronicle 帧 >6h；Copilot 记忆 90 天分层。业界原始层短、提炼层长；「被使用不删」是通用豁免信号。

## 一、语义条款

- **R-M83-1（硬默认）**：`[transcripts] retention_days` 缺省 **30**（`serde(default)` 段缺失即生效）；`0` = 显式关闭（不 spawn 清理任务）。旧库升级即开始清存量——业界先例即硬切。
- **R-M83-2（tombstone 形态）**：过期行**不物理删**：单事务 `UPDATE transcripts SET content='', purged_at=<now>`；元数据（id/machine/project/session_id/agent/at/owner）全留。schema v20 双后端加列 `purged_at TEXT`（NULL=活；ALTER ADD 回填沿 v10 owner 先例）。
- **R-M83-3（被引用豁免）**：存在 `status='active'` 且 `sources` 含指向该行的 `lt:t:` 行 id 指针（LIKE `%"lt:t:%<id>%` 锚定；26 位 ULID 与内容寻址 16 位 hex 域不同不误收）→ 不清理。内容寻址两代指针本就走 Changed 分支，天然不断链。非 active（deprecated/conflict）引用不豁免。
- **R-M83-4（dream 水位豁免）**：行 id > 该 owner 行水位 `enc:o:<owner>`（不变式：值 X ⟹ 本人无未处理行 id ≤ X）或该 owner 无水位 → 未提炼，不清理。
- **R-M83-5（批与事件）**：每轮批上限 500（`ORDER BY at, id` 最老先清）；受影响行数 > 0 才落 event `transcripts.purged`（payload 计数+retention_days；沿 `EVENT_USER_PURGED` tombstone 先例），=0 零事件零日志噪音。
- **R-M83-6（读面占位）**：`GET /api/transcripts/:id`（指针/行 id 两路径）与 MCP `mem_source` 命中 purged 行 → **200 带 purged 状态占位**（`TranscriptDto.status="purged"`，content 空），404 语义不动（防探测语义零漂移）。
- **R-M83-7（面过滤）**：`list_transcripts` 默认滤 purged 行（`include_purged=true` 可见）；`unprocessed_transcripts` 加 `purged_at IS NULL`（过期行不再进 dream）。
- **R-M83-8（调度）**：serve 新增 `retention_sched.rs`（沿 webhook_sched/ingest_sched 先例一调度域一文件）：首轮前 COUNT 候选打 warn 存量预警；`interval_secs` 缺省 3600 钳 ≥60。
- **R-M83-9（M56 兼容）**：`purge_user_data` Full 档物理删 transcripts 先例保持（purged 行同样可删）；备份面全量含 purged 行（逃生舱语义）。

## 二、改动面

1. **core/schema**：sqlite.rs + pg.rs v20 迁移（transcripts 加 purged_at）；`TranscriptRecord` 加 `purged_at: Option<String>`；`TranscriptSummary` 加 `purged_at`（include 面投影）。
2. **core 清理原语**：trait `purge_expired_transcripts(retention_days, batch) -> u64`（sqlite/pg 单语句 UPDATE-IN-SELECT，两豁免内嵌谓词）；首轮预警 COUNT 复用同谓词。
3. **serve 配置**：`ServeConfig` 加 `transcripts: TranscriptsCfg`（retention_days=30/interval_secs=3600）；config.example.toml **注释形态**示范（零生效键冻结不动）。
4. **serve 调度**：retention_sched.rs + lib.rs spawn 挂点。
5. **serve/mcp 读面**：api.rs transcript_view 两路径 purged 占位；TranscriptDto purged 分支；list include_purged 参数；direct.rs mem_source 展示占位。
6. **测试**：sqlite/pg 双后端等价（触发/未到期/两豁免/幂等/list 过滤/unprocessed 排除/占位读）+ serve（缺省 30 生效/0 关/DTO 形态）+ 既有全量照绿（零漂移面：既有测试的 TranscriptRecord 构造点机械补 `purged_at: None`）。
7. **文档**：architecture/configuration/api/integrations 四板块滚动 + backlog A8 回标。

---

## 三、实施回标（收尾记录）

- schema v20 双后端（sqlite `migrate_v20` column_exists 守卫 / PG `MIGRATE_V20_COLUMN` IF NOT EXISTS + pg_attribute 自愈探针）；DDL 基线同步。
- core：`TranscriptRecord.purged_at` / `TranscriptSummary.purged_at` / `TranscriptFilter.include_purged`；trait `purge_expired_transcripts` + `count_expired_transcripts`（sqlite `RETENTION_CANDIDATES` 单点谓词 / PG 同语义 $ 占位）；`retention_cutoff` 公共工具；`unprocessed_transcripts` 加 `purged_at IS NULL`（R-M83-7）。
- serve：`TranscriptsCfg`（30/3600 硬默认）+ `retention_sched.rs`（首轮 COUNT warn 预警、批 500、`transcripts.purged` 事件、0=不 spawn）+ spawn 挂点（runs_schedulers 块）；REST `include_purged` 参数 + `TranscriptDto` purged 占位（of_row 统一收口两路径）。
- MCP：`SourceEntry::purged` 构造器；direct 面 Exact/Changed 两分支占位；rest 面 TranscriptView 解码 + purged 分支。
- config.example.toml `[transcripts]` 注释段（零生效键冻结测试照绿）。
- 测试：sqlite 语义总测+豁免/批边界测、PG 等价测（pg_only 容器面）、serve cfg 硬默认测+DTO 形态测。
- 文档：configuration/api/architecture/deployment 四板块双语滚动；backlog A8 回标 M83。
- 设计复核补记：新代内容寻址指针清后走 changed→purged 降级（不断链，不豁免——豁免判定按行 id 指针 LIKE 锚定，R-M83-3 口径）；性能边界（NOT EXISTS LIKE per-row，单机量级毫秒级）。
- **快审修复回合**（六发现，五修一论证）：①audit `resolve_transcript` 旧格式 `lt:t:` 行 id 路径补 purged 防护（`.filter(purged_at.is_none())` 降级 NoTranscript——与新格式哈希门同向，防空 content 送 LLM 产伪矛盾；新格式路径哈希门天然免疫）；②`TranscriptSummary.purged_at` 加 `skip_serializing_if`（M53 裸数组九键 wire 零漂移——活行不带 `purged_at: null`）；③`retention_cutoff` 巨值防 panic（`checked_sub_signed` 越界回退 epoch = 保留期视为无穷，附单测 `retention_cutoff_huge_days_no_panic`）；④PG purge/count 谓词提取共享 const `RETENTION_CANDIDATES_WHERE`（对齐 sqlite 单点收口，防预警计数与实际清理漂移）；⑤PG v20 探针 `'transcripts'::regclass` → `to_regclass`（NULL 安全，v15/v18/v19 同式）；⑥**不修**：候选谓词 NOT EXISTS LIKE per-row 的量级论证——批 500 钳单轮 UPDATE 候选面 + 个人/小团队库量级（transcripts 万级 × memories 千级），100k×50k 压力场景超出产品定位，本条已记性能边界。
- **改号**（撞号协调）：原 M82 → M83，详见开头「改号」条。

## 四、合并与终审（2026-11-28 收尾记录）

- **合并**：merge commit **4b1b399**（双父 a4f37a5 + 9f55286，协调会话串行代执行）；零交集双面树恒等免复跑判定（本线 28 文件面 = 分支树恒等，对方 docs/convert.rs 面 = main 侧恒等）。
- **终审 READY_WITH_MINOR**：九裁定全落点；PG v20 幂等+自愈探针亲测；溯源链保护（audit 旧格式防空 content 送 LLM + 新代 changed→purged 降级不断链）；四调度共存；cutoff 巨值越界回退；PG 等价真库亲测绿。
- **两 Minor 留跟进池**：①豁免谓词双后端形态微差（sqlite 整列 LIKE 偏宽 = 保守安全侧 vs PG 元素级精确）——**收尾回标已补双侧谓词注释**；②MCP direct purged 占位两分支无行为级集成测（低风险，下次 mcp 面触碰顺手补）。
- Info：改动面第 7 条「integrations 四板块」实为 deployment（实施按 deployment 滚动，回标如实记）。
