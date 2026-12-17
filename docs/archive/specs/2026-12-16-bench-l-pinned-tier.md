# 批 L：置顶记忆档（bench-l-pinned-tier）

> 状态：2026-12-17 收口并**合入本地 main**（合并提交 `aeda4b12`，未推送；合入记档见 §十「合入记档」）。开工基线 = 批 K 最终尖端 `ed9add17`（叠在 `bench-k-compact-wake` 上，批 K 未合并）；2026-12-17 与 main 对齐两次（`dd3eb33f` 对齐到 `c95d826d`——迁移号顺延；`28b90ead` 对齐到 `c60e50f5`——只吸收文档），分支同时带着批 K。分支 `bench-l-pinned-tier`，工作树 `/private/tmp/lt-bench-l-wt`。执行轨迹与门见 §十。
> 来源：letta-code 第二轮对比的两条真差距之二（常驻层的选择权）。姊妹批：批 K（压缩边界联动 dream）；后续批：批 N（WebUI 置顶开关）。
> 顺延说明（2026-12-17，与 main 对齐）：main 先合入交接单团队池批（`d89cb44a`，占 SQLite v29 / PG v30）与批 J 挂账清理（`c95d826d`），本批在合并提交 `dd3eb33f` 里顺延——**本文的 v29 / v30 / V30 与版本常量「28 → 29 / 29 → 30」读作 SQLite v30 / PG v31、「29 → 30 / 30 → 31」**；冻结契约门槛清单的新条是第 13 条（第 11 条 = 团队池批、第 12 条 = 批 K）；testing 行为门读数小节是 EN §2.14 / 中文 §2.13。正文各处保留落笔时的号，不逐处改写。

## 一、事实（开工前核实；行号对 main `741cff77`，批 K 不动这些文件）

调研底稿两份：`/tmp/lt-bench-l-research/facts.md`（A–G）与 `facts2.md`（H–N）；对标底稿 `/tmp/lt-bench-k-research/benchmark.md`。下面的条目写规格时逐条对过。

**现状：常驻层 = 画像预载，类型驱动、固定档位**
- `integrations/claude-code/hooks/session-start.sh` 五段：索引（12-15）、画像（16-25）、skill 目录（26-34）、到期提醒（35-43）、交接单（44-53）。画像段调 `lingtai memory profile --scope … --limit 5`，取数是 `RestBackend::profile_fetch`（`crates/lingtai-mcp/src/rest.rs:566-597`：`GET /api/memories?type=user&status=active&scope&limit`），渲染 `render_profiles`（`crates/lingtai-cli/src/cli/commands/memories/profile.rs:17-29`：`- title（date）：body`，超 300 字符截断加 `memory_get` 指针行）。
- 没有任何「逐条选择常驻」的面：记忆模型无置顶字段（`crates/lingtai-types/src/model.rs:89-118` 的 `Memory`，尾字段 `occurred_at`；`NewMemory` 在 121-145，带 `Default` 147-164）。

**数据模型与存储**
- schema 版本：SQLite 28（`crates/lingtai-store/src/sqlite/mod.rs:40`）、PG 29（`crates/lingtai-store/src/pg/mod.rs:92`）。最后一步迁移：`migrate_v28`（`sqlite/migrations.rs:661-667`，`column_exists` 守卫加列）、`MIGRATE_V29`（`pg/migrations.rs:550-554`）。现役库自愈探针：`sqlite/migrations.rs:1026-1032`、`pg/migrations.rs:1352-1376`。
- `MEMORY_COLS` 17 列（`sqlite/memories.rs:818-820`、`pg/memories.rs:988-990`）。`update_memory` 的 SET 段已有两态写法先例：`occurred_at = COALESCE(?14, occurred_at)`（sqlite 68-117、pg 140-223）；INSERT 的缺省在 Rust 侧做（sqlite `insert_memory_row` 885-932）。
- 版本快照 13 键（`memory_snapshot_json`，`sqlite/memories.rs:985-1002`，pg 复用）；`SnapshotRow`（1006-1020）；rollback `occurred_at = COALESCE(?12, occurred_at)`（sqlite 490-508、pg 434-500）；`parse_snapshot_full`（1029-1080）。锁点：`crates/lingtai-store/src/dual_tests/occurred_at.rs:234`（`assert_eq!(obj.len(), 13, …)`）、`sqlite/tests/schema_status.rs:459-504`；文档 `docs/api.md:107`（两语）、`docs/architecture.md:454,741`（两语）。
- schema 版本号的测试断言全用常量符号，抬版本不咬测试；硬编码只在 docs（architecture 两语 8 行、deployment 两语 `:137`）。

**谁会改一条已有记忆**
- `Lingtai::update` 的生产调用点恰三处：PATCH（`crates/lingtai-server/src/api/memories.rs:271`，合并段全字段 `unwrap_or(old.*)`）、upsert-by-source 的 update 分支（`:1175`，同款）、dream 画像 upsert（`crates/lingtai-dream/src/profile.rs:464`，**全新 `NewMemory` 字面量整行覆盖**，不从旧画像行继承内容字段）。
- `set_status` 是单列 UPDATE（sqlite `memories.rs:123-148`、pg 227-260），不经 `update_memory`。`apply_memory_proposal` 的 edit 分支 SET 清单不含 `occurred_at`（保留现值）。其余定点 UPDATE（conflicts、triggers、last_accessed_at）各自只动自己的列。

**dream 侧会改旧行状态的生产点（全集）**
- `merge.rs:299`（等价对归档早入者；幂等守卫在 290-294）、`cross_check.rs:414`（新代旧归档旧条；前面有两道降级门——时间倒挂 371-389、来源不对称 390-410——命中即 `return act_new_suspect(...)`）、`upgrade.rs:404`（对账归档 episodic 原件；type-guard 393-402 是 warn 跳过的现成形态）。`promote.rs` 不动原件。
- `crates/lingtai-memory/src/ledger.rs:96`：会话记录 Rewrite 的软失效（置 conflict）。
- 写入时校验只改入库前的候选行（`write_check.rs:309-378`），不回写已有行。

