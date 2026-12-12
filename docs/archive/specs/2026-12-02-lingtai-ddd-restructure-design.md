# 灵台 DDD 全面重构 spec（2026-12-02）

状态：已裁定，待实施（方案甲：逐域搬家、单批成型）。
上游输入：2026-12-02 全库认知成本评估（四路深读 + 横切量化，结论已归档本 spec 附录 A）。

## 0. 背景与动机

全库认知成本评估结论：项目「行为纪律极好、结构纪律极差」——97 个里程碑 additive 沉积、
从未结构性还账，形成四类系统性税：

1. god-object：`StoreBackend` 127 方法（backend.rs:1412）横跨 ~16 领域，约 57 个方法生产
   调用方 ≤1、8 个为 0；`Lingtai` 门面 ~90 方法三种角色；serve/api.rs 6026 行 64 handler
   零分域；cli eval.rs 8020 行六轴纠缠；mcp/lib.rs 2233 行生产五职责。
2. 双后端乘法器：pg/sqlite 逐子句手工镜像（连契约注释两份），跨切改动 ×2~×4。
3. 考古注释税：生产代码 4644 处 M/R 编号注释，解引用依赖 8.7MB 过程账本；git 历史仅
   50 commit。
4. 命名化石与职责错位：audit/audit_write、l0.rs、upsert_transcript 三连、dream pass
   顺序真相在 serve、五鉴权形态跨 4 文件拼图等（详见附录 A）。

灵台未对外发布——无外部兼容负担，是做一次性结构还账的窗口。

## 1. 裁定记录（2026-12-02 用户裁定）

| # | 裁定 |
|---|---|
| D1 | 注释：**平衡清洗**——删 M/R 编号考古与历史叙事；保留非显然「为什么」≤3 行；深语义迁 docs |
| D2 | 冻结面：**全面解除**——archive 无用脚本删；CLI 命令名、MCP 工具名、config.example.toml 等按业界成熟实践与设计原则全部可动（未发布） |
| D3 | 测试：**真冗余 + 参数化**——顺序铁则：全部结构批完成、每批全绿后，最后一批才精简测试 |
| D4 | 划域粒度：**按业界经验不考虑改动量**——全面 crate 重划 |
| D5 | 实施路径：**方案甲（逐域搬家、单批成型）**——每域一批建 crate+搬移+拆文件+清洗+命名对齐，test-all 全绿即合并 main；任何文件只动一次 |

## 2. 目标态：限界上下文 → crate 拓扑（6 → 12）

```
依赖方向：只准向下
lingtai-types      共享内核：领域模型/状态机转移表/枚举/错误/ScopeSel/TimeRange/指针族（零 IO 依赖）
lingtai-store      存储基础设施：Backend 契约 + sqlite/pg 双实现 + Repository 视图 + 方言 IR + 迁移
lingtai-llm        LLM 端口：chat/chat_small/embed/rerank/vision trait + OpenAI 兼容实现
───────────────── 核心域 ─────────────────
lingtai-memory     记忆与底账：写入策略（pending 政策/提案 apply/软失效联动）、版本链、事件账
lingtai-search     检索：SearchEngine + SearchTuning、BM25/向量/RRF/重排/改写/transcript 通道
lingtai-dream      提炼：11 pass + common + PASS_ORDER 单点
───────────────── 支撑域 ─────────────────
lingtai-graph      实体图谱（GraphBackend 三实现，平移）
lingtai-identity   用户/token/OAuth AS/LDAP/ACL/scope/团队（策略链）
lingtai-ingest     采集适配层（现状健康，平移；仅补 mod.rs 导航注释）
───────────────── 供给面 ─────────────────
lingtai-mcp        MCP 工具层（schema 单源保留；分模 + 重命名）
lingtai-server     组合根：REST 分域 + Web UI + 调度器骨架 + webhook + 备份
lingtai-cli        bin：名词-动词子命令树
```

红线：identity 不得依赖 search/dream；dream 不得依赖 server/mcp/cli；除 server/cli 外
任何 crate 不得依赖 mcp/server。`Lingtai` 门面 struct 名退役。

