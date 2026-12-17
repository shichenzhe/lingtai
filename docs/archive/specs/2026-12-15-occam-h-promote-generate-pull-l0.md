# 奥卡姆批 H：promote 降可选、generate 收缩、`pull` 与 L0 退役、类型写入意图

> 开工日期 2026-12-15；分支 `occam-h-promote-generate-pull-l0` 自批 D′ 尖端 `4d805d3c` 叠放（批 B–G、D′ 都停在合并确认点，未合入 main）。
> 状态：已收口，停在合并确认点（未合入 main、未推送；执行细节与读数见 §八）。

总账 [`2026-12-12-occam-program.md`](2026-12-12-occam-program.md)：拆批 #7（Agent 选 semantic/feedback 类型负担多余、schema 不动）、#9（promote 根因是 MCP 团队权限，G → H）、#16（generate / pull / L0 各半：个人域多余）；批次表 H 行「promote 降可选，generate 收缩，`pull` 与 L0 退役，类型写入意图（依赖 G）」；跨批裁定 1（退役即删 + frozen-contracts 例外档案）、6（generate 只留 agents-md 与 claude-md）、8（批 B/C 后调度器不设门）。批 G 已补上团队权限（根因消除），批 D 已把 skill-md 移出 generate。事实底稿 `/tmp/lt-occam-h-research/facts.md`（只读研究代理对 `4d805d3c` 全量核验，控制者七处承重断言抽样亲核通过）。

## 一、事实（读码核实，行号对 `4d805d3c`）

**H1 promote**：`PASS_ORDER` 六项、promote 尾位（`lingtai-dream/src/lib.rs:19`）；pass 实现 `promote.rs` 1334 行（`promote_pass:488`，结构性零资格短路 `:523-528`）；调度唯一消费 `dream_sched.rs:306` 循环、`promote=false` 门 `:497`。六配置键 `config.rs:427-453`、缺省 `:1026-1031`（`promote=true` / `promote_scan=500` / `promote_confidence_floor=0.7` / `generalize_confidence_floor=0.8` / `generalize_require_approval=true` / `promote_dedup_sim=0.6`）。事件 `dream.promote` 进 `/api/audit` 白名单（`api/audit.rs:91`）与 kind 目录（`kind_catalog.rs:326-330`）；**`/api/stats` dream 段六键不含 promote**（`api/mod.rs:484-491`）；webhook 订阅制、无固定清单（`webhook_sched.rs:319-326`）。指针族 `lt:promote:` / `lt:generalize:` 的消费面（MCP `memory_get` / `source_view` 描述与实现、UI `memory-detail.js:127/139`）是**读旧记忆**的面——pass 关闭后历史指针仍要能解析。测试 `dream/tests/promote.rs` 16 测、`config/tests.rs:917` promote=false 零漂移、`dream_sched` 两测；`testing.md:124` 评测臂须显式关 promote。hook 与 CLAUDE-memory.md 不点名 promote。

**H2 generate**：`GenerateTarget` 四值（`args.rs:722-737`）、`GenerateArgs:379-419`（finetune 三键 `:407-415`）；`run` 三臂分派（`generate.rs:184-361`）；`generate.rs` 3173 行、36 测（agents 18 / claude 3 / cursor 5 / finetune 2 / L0/handoff/shared 8）。消费面：`accept-m3.sh:208-210` 用 agents-md（不受影响）；`docs/recipes/finetune-bge-m3.md` 消费 finetune-data；import 侧 `--format` 含 `cursor-rules | agents-md` 是**反向读取面**（`parsers.rs`），与 generate 是否还产出无关。

**H3 pull + L0**：`pull.rs` 852 行 16 测（含 3 条真 serve e2e）；`Command::Pull`（`args.rs:69`、`main.rs:113`）；`[client] shared_cache_dir` 五处（`settings.rs:75/85/205/207/229-232`，未知键报文五键并列 `:207`）。`CLAUDE-memory.md:10` 点名 `<shared_cache_dir>/MEMORY.md` 离线 fallback（install 嵌入的是文件内容、随文件走）；hook 三脚本零引用。`list_all_active` 另被 `import_mem/mod.rs:244` 消费——list-active 面独立于 pull 存亡。L0：`session_summary.rs` 446 行（`[gen] l0` 三态 handler）；`/api/l0` 路由（`api/mod.rs:195`）；**`[gen]` 段唯一消费方就是 `/api/l0`**（`config.rs:331-333` 注释明说）；`gen_cache` 表 v7（sqlite `migrations.rs:145-152` + 自愈、pg `:100`）；契约三方法 `recent_session_transcripts`（`trait_def.rs:526`）与 `get_/set_gen_cache`（`:566/:570`），生产消费单点 = session_summary（全仓 grep 核实，余为两后端实现与测试替身 `graph_hits.rs:1189-1229`、`hybrid.rs:5376-5408`）；metrics `pass="l0"`；**前端 `static/` 零调用**。L0 唯一产品消费 = generate 头部段「## 最近会话摘要（L0·未经审核）」（`generate.rs:10、233-239、575-596`）。配置键 `gen.l0(true)` / `l0_sessions(8)` / `l0_lines(15)`（两模板 + `configuration.md:264-266`）。