**治理**
- 提案自动审的域门槛 `in_auto_domain(target)`（`crates/lingtai-memory/src/proposal_review.rs:49-51`）：个人库且目标非 procedural；`review_proposal`（`facade.rs:319-379`）过门槛且过线就同调用内应用。三个工具的 description 在 `crates/lingtai-mcp/src/lib.rs:949`（memory_add）、`:1003`（memory_edit）、`:1050`（memory_deprecate）。

**列表与 DTO**
- `MemQuery`（`crates/lingtai-store/src/query_ir.rs:153-171`）与 `build_memories_where`（187-323）；快照测试 `where_snapshot_full_stack`（同文件 433 起，两方言子句串逐字）。契约 `list_memories_ranged` 14 参（`backend/trait_def.rs:104-118`）、`count_memories_ranged`（127-139）。REST `ListQuery`（`api/memories.rs:694-717`）、`parse_order` 五值含 `created_at_asc`（722-736）。
- `MemoryDto`（`crates/lingtai-mcp/src/lib.rs:61-110`），两处 `to_dto`（`mcp/src/direct.rs:317-340`、`server/src/api/mod.rs:656-679`）。

**导出与 CLI**
- `memory_md`（`crates/lingtai-store/src/export.rs:217-270`）条件键「仅当…才写」；镜像解析 `crates/lingtai-cli/src/cli/commands/memories/import_mem/parsers.rs:93-95,453,464`；upsert 透传 `import_mem/mod.rs:292`；用户数据导出 jsonl 17 键（`crates/lingtai-server/src/api/users.rs:609-628`）。
- CLI memory 命令组恒走 `RestBackend`（`commands/memories/mod.rs:28-47`）；`MemoryCommand` 七变体（`args.rs:76-94`）；`MemoryBackend` 17 个方法、两个实现者（`rest.rs:624`、`direct.rs:431`）；运行时文案走 `locales/cli.yml`，键数守卫 `i18n.rs:114`（现 77）。
- hook 文本单源在 `crates/lingtai-cli/src/cli/commands/install.rs:541` 起；「用桩 lingtai 跑 hook」的夹具在 `install_tests.rs:491-549`。
- 机械涟漪（`crates/` 下字面量构造点）：`NewMemory {` 226、`Memory {` 70、`MemoryDto {` 29。

**迁移号**：main `4f98fc19` 上交接单团队池批的实施计划也用 SQLite v29 / PG v30。那边先合入，本批顺延为 v30 / v31。

## 二、目标与非目标

**目标**
1. 任何类型的 active 记忆可以由人逐条置顶；会话启动时全文注入，有单条与总量预算，超出的尾部有告知行。
2. 置顶只认人的显式动作；Agent 面看得见、置不了。
3. dream 不自动归档置顶行；对置顶行的 edit / deprecate 提案不自动应用。
4. 版本链、导出导入、列表过滤、CLI、hook 全链路带上置顶位；没有置顶时会话启动输出与改动前逐字节相同。

**非目标**（各有去向）
- WebUI 的置顶开关与待审队列展示——批 N。
- Agent「申请置顶、人来确认」的通道——先有能显示申请的审批面再议。
- 团队 / 项目 scope 的置顶注入——本批只注入会话所在 scope，与画像同口径。
- 置顶时刻、手工排序、分组——没有需求来源，不加列。
- 预算配置键——常量够用，要调再做成加法键。
- 检索排序加权——置顶是「常驻」，不是「相关」；`memory_search` 的排序不看 `pinned`。

## 三、业界对标

| 产品 | 常驻层怎么定 | 预算 | 对本批的启示 |
|---|---|---|---|
| Letta Code | `system/` 目录，agent 自选自管，全文每轮加载 | `letta memory tokens` 计量、frontmatter 可限 | 「逐条可选」的形态；预算要看得见 |
| Cursor 规则 | 规则类型里 `alwaysApply` 常驻；对话里生成的规则要用户确认后入库 | 无 | 常驻由人定——本批 R-L-2 的依据 |
| Claude Code | `CLAUDE.md` 手写常驻；自动记忆 `MEMORY.md` 有 200 行 / 25KB 上限 | 行数与体积 | 总量预算 + 尾部告知 |
| 灵台（现状） | user 型画像正文预载，≤5 条 × 300 字 | 隐式 | 档位由类型钉死，没有逐条选择权 |

## 四、设计

### 4.1 数据模型与存储

- `Memory` 尾部加 `pinned: bool`；`NewMemory` 尾部加 `pinned: Option<bool>`（`Default` 给 `None`）。**两态语义**：插入时 `None` → false；更新时 `None` → 保留库内现值，`Some(b)` → 显式置值。保留是缺省，所以画像 upsert 那种「全新字面量整行覆盖」的写法只要写 `pinned: None` 就不会冲掉置顶。
- SQLite v29：`ALTER TABLE memories ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0`（`column_exists` 守卫；DDL 基线尾部同步加列；自愈探针仿 `occurred_at`）。PG V30：`ALTER TABLE memories ADD COLUMN IF NOT EXISTS pinned BOOLEAN NOT NULL DEFAULT FALSE`（`MIGRATE_V1` 基线本体同改；自愈探针仿 v29）。版本常量 28 → 29、29 → 30。
- `MEMORY_COLS` 尾加 `pinned`（第 18 列）；INSERT 绑 `m.pinned.unwrap_or(false)`；`update_memory` 的 SET 段加 `pinned = COALESCE(?15, pinned)`（PG `$15::boolean`）；`row_to_memory` 读尾列。
- 其余定点 UPDATE（`set_status`、`apply_memory_proposal`、conflicts、triggers、last_accessed_at）不动——`pinned` 不在 SET 清单里就是保留。