## 3. 存储层设计（批 2/3）

### 3.1 Repository 视图取代 god-trait

```rust
pub struct Store { inner: Arc<dyn Backend> }
impl Store {
    pub fn memories(&self) -> MemoriesRef<'_>;      // ~20 方法
    pub fn transcripts(&self) -> TranscriptsRef<'_>;
    pub fn users(&self) / acl() / events() / conflicts() / handoffs()
    pub fn webhooks() / entities() / triggers() / dream_state() / vectors() / compliance()
}
```

- 视图方法一行委托到 `inner`；`Backend` 契约 trait 收归 crate 内部（impl 块按域分组）
- **窄视图 = 编译期封装**：组合根只注入各域需要的视图（dream 拿不到 webhooks()）
- 无需 trait upcasting / MSRV 变更
- 孤儿方法清点落地：8 个零生产调用撤下（等价测试改走视图或 inherent）；≤1 调用方者降为
  视图便捷方法

### 3.2 方言 IR

```rust
pub struct MemQuery { types, statuses, scopes: Vec<ScopeSel>, not_scopes,
                      time: TimeRange, visibility, ttl_only, limit, offset }
fn build_where(q: &MemQuery, d: &dyn Dialect) -> WhereClause   // 单份实现
pub trait Dialect { placeholder / text_cast / bool_lit / 时间列绑定 }
```

- M48 四通道可见性谓词（20 行三重子查询 × 两侧 6 处）→ 两侧 DDL 各建一次
  `v_scope_visible(owner)` 视图，SQL 模板从 Rust 消失
- purge 级联 → 共享有序表清单常量
- 迁移折叠两段式：`v0 → 顺序执行全序列` / `v==max → 自愈` / 其余 bail（逐条先验证空库幂等）
- **双后端等价铁则不变**，等价测试全部保留

## 4. 核心域设计

### 4.1 lingtai-memory（批 5）
- `Lingtai` 解散：写入策略 → `MemoryService` + `LedgerService`；检索归 search；图邻域归
  graph；导出/快照归 store compliance 视图
- 事件常量统一一种前缀，收敛 `events.rs` 单点
- `MemoryStatus` 转移表落 lingtai-types（`transition_allowed()` + 单测矩阵；SQL 守卫不动）

### 4.2 lingtai-search（批 6）
- `SearchEngine { tuning: SearchTuning, index, transcript_index, embedder, reranker }`
- 20 个 `set_*` → 一个 `SearchTuning` struct，组合根一次赋值
- `hybrid_search_inner`（427 行）拆子函数，显式 `SearchPlan` 传递：
  改写→时间档合并→通道分派→双路召回→RRF→精排→附加通道→过滤回写

### 4.3 lingtai-dream（批 7）
- 抽 `common.rs`：owner↔scope 映射族 + LLM JSON 解析工具（迁出 encode.rs）
- 改名：`audit_write.rs → cross_check.rs`、`audit.rs → audit_pass.rs`
- **PASS_ORDER 常量单点**（dream 本体定义，dream_sched 消费），pass 总表入 lib.rs

### 4.4 lingtai-identity（批 9）
- auth_mw 九段判定 → `Vec<Box<dyn AuthStep>>` 显式有序链；M76 双插身份块提
  `inject_identity`
- 放行路径表与路由挂载同源声明
- OAuth AS / LDAP JIT / users 表 = 身份供给三模块；对外 `Authenticator::verify() -> Identity`；
  五形态叠加关系 crate 文档一图讲清

### 4.5 graph/ingest/llm（批 8/10/4）
- graph 平移对接视图；ingest 平移不动；llm 自 core/llm.rs 独立成 crate（端口分文件）

## 5. 供给面重命名（D2 解冻）

### 5.1 CLI 名词-动词树

```
服务与接入   serve | local | login | config | doctor | install | uninstall
记忆         memory add · memory search · memory get <id> · memory view
             memory import · memory export
底账         session ingest
索引与目录   embed | skills | due
同步         watch | pull
研发         generate | eval
```