**H4 类型**：`MemoryType` 五值单点（`types/model.rs:7-37`）；MCP `memory_add` 的 `type` **必填**（`lingtai-mcp/src/lib.rs:733-737` 无 serde default、描述 `:943`、direct 校验 `direct.rs:661`）；REST `POST /api/memories` 缺省 episodic（`memories.rs:1064`）；CLI `memory add --type` 缺省 episodic（`add.rs:22`）。encode 的服务端定类先例：白名单只放 `user`/`feedback`，`semantic`/`procedural` 不对 LLM 开放（升格治理，`encode.rs:338-344`）。feedback 残留消费（批 B spec:33 裁定保留）：检索过滤三面、UI 五值下拉与标签、profile 聚合输入——本批不动。

## 一之二、业界对标（来源档次如实标注）

| 项 | 业界做法 | 本仓现状 | 差距 | 修正 |
|---|---|---|---|---|
| 记忆固化 pass 的缺省 | Mem0 的记忆固化是显式管线按需调用；Letta/MemGPT 的核心是自管理记忆块，不缺省跑「episodic → semantic 升格」的 LLM pass（知识面，未读原文） | promote 缺省开——个人部署每轮 dream 都花 chat 调用，收益要 project/team 映射与 ACL 配齐才兑现 | 团队价值真实、个人域纯成本 | 缺省翻 false（能力保留、显式开） |
| 记忆产品导出面 | Cursor rules 官方形态是用户手写目录（知识面）；微调数据出口属数据工程、不属记忆产品核心面（知识面） | generate 四 target 里两个非记忆面 | 冗余出口 | 按跨批裁定 6 收到两 target |
| 离线快照副本 | Mem0 / OpenMemory 无「定期拉全量到本地树」的离线面（知识面）——离线场景业界走「客户端本地库」路线 | `lingtai pull` 拉 OKF 树快照 + CLAUDE-memory.md 引导离线 fallback | 单人场景记忆中枢就在本地（serve 在 127.0.0.1），快照只在远端 serve + 断网时有用，而那场景 REST/hook 全断、副本也只会越来越陈旧 | 退役即删 |
| 会话摘要段 | 生成产物带「最近会话摘要」头无业界对应物（检索摘要 | 内部加速段，无独立消费者） | `/api/l0` + `[gen]` 三键 + `gen_cache` 表 + generate 头部段 | 面大用窄 | 退役即删 |
| 写入侧类型选择 | MCP 记忆类工具业界实现多为无类型或单类型入参（知识面）；类型分层是服务端治理概念 | `memory_add` type 必填——把服务端治理概念压给 Agent 选 | 负担 | 参数可选、缺省 episodic、描述引导省略 |

## 二、目标与非目标

**目标**

1. **H1**：`dream.promote` 缺省 `true → false`（能力保留、显式开）；六键全保留；pass 代码、事件、指针族、audit/kind/webhook 面、UI 全不动。
2. **H2**：generate 删 `CursorRules` 与 `FinetuneData` 两 target（枚举值、args 字段含 finetune 三键、分派臂、渲染/生成函数、对应测试）；只留 agents-md 与 claude-md；`docs/recipes/finetune-bge-m3.md` 删除。
3. **H3**：`lingtai pull` 退役即删（命令、`[client] shared_cache_dir` 键、16 测、CLAUDE-memory.md 离线 fallback 段）；L0 退役即删（`session_summary.rs`、`/api/l0`、`[gen]` 段三键、契约三方法 + 两后端实现 + 测试替身转发、generate 的 L0 头部段、相关测试）；`gen_cache` 表停用不删（批 C `memory_edges` 先例）；`list_all_active` 面保留。
4. **H4**：MCP `memory_add` 的 `type` 改可选、缺省 `episodic`（与 REST / CLI 对齐）；工具描述改为引导省略（升格归 dream 管线）。schema、枚举、检索过滤、UI 不动。
5. 文档两语随动 + frozen-contracts 例外档案 + 升级须知。