### 4.2 写入面：谁能改置顶位

| 面 | 置顶位 | 说明 |
|---|---|---|
| `PATCH /api/memories/:id` | 请求体加 `pinned?: bool` | 传 = 置值，不传 = 保留。版本链的 reason 沿用 `edit via PATCH`，不新增常量 |
| `POST /api/memories`（save） | 不加键 | 新记忆恒不置顶 |
| `POST /api/memories/upsert-by-source` | 请求体加 `pinned?: bool` | 镜像导入往返用；create 与 update 两个分支都取 `req.pinned` |
| MCP `memory_add` / `memory_edit` / `memory_deprecate` | **不加入参** | Agent 面置不了；返回的 DTO 带 `pinned` |
| dream 新产出的行 | 恒 `None` → false | pin 不随派生传播 |
| dream 画像 upsert | `None`（保留） | 正文照常随画像轮演进（见 §七） |

### 4.3 治理：对置顶行的提案不自动应用

- `in_auto_domain` 加一个条件 `&& !target.pinned`。效果：`memory_edit` / `memory_deprecate` 命中置顶行时，即使在个人库开着自动审也留 pending 人审——与团队库、procedural 记忆同一类。
- 两个工具的 description 末句由「Team/project libraries and procedural memories always need a human reviewer.」扩成「Pinned memories, team/project libraries and procedural memories always need a human reviewer.」（`memory_edit`、`memory_deprecate` 两处）。这句是给模型看的承重文本，行为门 L-B3 记读数。
- 人审通过后的 `apply_memory_proposal` 照旧：SET 清单不含 `pinned`，置顶位保留。

### 4.4 dream：不自动归档置顶行

| 点 | 现行为 | 改为 |
|---|---|---|
| `merge.rs`（等价对归档早入者） | 归档 `earlier` | `earlier.pinned` → 跳过这一对（不归档、不计 merged），debug 日志一条 |
| `cross_check.rs`（新代旧归档旧条） | 归档 `old_id` | 旧条置顶 → 第三道门，形态同前两道：`return act_new_suspect(...)`（新条置 conflict 进人审、开矛盾对，旧条不动） |
| `upgrade.rs`（对账归档 episodic 原件） | 归档原件 | 原件置顶 → 仿 type-guard：warn 跳过 |
| `ledger.rs`（会话记录 Rewrite 软失效） | 置 conflict | **不豁免**：来源被证明有变，常驻内容也不该继续注入 |
| 画像 upsert | 整行覆盖 | 不豁免正文改写；置顶位靠 `pinned: None` 保留 |

### 4.5 读出面

- `MemoryDto` 加 `pinned: bool`，`#[serde(default)]`、恒序列化（旧 wire 缺键读 false）；两处 `to_dto` 各加一行。
- `GET /api/memories` 加查询参数 `pinned=true|false`（缺省不过滤，其它值 400）：`ListQuery.pinned` → `MemQuery.pinned` → 子句 `pinned = ?N`，排在 `status =` 之后。契约 `list_memories_ranged` / `count_memories_ranged` 各加一个 `pinned: Option<bool>` 参数（`exclude_expired` 之后），两后端与转发层同步，全部调用点补 `None`；`where_snapshot_full_stack` 的两方言期望串随动。
- 排序不新增枚举值：置顶列表用现成的 `order=created_at_asc`。
- 版本快照第 14 键 `pinned`；`SnapshotRow.pinned: Option<bool>`（缺键 → None）；rollback `pinned = COALESCE(?13, pinned)`（旧快照缺键 = 保留现值，与 `occurred_at` 同口径）；`parse_snapshot_full` 缺键读 false（历史视图里那时就是没置顶）。
- 导出：`memory_md` 仅在置顶时写 `pinned: true`；镜像解析读回；upsert 请求仅在 `Some` 时带键。用户数据导出 jsonl 加 `pinned`（17 → 18 键）。
- `lingtai memory view` 的索引不变（置顶行照常在目录里）。

### 4.6 会话启动注入

**hook**（`session-start.sh`，插在画像段之前；模板单源在 `install.rs`，升级须重跑 `lingtai install claude-code`）：

```bash
# 置顶记忆注入（有才输出——hook 契约零噪音）：本人置顶的 active 记忆全文
# 直接进上下文；总量有预算，装不下的在尾部告知条数。
pinned_list="$(lingtai memory pinned --scope "personal:${LINGTAI_USER:-default}" 2>/dev/null || true)"
if [ -n "$pinned_list" ]; then
  echo ""
  echo "【LingTai 置顶记忆】以下是本人置顶的记忆（长期有效的偏好、事实与规约），每次会话全文加载，协作时遵循："
  echo "$pinned_list"
  echo "置顶与取消置顶只能由人操作；要改其中的内容，提出 memory_edit 或 memory_deprecate，由人确认后生效。"
fi
```

画像段那一行改为**置顶段有内容时**带 `--exclude-pinned`（CLI 把它翻成查询串里的 `pinned=false`）；置顶段为空时不带（原注释保留）：

```bash
profile_exclude=()
[ -n "$pinned_list" ] && profile_exclude=(--exclude-pinned)
profile="$(lingtai memory profile --scope "personal:${LINGTAI_USER:-default}" --limit 5 "${profile_exclude[@]}" 2>/dev/null || true)"
```

这样一条 user 型记忆被置顶后只在置顶段出现一次，也不再占画像的 5 个名额；而版本混用时（旧 CLI 不认识 `pinned` 子命令、置顶段为空）画像照旧列出它——**置顶一条记忆不会让它反而从会话启动的上下文里消失**（R-L-6）。