| 旧 | 新 |
|---|---|
| save | memory add |
| search | memory search |
| get | memory get |
| index（读视图） | memory view |
| index --skills | skills |
| index --due | due |
| import | memory import |
| export | memory export |
| gen | generate |
| ingest | session ingest |
| 其余 11 个 | 不动 |

`--config` 一旗三义随 args struct 化收编为各子命令显式旗标。
args.rs → main.rs → commands/ 三层手动转发改为 `#[derive(clap::Args)]` struct 直传。

### 5.2 MCP 工具重命名表

| 旧 | 新 |
|---|---|
| mem_add | memory_add |
| mem_search | memory_search |
| mem_get | memory_get |
| mem_edit | memory_edit |
| mem_deprecate | memory_deprecate |
| mem_feedback | memory_feedback |
| mem_capture | session_capture（底账原文——两写入路首次在名字上分流） |
| mem_source | source_view（指针追源，跨两域） |
| mem_ack | reminder_ack |
| skill_list / skill_read | 不动（对齐 MCP 协议 skills 面） |

schema 单源（#[tool] + schemars）保留；加「加工具检查单」文档 + 双形态覆盖测试
（遍历工具 × {Direct,Rest} 断言无「未实现」bail）。仓库内两 backend 的 trait 方法一律
**不写缺省实现**（编译期强制）。

### 5.3 REST 与配置
- REST 路径不加 `/v1`（未发布无负担；发布时再加是向后兼容操作）；api.rs 拆
  `api/{search,memories,transcripts,handoffs,conflicts,dream,users,admin,events}.rs`
- config.example.toml 转为**真实参考配置**（业界惯例：全键 + 缺省值 + 注释解释）；
  冻结测试 `example_config_effective_keys_frozen` 改写为「全部文档化键可解析 + 缺省值
  与代码缺省一致」断言

### 5.4 脚本与接入物
- scripts/archive/ 全删（含 accept-m1 永冻结条款解除）；lib.sh 退役；accept-m3 保留为
  唯一活跃验收，随各批滚动更新（解冻后允许修改，记 SDD 账本）
- integrations/claude-code/ hooks 三脚本与 settings 模板随 CLI/MCP 批同步更新

## 6. 注释与文档政策（D1 平衡清洗）

- **删**：全部 M/R 编号引用与历史叙事；装配序长注释（改代码结构表达）；两侧重复的
  wire 论证段；「零漂移/逐字节一致」套话复读
- **留**：pub API rustdoc ≤3 行（是什么 + 非显然为什么）；函数体内非显然逻辑 1-2 行
- **迁**：双后端深语义（TimeRange 归一/TOCTOU/ceil-floor）→ docs/architecture.md，代码留
  一行指针
- 清洗随各域批就地完成（与搬移同批，不二次 churn）
- 每批滚动更新对应 docs 板块（双语）；批 14 出 `docs/milestones.md`（M1→M97 一行摘要）

### 6.1 CLAUDE.md 同步植入设计原则/设计模式/代码规范

批 0 改写 CLAUDE.md 冻结契约段时，同步植入三节新规范（批 14 终版全量校准）：

**设计原则**：限界上下文 = crate 边界（§2 拓扑与依赖红线：identity 不依赖 search/dream、
dream 不依赖 server/mcp/cli、组合根唯一 = server/cli）；单一职责硬上限（生产文件 <2000 行、
对外 pub trait ≤20 方法）；lingtai-types 零 IO 依赖；新增能力先定归属域再动代码。

**设计模式**（本仓既定用法，新代码沿用）：Repository 视图（store.memories() 窄视图注入，
禁止跨域视图透传）；Strategy（SqlDialect / AuthStep 链）；Template Method（调度器
spawn_tick_loop 骨架）；Schema 单源（#[tool]+schemars，direct/rest 只实现不重复声明）；
等价测试参数化矩阵（case 单份 × 两后端）。