**非目标**

- 不删 promote pass 的任何代码/事件/指针解析面（只翻缺省）。
- 不动 `list_all_active` 面、import 侧 `--format` 的 `cursor-rules` 读取（反向面）。
- 不动 `MemoryType` 枚举、feedback 的读面与 UI、profile 聚合输入。
- 不拆 `generate.rs` 的结构（收完后自然瘦身，重构不在本批）。
- 不加新配置键、不做迁移删表。

## 三、设计

### 3.1 H1 promote 缺省翻转

- `config.rs:1027` `promote: true` → `false`（注释随动）；其余五键与 `validate_dream_promote_floats` 不动。
- dream_sched 的 `promote=false` 门（`:497`）即全部行为面：循环照跑（跨批裁定 8）、其余 pass 不受影响——`config/tests.rs:917` 的 promote=false 零漂移测试已锁此语义。
- `dream/tests/promote.rs` 的 16 测与 `dream_sched` 两测的夹具**显式置 `promote: true`**（防返工规约：夹具显式置所需状态，不依赖全局缺省）。
- 评测臂（`testing.md:124`「评测臂须显式关 promote」）与 eval 代码里的显式关照旧成立（幂等）；eval 文档句随动为「缺省已关、无需显式」。
- 升级须知：缺省部署升级后 promote 不再自动跑；要保留显式设 `dream.promote = true`。

### 3.2 H2 generate 收缩

- `GenerateTarget` 删 `CursorRules` / `FinetuneData` 两值（`args.rs:722-737`）；`GenerateArgs` 删 finetune 三键（`:407-415`）。`--project` / `--machine` / `--agent` 三键**保留**——核过消费面：`fetch_project_shared:611`（项目共享段）与 `fetch_handoff_digests:835`（交接单摘要段）都在保留的 agents-md / claude-md 合并臂里消费它们。
- `generate.rs`：删 CursorRules 臂（`:302-319`）、`write_cursor_rules:1039`、`render_cursor_rule:1082`、FinetuneData 臂（`:320-358`）、`gen_finetune_data:393`、`finetune_chat_cfg:367` 与三键常量；合并臂（agents-md / claude-md）不动。
- 测试：删 cursor 5 测、finetune 2 测；`args.rs` 解析测试改判（两值 clap 拒绝、finetune 键 clap 拒绝——沿批 D `skill-md` 拒绝测试先例 `:1201-1202`）。
- `docs/recipes/finetune-bge-m3.md` 整文件删除（其唯一价值链是 finetune-data）。

### 3.3 H3 pull + L0 退役

- **pull**：删 `pull.rs`、`PullArgs`、`Command::Pull`、`main.rs:113` 分发；`settings.rs` 删 `shared_cache_dir`（字段/缺省/set 分派/show/消费五处，`:207` 未知键报文五键并列 → 四键）；CLAUDE-memory.md 删 `:10` 离线 fallback 段（副本不再有生成者）；相关 locales 键（若有 pull 专属键）随动删除（键集守卫随动）。
- **L0**：删 `session_summary.rs`、`/api/l0` 路由、AppState 的 gen 装配（`lib.rs:76/118`、`run.rs:682`、`run.rs:344` 热刷新、`llm_settings.rs` 四处 gen_chat 面）；删 `GenCfg` 与 `[gen]` 段解析（两模板的 `[gen]` 段、`configuration.md` §12.9-2 两语）；契约删 `recent_session_transcripts` / `get_gen_cache` / `set_gen_cache`（`trait_def.rs`）+ sqlite/pg 两实现 + `gen_cache` 自愈块 + 测试替身转发两处；`gen_cache` 表停用不删（不加迁移）。generate 删 L0 头部段（`fetch_l0:584`、`:233-239` 渲染、`:10` 注释）与 3 条 L0 测。
- `lingtai-server/tests/session_summary.rs`（8 测）与 `tests/llm_propagation.rs` / `tests/hot_reload.rs` **整文件删除**——核过：后两者的命题是模型接入设置的热刷新与跨进程传播，但取证面唯一同步消费者就是 `/api/l0` 的 gen_chat 槽（两文件的全部断言调用要么是 `/api/l0` 要么是设置保存/读的铺垫）；热刷新机制本身保留（chat / embed / rerank 槽照旧），其单测面 `llm_settings.rs` 内 7 个用例仍在。
- **存量配置锐边**（沿批 F 删键先例，报键名启动失败）：服务端带 `[gen]` 段、客户端带 `shared_cache_dir` 键的存量配置升级即失败并报键名——升级须知两处都点。