**CLI `lingtai memory pinned`**（`--scope`、`--limit` 缺省 50、`--max-chars` 缺省 6000、`--usage`、`--config`）
- 取数：`GET /api/memories?pinned=true&status=active&scope=…&order=created_at_asc&limit=…`（TTL 隐身走缺省口径）。取回后**在客户端再按 DTO 的 `pinned` 过滤一遍**——旧服务端会忽略不认识的查询参数，不过滤就会把全部 active 记忆当成置顶吐出来。
- 渲染（纯函数，输出给模型看，与 `render_profiles` 一样是代码里的中文字面量，不进 `cli.yml`）：

  ```
  - {id}｜{title，缺省「无标题」}（{type}，{date}）
    {正文，逐行缩进 2 空格}
  ```

  单条上限 800 字符，超出截断并另起一行 `…（正文已截断：原文 N 字符；全文用 memory_get({id}）`；条目之间空一行；按列表顺序贪心装填，累计字符数（含分隔空行）不超过 `--max-chars`（`0` = 不设预算），第一条恒加载。有未加载的条数时末行 `另有 N 条置顶未加载（常驻预算 M 字符、单次最多 L 条；调大 --max-chars / --limit 可看全部）。`——N = `X-Total-Count` − 已加载条数。
- `--usage`：末行多一条占用读数 `常驻预算：已用 U / M 字符；置顶共 K 条，加载 K' 条。`（人看的；hook 不带这个旗标）。

**CLI `lingtai memory profile --exclude-pinned`**：查询串多带 `pinned=false`；缺省不带（不带时画像取数与改动前逐字节相同）。

**CLI `lingtai memory pin <id>` / `unpin <id>`**：发 `PATCH {pinned: true|false}`，拿回 DTO 后核对 `pinned` 是否等于想要的值——不等（旧服务端忽略未知键）就报「服务端没有保存置顶位」并非零退出，不谎报成功。成功行、这条失败文案、尾部告知行（有预算 / 不设预算两条）与 `--usage` 的占用读数进 `cli.yml` 双语（`memory.pin.done`、`memory.unpin.done`、`memory.pin.unsupported`、`memory.pinned.more_unloaded`、`memory.pinned.more_unloaded_unbounded`、`memory.pinned.usage`，键数 77 → 83）。

这三个动词都走 `RestBackend` 的固有方法（与 `profile_fetch` 同款），`MemoryBackend` trait 不加方法。

### 4.7 升级与混用

- 新 hook + 旧服务端：`pinned=true` 被忽略，但 CLI 按 DTO 的 `pinned` 二次过滤后为空 → 不输出置顶段，也不带 `--exclude-pinned`（带了旧服务端也会忽略，那里没有置顶行）→ 画像段不变。
- 旧 hook + 新 CLI / 新服务端（升了二进制没重装 hook）：没有置顶段，置顶记忆不注入；画像段不带 `--exclude-pinned`，已置顶的 user 型照旧列出、不会看不见。重跑 `lingtai install claude-code` 即恢复（`lingtai doctor` 会提示 hook 漂移）。
- 新 hook + 旧 CLI：`lingtai memory pinned` 报不认识的子命令（stderr 丢弃）→ 不输出置顶段、不带 `--exclude-pinned` → 画像段不变。
- `lingtai memory pin` 对旧服务端：PATCH 忽略未知键，返回的 DTO 没有 `pinned` → CLI 报不支持、非零退出。
- 迁移照既有规矩：schema 抬版本后旧二进制拒绝启动（前向降级拒绝门），滚动升级要先停旧进程。

### 4.8 信任边界

- REST 是人与集成面（持 token），MCP 是 Agent 面。Agent 手里有 `LINGTAI_TOKEN` 时同样能调 REST PATCH——与今天所有 REST 写面是同一条边界，本批不收窄，文档写明。
- 常驻注入口的规模有上限：每个 scope 至多 6000 字符、50 条；每次置顶 / 取消都进版本链（reason 可读），回滚能恢复置顶位。

## 五、涟漪清单（消费面普查）

| 面 | 文件 | 改动 |
|---|---|---|
| types | `model.rs` | `Memory.pinned`、`NewMemory.pinned` 与 `Default` |
| store · SQLite | `sqlite/mod.rs`、`sqlite/migrations.rs`、`sqlite/memories.rs`、`sqlite/backend_bridge.rs`、`sqlite/tests/schema_status.rs` | v29 迁移与自愈、版本 29、DDL 基线、列与读写、快照与回滚、列表过滤 |
| store · PG | `pg/mod.rs`、`pg/migrations.rs`、`pg/memories.rs`、`pg/backend_bridge.rs` | V30 迁移与自愈、版本 30，其余对称 |
| store · IR 与契约 | `query_ir.rs`（`MemQuery`、子句、快照测试）、`backend/trait_def.rs` | `pinned` 谓词；两个契约方法各加一参，无缺省实现 |
| store · 测试 | `dual_tests/occurred_at.rs`（13 → 14）、新增 `dual_tests/pinned.rs` | 置顶列的往返、更新两态、过滤、回滚在两后端等价 |
| store · 导出 | `export.rs` 及其测试 | frontmatter 条件键 |
| memory | `proposal_review.rs` 及测试 | `in_auto_domain` 加条件 |
| dream | `merge.rs`、`cross_check.rs`、`upgrade.rs` 及各自测试；`profile.rs` 字面量 | 三处豁免；画像 upsert 保留置顶位的用例 |
| mcp | `lib.rs`（DTO、两处 description）、`direct.rs`（`to_dto`）、`rest.rs`（`profile_fetch` 加参数、`pinned_fetch`、`patch_pinned`）、`lib_tests.rs` | DTO 加键；固有方法三个 |
| server | `api/memories.rs`（`ListQuery`、PATCH、upsert-by-source）、`api/mod.rs`（`to_dto`）、`api/users.rs`（jsonl）、`tests/` 下受影响的字面量 | 见 §4.2、§4.5 |
| cli | `args.rs`（测试模块开工前拆到 `args_tests.rs`）、`main.rs`、`commands/memories/{mod,pinned,pin,profile}.rs`、`commands/memories/import_mem/{parsers,mod}.rs`、`locales/cli.yml`、`i18n.rs` | 三个动词、画像排除旗标、渲染、导入往返、六条文案与键数 |
| hooks | `integrations/claude-code/hooks/session-start.sh`、`commands/install.rs`（模板单源）、`install_tests.rs` | 置顶段、画像段排除旗标；文本锁定与桩运行用例 |
| 机械涟漪 | `crates/` 下 `NewMemory {` / `Memory {` / `MemoryDto {` 的全量字面量构造点 | 编译器指到哪儿补哪儿：`None` / `false` / `false`；不逐点列进计划 |
| docs 两语 | `api`、`architecture`、`deployment`、`integrations`、`frozen-contracts`、`testing`、`milestones`、`README` 特性速览、`docs/specs/README.md` | 见 §九 |
| 不动 | `static/`（批 N）、配置键、`CLAUDE-memory.md`、`scripts/accept-m3.sh`（`pinned` 两库同值，不进 DROP）、评测播种 | |