**代码规范**：注释 = D1 留/删/迁三规则（rustdoc ≤3 行、无编号考古、深语义进 docs）；
命名 = CLI 名词-动词、MCP 域前缀（memory_*/session_*/source_*/reminder_*/skill_*）、
事件常量单一前缀、两后端 schema 版本常量显式异名（如 SQLITE_SCHEMA_VERSION）；store
契约新方法一律不写缺省实现（编译期强制两形态覆盖）；测试测行为不测私有细节；用户可见
文案双语 + locales 键集守卫测试随动。

## 7. 测试精简（批 14，D3）

判据：① 同行为重复断言合并 ② 测私有细节者改测行为或删 ③ 孤儿方法测试随删
④ 双后端等价测试收敛参数化矩阵（case 单份 × 两后端） ⑤ eval 77 个 flag-parse 组合
测试表驱动化。目标总量 −15~25%；关键域删前删后 llvm-cov 抽核覆盖率不降。

## 8. 批次计划与验收门槛

```
批0  解冻与清场（CLAUDE.md 冻结契约段改写 + 植入设计原则/设计模式/代码规范三节（§6.1）、
     scripts/archive 全删、lib.sh 退役）
批1  lingtai-types
批2  lingtai-store ⅰ（契约+双实现搬入+视图化+孤儿清点）★最大批
批3  lingtai-store ⅱ（方言 IR+v_scope_visible+迁移折叠）
批4  lingtai-llm
批5  lingtai-memory
批6  lingtai-search
批7  lingtai-dream
批8  lingtai-graph
批9  lingtai-identity
批10 lingtai-ingest
批11 lingtai-mcp
批12 lingtai-server（api 分域+run() 三段+调度器骨架+l0→session_summary+ui 收尾）
批13 lingtai-cli（名词-动词树+args struct 化+eval 拆轴）
批14 收尾（测试精简+docs 全量滚动+milestones.md+CLAUDE.md 终版）
```

每批门槛：worktree 流程（SDD 规约）· test-all rc=0（colima 容器先起，2h 时限）·
clippy --workspace --all-targets -D warnings · fmt --check · accept-m3 e2e 绿 ·
该域 docs 滚动 · SDD 账本记录。

## 9. 风险与缓解

| 风险 | 缓解 |
|---|---|
| 批 2/3 视图化+方言 IR 触面最大 | 等价测试矩阵全程护航；批内分小 commit（搬移/视图/IR 各一） |
| eval 批评测语义漂移 | 评测报告键与消融臂行为锁定；批前后各跑一次代表性评测比对读数 |
| MCP/CLI 重命名牵动 hooks/验收脚本 | 集中在批 11/13，integrations 与 accept-m3 同批滚动 |
| 双语文档/i18n 键漏更 | locales 键集守卫测试随批更新（现状已有同类测试） |
| git blame 断裂 | 已裁定接受；考古靠 .superpowers/sdd 归档保留（不删） |
| 覆盖率下降 | 批 14 llvm-cov 抽核门槛 |

## 10. 验收指标（终态）

- test-all rc=0（全量绿），accept-m3 绿
- 生产代码无 M/R 编号注释残留（允许的例外：无）
- 最大生产文件 < 2000 行；对外 pub trait 无 >20 方法者
- CLI 树高 ≤2；MCP 工具名与 5.2 表一致
- 双后端等价测试全绿且参数化收敛完成；测试总量降 15-25%
- 新人定位典型改动点 ≤30 分钟（附录 A 基线：eval 半天、鉴权跨 4 文件）

## 附录 A：认知成本评估要点（2026-12-02）

四路深读（core/serve/cli/mcp+dream+ingest）+ 横切量化，核心数字：177K 行 Rust（55K 测试）；
StoreBackend 127 方法；Lingtai ~90 方法；api.rs 6026 行；eval.rs 8020 行；4644 处 M/R
注释；pg 8.3K + sqlite 7.5K 生产行手工镜像；sqlite SCHEMA_VERSION=25 vs pg=26。发现清单
与逐项证据见当日会话报告（要点已内化到本 spec 各节）。