### 3.4 H4 类型写入意图

- `MemoryAddParams.r#type` 加 `#[serde(default = ...)]`（缺省 `"episodic"`）+ schemars default；direct 校验链不动（`from_str` 照走）。
- 工具描述 `:943` 改为引导省略的口径：省略 = episodic；`semantic` 的升格由服务端 dream 管线负责、Agent 不必也不宜自行标注；`user` 画像事实与 `procedural` 流程记忆按需。描述文本变化属通告式 wire 变化（frozen-contracts 记档）。
- REST / CLI 已缺省 episodic，不动；schema、枚举、`memory_search` type 过滤、UI 不动。

### 3.5 文档随动

- `architecture.md`（两语）：L2 九 pass 描述里 promote 的缺省口径、L0/gen_cache/`/api/l0` 的段落与表行、`pull` 的提及面。
- `api.md`（两语）：CLI 表 `pull` / `generate` 行（两 target）、REST `/api/l0` 条目、指标族 `pass="l0"` 行、MCP `memory_add` 的 type 描述。
- `configuration.md`（两语）：`[gen]` 段三键行删、`dream.promote` 缺省值改 false、`client.shared_cache_dir` 行删。
- `integrations.md`（两语）：离线共享缓存节（§5）删或缩为「无离线副本」一句、pull 提及面、§7/§8 双语闭环里 generate 的口径。
- `README`（两语）：特性速览里若有 pull/离线副本提法随动。
- `frozen-contracts.md`：例外档案四条（generate 两 target、`pull` 命令、`/api/l0` 路由与 `[gen]` 段、`shared_cache_dir` 键）。
- `docs/deployment.md`（两语）：升级须知新条（promote 缺省关、`[gen]` / `shared_cache_dir` 存量配置启动失败、重装 hook 无涉但 CLAUDE-memory.md 规范段变了要重跑 install）。
- `docs/testing.md`（两语）：评测臂 promote 显式关的口径、pull 系列 e2e 记档行随动。
- 总账与 specs README 的 H 行、`docs/specs/` 索引。

## 四、涟漪清单

- **dream**：`config.rs` 缺省 + 注释；`tests/promote.rs` 夹具显式 promote=true；（promote.rs 本体不动）。
- **cli**：`args.rs`（GenerateTarget 两值、GenerateArgs finetune 键、Pull 变体与 PullArgs、解析测试）、`main.rs`（Pull 分发）、`generate.rs`（两臂与函数、L0 段、测试）、`pull.rs` 整删、`config/settings.rs`（shared_cache_dir 五处）、locales（pull/generate 专属键若有）。
- **server**：`session_summary.rs` 整删、`api/mod.rs` 路由、`lib.rs`/`run.rs` 装配、`llm_settings.rs` gen_chat 面、`config.rs` GenCfg、`static/js/stats.js` 不动（promote 不在 stats 六键；`/api/dream/runs` 回放面保留——opt-in 后仍有数据面）、测试三处（session_summary 删、llm_propagation/hot_reload 改判）。
- **store**：`trait_def.rs` 三方法删、sqlite/pg 实现 + 自愈块删、测试替身两处删。
- **mcp**：`lib.rs` MemoryAddParams + 描述。
- **types**：不动。
- **文档/接入物**：§3.5 清单 + `CLAUDE-memory.md:10` 段删 + `docs/recipes/finetune-bge-m3.md` 删 + `scripts/`（accept-m3 不受影响，核对即可）。
- **frozen-contracts**：例外档案四条。

## 五、验证

- 定向：dream/cli/server/store/mcp 受影响套件 + clippy + fmt（控制目录 `/tmp/lt-occam-h-ctrl/verify.sh`）。
- **H-G1（确定性门）**：① `memory_add` 省略 type → 落 episodic（MCP direct 集成测试新增一例）；② promote 缺省 false 的 config 缺省断言（`config/tests.rs` 改判）+ 夹具显式 true 下 promote.rs 16 测全绿；③ `[gen]` 段 / `shared_cache_dir` 键进存量配置 → 启动失败报键名（沿批 F 先例的两例）；④ generate `--target cursor-rules` / `finetune-data` clap 拒绝、`lingtai pull` 不再是合法子命令。全部确定性，不设真模型门（本批无 LLM prompt 语义变化——L0 与 promote 是删除/缺省翻转，均有确定性证据面）。
- 全量门 `scripts/test-all.sh` + 验收 `accept-m3.sh` 按常规（私有库）。浏览器级：`static/` 不动（stats.js 不在本批面），不触发。
- 变异核验：对「promote 缺省翻转让某测试误绿」做一次抽样变异（把缺省改回 true 跑 config 缺省断言应红）。