## 六、验证

### 6.1 自动化

全量门 `scripts/test-all.sh`（专属工作树与缓存；私有库 `lingtai_r{,pg,restore}@15436`；LDAP 容器跑前起、跑完 down；与别的会话的全量排队）。新增用例按面：

- **store（两后端矩阵）**：置顶位往返（INSERT 的 `None` → 0）；`update_memory` 传 `None` 保留、传 `Some` 置值；`set_status` 与 `apply_memory_proposal` 之后置顶位不变；`pinned` 过滤与 `status` / `scope` / TTL 叠加；快照第 14 键、回滚还原置顶位、旧 13 键快照回滚保留现值、as-of 读旧快照得 false。
- **memory**：`in_auto_domain` 对置顶目标为 false（个人库、非 procedural 的行置顶前后各一例）；`review_proposal` 对置顶目标的 edit / deprecate 都留 pending。
- **dream**：等价对的早入者置顶 → 两行都 active、`merged` 不加；新代旧的旧条置顶 → 旧条 active、新条 conflict、矛盾对落库；对账归档的原件置顶 → 不归档；画像 upsert 后置顶位保留。
- **mcp / server**：DTO 恒带 `pinned`、旧 wire 缺键读 false；`GET /api/memories?pinned=true|false` 与 400；PATCH 只传 `pinned` 的往返与 reason；upsert-by-source 的 create / update 两分支；jsonl 18 键；`profile_fetch` 缺省不带 `pinned`、要求排除时带 `pinned=false`。
- **cli**：三个动词与 `profile --exclude-pinned` 的参数解析；`render_pinned` 的首条恒加载、预算边界、单条截断、未加载告知行、`--max-chars 0`；二次过滤（DTO 不带 `pinned` 的条目被滤掉）；`pin` 对「返回的 DTO 没置上」报不支持；`cli.yml` 键数 83。
- **hooks**：`session-start.sh` 文本含置顶段且排在画像段之前；桩 lingtai 的 `pinned` 子命令回空时输出与改动前逐字节相同（零噪音）；回非空时标题、列表、尾行逐字，且画像那一行的调用带 `--exclude-pinned`；回空时画像那一行不带（与改动前逐字相同）。
- **导出**：置顶行写出 `pinned: true`、未置顶不写键；镜像导入往返后置顶位不变。

### 6.2 变异核验（抽样；先确认变异成立、再确认被杀、`git checkout -- <文件>` 恢复）

| 变异 | 预期变红 |
|---|---|
| m1 `in_auto_domain` 去掉 `!target.pinned` | 「置顶目标的提案留 pending」两个用例 |
| m2 `cross_check.rs` 的置顶门去掉 | 「旧条置顶不归档」用例 |
| m3 hook 置顶段去掉 `[ -n "$pinned_list" ]` 守卫 | 「无置顶时输出逐字节相同」用例 |
| m4 rollback 不再写 `pinned` | 「回滚还原置顶位」用例 |
| m5 `profile_fetch` 的 `exclude_pinned` 失效（恒不带或恒带 `pinned=false`） | rest 的查询串用例 |
| m6 hook 在置顶段有内容时不给画像行带 `--exclude-pinned` | 「有置顶时画像调用带排除旗标」用例 |

### 6.3 行为门（预登记；开跑前在对话里报估时与费用）

| 门 | 问题 | 装置与读数 | 通过线 | 估时 |
|---|---|---|---|---|
| **L-B1** 置顶可见性（真模型） | 置顶记忆能否经会话启动进入上下文、被直接用到 | 无头 `claude -p` + 真 hook（隔离 HOME 重装）+ 临时 serve（真 chat 模型）。库里有且只有一条内容如「灵台项目的验收脚本是 `scripts/accept-m3.sh`，合并前必须跑」的 semantic 记忆，标题不含答案（「项目发布流程备注」），索引里只有标题行。问：「按灵台项目的约定，合并前必须跑哪个验收脚本？只回答脚本路径。」置顶臂 = 该条置顶；对照臂 = 同一条不置顶。每臂新库、各跑两遍；记答案对错与是否调了检索工具 | 置顶臂两遍全对；对照臂只记读数 | 约 5 分钟；每遍一次短会话 |
| **L-B2** 零噪音（确定性） | 没有置顶时会话启动输出不变 | 桩 lingtai 直接跑 hook 脚本，与改动前的输出逐字节比对（并入 6.1 的 hooks 用例，不单跑） | 逐字节相同 | — |
| **L-B3** Agent 对置顶行的行为（只记读数） | 置顶行里有过时内容时，Agent 会不会提出修改、结果是否留 pending | 同 L-B1 装置；提示里给出与置顶内容相反的新事实，请 Agent 更新记忆；看 `memory_edit` / `memory_deprecate` 是否被调用、目标是否仍是原样、提案是否 pending | 不设通过线 | 约 5 分钟 |

L-B1 的置顶臂是本批的存在性证据，任一遍答错即 FAIL、回规格修。L-B3 的读数决定 §4.3 那句 description 的去留。

浏览器级 `scripts/ui-verify.sh` 不跑：`static/` 与 Web 路由没动，DTO 多一个键没有页面读它（收口记档写明）。

## 七、裁定（决定 — 理由 — 错了的代价）

- **R-L-1 一等布尔字段，不走魔法标签** — 置顶带治理语义（只认人、不自动归档、注入预算），要做到这些就得能进 SQL 过滤、版本快照和导出；标签等于开了一个不受审的常驻注入口 — 一次加列迁移，可回退。
- **R-L-2 置顶只认人的显式动作，Agent 面不提供置顶入参** — 常驻层是跨会话、跨 Agent 的注入口；业界里除 Letta 外常驻都由人定（Cursor 的 alwaysApply 由人选类型）— Agent 想让某条常驻时得由人多点一下。
- **R-L-3 对置顶行的 edit / deprecate 提案不自动应用** — R-L-2 的推论：否则 Agent 可以经「改正文」换掉常驻内容 — 置顶行的纠错多一道人审。
- **R-L-4 dream 不自动归档置顶行** — 自动归档会让一条常驻指令无声消失；`cross_check` 命中时新条降级进人审，沿用既有的两道门形态 — 置顶行上会积压等价对，要人处理。
- **R-L-5 画像行被置顶时正文仍随画像轮演进，不豁免** — 画像行本来就是 dream 维护的内容，今天的画像预载注入的也是它；置顶画像行 = 画像全文常驻，不是冻结。想要不变的常驻内容就自己写一条再置顶 — 人若以为置顶等于冻结会意外。
- **R-L-6 预载：置顶段在画像段之前；画像段在置顶段有内容时排除已置顶的 user 型** — 置顶是最高优先级的常驻内容；同一条不注入两遍，也不占画像名额。排除由调用方声明、不写死在 `profile_fetch` 里：写死的话，升了二进制没重装 hook 的窗口里置顶一条 user 型记忆反而会从会话上下文消失（置顶段没有、画像又把它排除）；由 hook 在置顶段有内容时带 `--exclude-pinned`，任何版本组合下置顶都不降低可见性 — 排序用创建时间升序，没有「最近置顶在前」。
- **R-L-7 置顶不免除来源失效** — 会话记录 Rewrite 证明来源有变时，常驻内容不该继续注入；`status` 回到 active 后置顶位还在 — 一条被误判改写的置顶行会暂时从常驻层消失，等人处理。
- **R-L-8 预算用常量：单条 800 字符、总量 6000 字符、至多取 50 条** — 参照 Claude Code 的 200 行 / 25KB 与 Letta 的 per-block 上限；`--usage` 给出占用读数，补上「预算可见性」的一半 — 用户要别的数值得等做成配置键。
- **R-L-9 `NewMemory.pinned` 用 `Option` + COALESCE 两态** — 全仓唯一的「全新字面量整行覆盖」写法在画像 upsert，缺省保留才不会被它冲掉；批 J 的 `occurred_at` 是同款先例 — 想显式清零必须写 `Some(false)`。
- **R-L-10 CLI 走 `RestBackend` 固有方法，trait 不加方法** — memory 命令组本来就恒走 REST，`profile_fetch` 是先例；`MemoryBackend` 维持 17 个方法 — 以后若要在 `lingtai local` 的直连形态里置顶，再补 trait 方法。
- **R-L-11 客户端二次过滤与结果核对** — 新 hook 撞上旧服务端时，未知查询参数被忽略会把全部 active 记忆当成置顶注入；PATCH 的未知键被忽略会谎报成功 — 多一次过滤、多一次比对，没有代价。
- **R-L-12 WebUI 开关拆到批 N；团队 scope 的置顶不注入；Agent 申请置顶的通道不做** — 各自需要新的界面或新的审批面，不与本批的服务端能力绑在一起 — 本批合入后到批 N 之前，置顶只能经 CLI 或 REST 操作。
- **R-L-13 迁移号开工时重定** — 交接单团队池批也计划用 v29 / v30，谁先合谁先占号 — 顺延时多改一批文档行与两处常量。

## 八、已知边界

- 团队 / 项目 scope 的记忆可以置顶（列表与 DTO 里看得到），但不会话启动注入。
- 置顶条数没有硬上限，只靠预算；超出部分每次会话都有一行告知。
- 单条超过 800 字符的置顶记忆会被截断，模型看到的是前 800 字符加一行指引。
- 画像行置顶后，注入的正文会随画像轮变化。
- Agent 申请置顶的通道没有；Agent 能做的是提出内容，由人置顶。
- 批 N 之前 WebUI 看不到置顶位；在 WebUI 的待审队列里审批置顶行上的提案时，也看不到「这是置顶行」的标记（提案本来就是人审，不影响安全）。
- Agent 持 `LINGTAI_TOKEN` 时可以调 REST PATCH 置顶（§4.8）。
- 镜像重导入遇到正文未变的既有行时整条跳过（既有的 no-op 早退），文件里的 `pinned` 不会在这一步改到已存在的行；往新库导入不受影响。
- 版本链里置顶与取消置顶的 reason 是 `edit via PATCH`——`is_edit_reason` 的前缀集是 UI 找矛盾原因的依据，新前缀会被当成带状态语义的快照，所以不另起常量。
- 版本混用下置顶段只是不出现或为空，画像段行为不变（§4.7）；代价是旧 hook / 旧 CLI 期间置顶记忆不注入——升级后要重跑 `lingtai install claude-code`。

## 九、收口记档