## 六、裁定

1. **promote 缺省翻 false、能力保留**（R-H-1）。总账判「未补齐」的根因（MCP 团队权限）虽已由批 G 补上，但 pass 的收益兑现前提（project/team 映射 + ACL 配齐 + chat 模型在场）在个人与缺省团队部署里普遍不成立，缺省开 = 每轮 dream 的 chat 成本零收益；业界记忆产品的固化管线均为显式按需（知识面）。保留代码与事件面：历史 `lt:promote:` 指针仍要解析、已配好的团队一行配置即可开回。错了的代价：已依赖缺省 promote 的团队升级后升格停止——升级须知点名，一行配置恢复。
2. **generate 收到两 target、finetune 配方删除**（R-H-2）。跨批裁定 6 既定；cursor-rules 产出与用户手写目录重复、finetune-data 是数据工程出口非记忆面；import 反向读取面保留（读别人家的文件与自家产出无关）。错了的代价：个别用户重训自有嵌入模型少一条现成出口——git 历史可找回配方。
3. **pull 与 L0 退役即删、`gen_cache` 停用不删**（R-H-3）。离线副本的适用面（远端 serve + 断网 + 只读）与本仓「serve 即本机/局域」的主形态错位，且副本只会陈旧；L0 是 generate 的内部加速段、无独立消费者（前端零调用）。表停用不删沿批 C `memory_edges` 先例（迁移账零负担）。错了的代价：真断网远端场景失去只读副本——记为已知代价（业界亦无此面）。
4. **MCP `memory_add` type 可选化而非枚举收窄**（R-H-4）。三写入面缺省对齐（episodic）；类型分层是服务端治理概念（encode 先例：semantic/procedural 不对 LLM 开放），Agent 自选 semantic 是负担且与 promote 升格冲突。schema/检索/UI 不动（批 B 裁定保留 feedback 读面）。错了的代价：想显式写 semantic 的 Agent 仍可写（参数保留）——语义引导靠描述。
5. **升级须知四点合一**（R-H-5）：promote 缺省关、`[gen]` 段与 `shared_cache_dir` 键存量配置启动失败报键名、generate 两 target clap 拒绝、`/api/l0` 404——通告式破坏统一记 frozen-contracts 例外档案。

## 七、已知边界与欠账

1. promote 缺省关后，`/api/dream/runs` 的 promote 回放段在缺省部署恒空（UI 面保留——opt-in 部署仍有数据）。
2. `gen_cache` 表停用不删：磁盘上留空表；后续批次如彻底清 migrations 再议。
3. CLAUDE-memory.md 离线 fallback 段删除后，规范文件不再提离线场景——断网时 hook 的静默降级（零噪音契约）仍生效，规范不另写「断网怎么办」（如实告知用户即可）。
4. 业界对标三条标「知识面」未读原文——若用户复核发现 Mem0/Letta 有缺省开固化的反例，裁定 1 的依据降级为「本仓成本读数」仍成立（chat 调用 × 每轮 dream 的成本面独立于业界）。
5. 模型接入设置热刷新 / 跨进程传播的 **REST 级行为测试**随 `/api/l0` 消失（两测试文件整删）：机制保留、`llm_settings.rs` 7 个单测仍在，但「保存后槽位即时换新」不再有端到端取证面——若后续需要行为级回归，用 dream 面或 `lingtai doctor` 面另立（记欠账）。
6. locales 若有 pull/generate 退役面专属键（如 `gen.l0_unavailable`），随动删除并过键集守卫——计划期逐键盘点。

## 八、收口记档

**执行形态**：控制者 + 五任务子代理（Task 1/2/3/5 sonnet、Task 4 haiku；每任务独立任务审查，Task 2 审查拦下 1 Critical、Task 1 审查拦下 2 Important、Task 5 审查附条件 2 Important——全部修复后收口）。