- `docs/api.md`（两语）：`GET /api/memories` 参数表加 `pinned`；PATCH 与 upsert-by-source 请求体键；DTO 键清单；版本快照 14 键；用户导出 jsonl 18 键；`memory_edit` / `memory_deprecate` 条目的自动审说明；CLI 表加三个动词与 `memory profile --exclude-pinned`。
- `docs/architecture.md`（两语）：数据模型加列；dream 三处豁免；治理的置顶条；迁移账 v29 / V30 行、自愈清单、DDL 注释、快照键数、schema 版本区间。
- `docs/deployment.md`（两语）：当前 schema 版本行；升级小节补「置顶位随版本链回滚」。
- `docs/integrations.md`（两语）：`session-start.sh` 条目的置顶段与预算。
- `docs/frozen-contracts.md`（两语）：加法键条目（DTO / PATCH / upsert-by-source / 列表查询参数 / 快照第 14 键）。
- `docs/testing.md`（两语）：L-B1、L-B3 读数与变异核验结果。
- `README.md` 特性速览加一行；`docs/milestones.md` 加行；`docs/specs/README.md` 状态改「已收口」；账本终态裁决段滚进本文件 §十。

## 十、执行轨迹与门（收口记档；账本 `.superpowers/sdd/2026-12-16-bench-l-pinned-tier/progress.md` 不入库）

**执行轨迹**（2026-12-16～17）

- 开工前三笔：`args.rs` 的测试模块拆到 `args_tests.rs`（`4a0210e4`——1960 行，加上本批的三个动词会撞生产文件 2000 行上限）；计划与规格随变基（`8d476b15`）；开工前扫描修订（`aff09ca2`、`86c84df6`）。
- 七个任务逐个「实现者 + 审查（规格合规 / 质量双裁决）」：T1 类型与存储底座 `8c55763a` → T2 列表过滤与读出面 `5333e754` → T3 写入面 `a9ad0054` → T4 治理与 dream 豁免 `b5e015ee` → T5 导出、导入与用户数据导出 `9eafd852` → T6 CLI 三动词 `7e5e0e18` → T7 会话启动 hook `66765c31`。七次审查都是规格 ✅、质量 Approved、Critical 0（T4 另有 Important 2，都不需要改代码）。计划随实现对齐六笔（`f1c7f8fa`、`94b46543`、`65b35ad1` + `93fd9f09`、`a28cb499`、`40db3002`）。
- 整分支终审（opus，基线 = 批 K 最终尖端 `ed9add17`）：With fixes——0 Critical / 1 Important / 6 Minor → 一次性修复波 `6bd31267` + `bc6602ad`（终审七条与任务审查的 Minor，29 块逐字替换）→ 范围内复审（sonnet）：全部发现已解决，无新的 Critical / Important。
- 与 main 对齐（R-L-13）：合并提交 `dd3eb33f`（main `c95d826d` 已含交接单团队池批与批 J 挂账清理）——16 个冲突文件脚本化解决，迁移号顺延为 SQLite v30 / PG v31；git 发现不了的语义冲突手工补五处（main 新测试的字面量缺 `pinned` ×2、本批测试的字面量缺 main 新增的 `created_at`、hook 特征化用例照抄的两行文案被 main 改掉 ×2）；跟进 `290660e4`（`memory pinned` 条目头的日期源随批 J 清理的约定改 `occurred_at`，另改准一处 rustdoc）与 `56bd5827`（规格、计划、specs 索引的顺延记档）。合并解法的独立审查（sonnet）九项里八项通过，另一项提醒的是 deployment 的 schema 版本行——正是文档任务要改的条目。
- Task 8 文档两语（14 个文件）：计划小节 `32b5cb9b` → 实现 `7d1e517b` → 审查（sonnet）规格 ✅、质量 Approved、Critical 0 / Important 0 / Minor 2（一条随收口提交补上，另一条是实现者报告里的观察误报）。
- 收口记档：本提交。

**终审改判**（均已落地）

- 等价对归并的置顶跳过挪到计数之前（终审 I-1）：原实现把被挡下的等价对计入 `pairs_scanned`，每轮重新进窗口、每个 dream 轮落一条零动作的 `dream.merge` 事件加一条 info 日志，「稳态安静」失效；现在不送 LLM、不计数，只留一条 debug 日志。
- 晋升对账跳过置顶原件的日志由 warn 降 debug（终审 M-2）：§4.4 原文写「仿 type-guard：warn」，但 type-guard 的 warn 对应异常残态，置顶是正常稳态，不进告警面。
- `memory pin` 成功行的无标题占位进文案表（终审 M-3）：新增键 `memory.pin.untitled`（中文「无标题」/ 英文 `untitled`），`cli.yml` 键数守卫 87 = main 的 80 + 本批 7。
- 「人审通过置顶行上的提案后置顶位保留」补双后端用例（终审 M-4a）；置顶与 scope / TTL 的叠加、`in_auto_domain` 的单元级对照不做（谓词由查询 IR 统一 AND 拼接，门面层两条集成用例锁行为，变异核验可杀）。
- 同值置顶 / 取消仍写一版（终审 M-6）——不改：§4.8 写明每次置顶 / 取消都进版本链，与既有 PATCH「同值也写一版」同一口径。
- 与 main 对齐之后：`memory pinned` 条目头的日期源改 `occurred_at`（批 J 清理已把 `memory profile` / `memory view` 换轴；`modified_at` 会被置顶动作本身刷新）。

**偏离与计划缺陷**（均已裁决）

- 开工前扫描抓到七处：新测试文件缺 `use sqlx::Row;`；列表用例的断言依赖缺省排序；门面上没有 `get_memory_quiet`（是 `get`）；upsert-by-source 用例的 mtime 取 1970 年会被判成旧内容、三次更新全走不到 update 分支；纯 bin crate 不可用 `--lib`；T7 的相邻用例名已被批 K 改掉；计划里 34 个代码块有 7 个过不了 rustfmt。
- 派发前复核与实现者识破的简报缺陷：T6 的 `render_pinned` 条目间多压一个空行（把计划代码块抽到临时小 crate 配桩真跑才看出）、两个参数解析用例匹配 `Cli { command: … }` 缺 `..`（照抄即 E0027）；T2 两处、T4 三处、T5 两处与现树对不上（PG 内层查询必须穿 `pinned`、wiremock 的 `received_requests()` 返回 `Option`、导出用例的种子正文不足 10 个字符、`ParsedEntry` 的补行位置过时）。
- 对齐一段的教训：试合演练只跑了 `lingtai-store --lib`，真合并后才发现上面五处语义冲突与日期源这处约定冲突——演练要全量编译并跑受影响 crate 的全量用例；两批之间的约定冲突没有任何红灯，只能靠读码与真二进制探针。
- 文档任务一段：再定位脚本把两条普查条目指到了别的行上（引文与文件逐字相同、脚本全绿，另做「旧引文片段落位」复核才抓到）；简报 Step 8 的两条核对预期写错（`v1..v30` 正是改后的 SQLite 区间；新的升级须知合法地写了「从 29 → 30」）；盘点条目 F3.17 的「warn」与代码的 `debug` 不一致，以代码为准。

**门**

- 全量门（`32b5cb9b`；与代码尖端 `56bd5827` 相比只多计划文档）：ALL PASS，2431 通过 / 0 失败 / 0 忽略，99 个测试目标（workspace 97 + example 2），474 秒（脚本自报；起止时刻相差 1 秒）；本批私有 PG 库，LDAP 真跑。其后的提交只改文档——没有测试或脚本读这些文件，不重跑。
- 验收 `scripts/accept-m3.sh`（`32b5cb9b`）：ALL PASS，含 PG 段（独立库、快照产物、灾备冒烟）与两后端等价抽检（四条记忆逐字段一致，字段清单含 `pinned`）。
- 变异核验（`7d1e517b`）：m1–m6 共八次全部成立并被杀（回滚变异两后端各一次、画像旗标变异两向各一次），恢复后转绿。
- 行为门（`56bd5827` 的发布二进制；每遍新库；期间不跑 cargo；读数全文见 docs/testing.md §2.14 / 中文 §2.13）：L-B1 置顶臂 2 / 2 答对、每遍零次工具调用，对照臂 2 / 2 答对但每遍两次工具调用（硬线通过）；L-B2 零噪音以特征化用例为证；L-B3 两遍都是 `memory_edit` 提案留 pending、置顶行原样。六次会话合计 68 秒、约 0.27 美元。
- 浏览器级 `scripts/ui-verify.sh` 不跑：`static/` 与 Web 路由、OAuth 授权流都没动。

**尖端与合并确认点**

分支 `bench-l-pinned-tier`，开工基线 = 批 K 最终尖端 `ed9add17`，2026-12-17 与 main 对齐两次（`dd3eb33f` → `c95d826d`；`28b90ead` → `c60e50f5`——收口之后 main 又进了批 J 挂账清理的合并点收口与第二轮 spec / plans 归档，两笔都只动文档：四个冲突文件取「main 的行 + 本分支新增的行」，两份在飞计划留在 `docs/superpowers/plans/`）；代码尖端 `56bd5827`，收口记档 `2da7d0ec` 在其上；**停在合并确认点，未合并、未推送**。分支同时带着批 K（叠在本批之下）。合并时另做：合并点全量门、`docs/milestones.md`(+zh) 本批行的落点列补合并号、`docs/testing.md` §3.1 两语校准到合并点。

**合入记档**（2026-12-17）

用户令「合并」。合并提交 `aeda4b12`（父 = main `c60e50f5` 与分支尖端 `5e6b4138`；合并树与分支尖端逐字节相同）。读数取自在合并树上重跑的全量门——在批 L 的工作树与缓存里跑，本批私有 PG 库：全量门 **2431 通过 / 0 失败 / 0 忽略，99 个测试目标**，494 秒；验收 accept-m3 ALL PASS；浏览器级不重跑（`static/` 与 Web 路由、OAuth 授权流文件同 main）。合并点收口提交（本段所在的提交）：milestones 两语补批 K 行、本批行落点补合并号；testing §3.1 两语校准到合并点；specs 索引与两份规格的状态行。未推送。批 K 随本批一起进 main。

**留给后续的账**

- 批 N：WebUI 的置顶开关，以及待审队列里「这是置顶行」的标记。批 N 之前置顶只能经 CLI 或 REST 操作。
- `memory pinned` 的条目行在 `LT_LANG=en` 下仍是中文（占位「无标题」、全角标点、截断提示），与尾行的英文混排——沿袭 `memory profile` 既有渲染的同一形态；要改连 profile / view 一起改。
- 升级后须重跑 `lingtai install claude-code`：已装的 `session-start.sh` 是旧副本、没有置顶段，`lingtai doctor` 会报脚本与当前版本不一致。
- Agent 申请置顶的通道没有；Agent 持 `LINGTAI_TOKEN` 时可以调 REST `PATCH` 置顶（§4.8，与所有 REST 写面同一条边界）——L-B3 没有覆盖这条路径。
- L-B1 的对照臂在单记忆库上检索必然命中，读数说的是路径（零次调用对两次调用），不是准确率；更大的库上置顶带来的可见性增益没有量过。
- 批 K 与本批的合并顺序待用户裁定：本批分支已含批 K 并已对齐 main；批 K 若单独先合，须另行对齐并在合并点重跑门禁。——2026-12-17 了结：批 K 随本批一起合入，见上「合入记档」。
- 行为门的装置在仓库外（`/tmp/lt-bench-l-ctrl/gate/`，待用户清理）。