**提交序列**（分支 `occam-h-promote-generate-pull-l0`，自批 D′ 尖端 `4d805d3c` 线性叠放）：`44466283` 规格 → `709bc53d` 计划 → `ab43bd6c` Task 1 promote 缺省 → `a8ce74c6` Task 2 L0 服务端与 store（77 文件 +209/−2486）→ `6e6fbfd1` Task 3 CLI 面（17 文件 +179/−2124）→ `202bbd1a` Task 4 MCP type 可选 → `b3f07fa0` Task 5 文档（22 文件 +187/−277）→ 收口记档一笔。

**执行中的改判与裁定**：
- Task 1：两件参考件 promote **值**随缺省翻 false（参考件冻结测试所迫，走审查方案 A）；报告的「lib 全量已覆盖」读数不成立——修复回合先取两红证据再修（166+2 → 168/0）。简报 Step 4 夹具前提与代码不符（16 测直调 promote_pass 不经配置），零夹具改动。
- Task 2：迁移走降级路径（gen_cache DDL 留账、自愈块删——删 DDL 会炸 purge 级联/迁移表清单/truncate 三面）；两模板 [gen] 段被参考件测试逼出提前删；**研究断言「recent_session_transcripts 生产消费单点」被证伪**——ingest 侧六处读回换 list_transcripts，任务审查逐处判定语义等价（成员性断言不依赖排序、purged 过滤保持、生产幂等走 dream_state 水位）；审查拦下 mcp 替身转发漏删（Critical，实现者验证面恰好不含 lingtai-mcp——**派发镜头教训：契约变更先跑 workspace 级编译面再提交任务**）。
- Task 3：补修 Task 2 波及的 13 处 CLI 测试 AppState 构造；`--epochs` 键名是计划猜错（按实际 finetune 三键写）；locales 删 10 键非 7（多删 3 个孤儿 ft_*，好于计划）。
- Task 5：规格 §3.1「eval 显式关照旧成立」断言被证伪（eval 无自带 promote 注入），文档按代码事实写；审查补修两处 grep 盲区残留（api 热刷新槽列表 L0 chat、configuration [client] 行离线缓存，两语 4 行）。
- 「计划与简报逐字文本落笔前对码」本批再添四例（断言消息流程词、夹具前提、--epochs 键名、eval 断言）——已滚动进项目记忆。

**读数**（2026-12-16，尖端 `b3f07fa0`）：
- **H-G1 确定性门四例全绿**：promote 缺省断言 2 测、`[gen]` 段拒绝 1、`shared_cache_dir` 键拒绝 1、clap 拒绝组（含 `lingtai pull`/两 target/finetune 三键四例）12 测、`memory_add` 省略 type 落 episodic 1 例。
- **变异抽样**：缺省临时改回 true → `dream_promote_defaults_off` FAILED（杀）→ 还原 → 绿、树干净。
- **全量门** `scripts/test-all.sh`：**2319 / 98 测试目标 / 0 失败 / 0 忽略**，rc=0（批 D′ 2361 / 101：目标 −3 恰对应三个删除的服务端测试文件〔session_summary 8 测 / llm_propagation 2 / hot_reload 2〕；用例净 −42，主要删除组 = 上述 12 + pull 16 + generate 收缩 10，新增 8 例拒绝/缺省/省略面）。
- **验收** `scripts/accept-m3.sh`：ALL PASS（私有库 `lingtai_rpg`）。
- 浏览器级不触发（`static/` 零改动——stats.js 明确不在本批面）。

**已知边界补记**：模型接入设置热刷新/跨进程传播的 REST 级行为测试随 `/api/l0` 消失（机制保留、`llm_settings.rs` 7 单测仍在，记欠账 §七.5）；`gen_cache` 表留账停用；`docs/recipes/finetune-bge-m3.md` 已删（git 历史可寻）。

**升级提醒**（已载 deployment 升级须知）：① `dream.promote` 缺省关——要保留显式设 `dream.promote = true`；② 服务端配置带 `[gen]` 段、客户端配置带 `shared_cache_dir` 键的存量部署升级即失败并报键名（删这两处再启动）；③ `lingtai pull` 子命令与 `generate --target cursor-rules|finetune-data` 不再合法；④ `GET /api/l0` 404；⑤ CLAUDE-memory.md 规范段变了（离线 fallback 条删除）——重跑 `lingtai install claude-code` 刷新已装副本。

**停在合并确认点**：未合入 main、未推送。合并顺序 B → C → D → E → F → G → D′ → H。合并时随动：specs README 与总账行、docs/testing.md 标准句已随本批收口更新；frozen-contracts 例外档案第 10 条已载。
