# M102 写入原子化抽取（R4-D1）+ session JSONL 图像 VLM 回填（R4-D2）—— 设计 spec

- 分支：`m102-atomic-extract`
- backlog：round4 §四 b21（R4-D1 主项 + R4-D2 按裁定 4 捆绑收官——多模态三步走 M70→M87→M93→M102）
- 前置事实：b16 encode-quality 评测臂与 b17 LLM 计量基座已就位（LlmMeter 进程级全局 static，任意 ChatClient 实例自动计入 `/api/stats` llm_usage 段）

## 一、R4-D1：memory_add 原子化抽取（默认关）

### 1.1 语义与哲学边界

一段长文本经 LLM 拆解为 N 条自包含原子事实（**拆分非覆盖**）：产物逐条走既有 pending/auto-approve 门，原文行不落库（mem0 式写入面拆分；round3 §八「只 ADD、不覆盖、失效不删除」哲学遵守——无任何覆盖/删除语义）。

失败即回退：LLM 调用失败 / 响应非法 / 有效事实 <2 条 → 原文单条直通现状路径（fail-open，`trigger_dropped` 先例哲学——宁可原文勿丢弃勿阻断写入）。

### 1.2 配置（[governance] 三键，additive 缺省零漂移）

| 键 | 缺省 | 语义 |
|---|---|---|
| `extract_on_add` | `false` | 主开关；false = 零行为零漂移 |
| `extract_min_chars` | `200` | 触发下限（body 字符数 `chars().count()`——中文场景按字符）；低于阈值原文直通不调 LLM |
| `extract_max_items` | `8` | 单次抽取条目上限；LLM 返回超限截断前 N 条（话痨防御，不报错）；钳 [1,32] |

双重闸（wire_query_rewriter 先例）：开关开 **且** `[llm.chat]` 在场才注入；chat 缺失单次 warn（降级铁则不报错）。

### 1.3 归属域与注入形态

- **归属 lingtai-mcp**（写入面能力；`lingtai-llm` 依赖已在 Cargo.toml；依赖红线不触碰——mcp 已依赖 llm，不新增 dream/server 依赖）。新文件 `crates/lingtai-mcp/src/extract.rs`。
- **注入 = builder setter**（`DirectBackend::with_extractor(Option<Arc<AddExtractor>>)`）：`new()` 全参签名不动，serve `run()` 构造后链式注入；`with_defaults` 与数十处测试调用点零改动。
- serve 侧接线：`extract_on_add && cfg.llm.chat` → `ChatClient::new` + 超时收紧（30s，QUERY_REWRITE 先例）→ `Arc<AddExtractor>` → `with_extractor`。构造失败单次 warn 能力关闭。

### 1.4 AddExtractor 契约

```rust
pub struct ExtractCfg { pub min_chars: usize, pub max_items: usize }
pub struct ExtractedFact { pub body: String, pub title: Option<String>,
                           pub type_: Option<String>, pub tags: Vec<String> }
pub struct AddExtractor { chat: ChatClient, cfg: ExtractCfg }
impl AddExtractor {
    pub async fn extract(&self, body: &str) -> anyhow::Result<Vec<ExtractedFact>>;
    pub fn should_extract(&self, body: &str) -> bool;  // min_chars 门
}
```

提示词（业界 mem0 式事实抽取措辞，dream encode 原子化家族同风格）：system 要求拆解为独立、自包含、可独立检索验证的原子事实；输出 JSON 数组 `[{"body","title","type","tags"}]`；type ∈ 五型枚举。解析容错：非 JSON / 非数组 → Err；条目 body 空丢弃；title 缺省 None；type 未知回退 None（调用方再回退原 req.type_）；tags 非字符串数组忽略；超 max_items 截断。

### 1.5 direct.rs add 流程

现状：构造 NewMemory（恒 Pending）→ `add_reviewed` → 内联嵌入 → 返回 DTO。

改造（现状路径为兜底分支，全链 additive）：

```
if extractor 在场 && should_extract(body):
    match extract(body):
        Ok(facts) if facts.len() >= 2:
            batch 锚 = format!("extract-on-add:{:08x}", uuid 前缀)
            for fact in facts:
                NewMemory {
                    type_: fact.type_ 或 req.type_,
                    scope: 同原 req（回填链不变）,
                    title: fact.title,
                    body: fact.body,
                    confidence: req.confidence.unwrap_or(0.5),   // 缺省同现状
                    status: Pending,                              // 恒 pending 门
                    tags: req.tags ∪ fact.tags（去重保序）,
                    sources: req.sources + [batch 锚],
                    trigger_at: None, expires_at: None,           // 显式时间键不继承
                    fired_at: None,
                }
                → add_reviewed（auto-approve 照常生效）→ 内联嵌入（失败 warn 不阻断）
            返回首条 DTO + extracted_ids = 全部 N 条 id
        Ok(_)            // 0/1 条：拆分无意义
        Err(e)           // warn 一行
    → 均落原文单条现状路径
```

裁定（裁决链候选）：

- **trigger_at/expires_at 不继承**：显式时间键语义绑定原文整体，拆分后逐条共享会误触发；两键与 extract 组合属互斥场景（保守不继承）。
- **confidence 继承用户显式值**、缺省 0.5 与现状 unwrap_or 同源。
- **原 req.title 丢弃**：整段标题对单条事实无意义，title 由 LLM 逐条产出。
- **批量锚 `extract-on-add:<8hex>`** 落 sources：同次 add 的 N 条反查键（审计溯源面；不进 lt: 指针族——非 transcript 语义，无消费端点）。

### 1.6 响应契约（wire additive）

`MemoryDto` 加字段：

```rust
#[serde(skip_serializing_if = "Option::is_none")]
pub extracted_ids: Option<Vec<String>>,
```

- 抽取未触发 = None = wire 形状零漂移（REST 201 body / MCP 工具 JSON 同构 additive——Schema 单源，direct/rest 两形态同 schema 铁则不破）。
- `extracted_ids` 含首条（响应体 DTO 对应行）。

### 1.7 计量与可观测

- LLM 调用经 `ChatClient::complete` → LlmMeter 进程级全局自动累计（`/api/stats` llm_usage 段，R4-A1 联动零额外代码）。
- 失败回退单行 warn（`extract_on_add failed; fallback to raw single entry`）——诊断走日志 + llm_usage calls 增量，不加 stats 段（保持薄）。

### 1.8 覆盖面

REST `POST /api/memories` 与 MCP `memory_add` 均经 `DirectBackend::add` 单点（serve /mcp 直连形态）；`lingtai local` 反代最终命中 serve 同一 backend——一处注入两面覆盖。dream 四管道 / CLI 直写（`lingtai memory add` 走 direct backend 同覆盖）不经旁路。

## 二、R4-D2：session JSONL 图像 VLM 回填

### 2.1 问题

M70 占位行 `[图片 sha256=<64hex> mime=<m> bytes=<n>]` 是纯文本锚——检索/提炼只见指纹不见内容。docs 面 M93 能回填是因为 md 引用原图在盘；claude-code JSONL 内嵌 base64 一次性消费后字节即失。

### 2.2 字节回流旁路

`RawSegment`（adapter.rs）加字段：

```rust
pub images: Vec<RawImage>,   // additive；12 家留空 vec
pub struct RawImage { pub sha256_hex: String, pub mime: String, pub data_b64: String }
```

- 仅 `claude_code` adapter 填充（唯一产出 image part 的家；codex 零 image part 已核实）：`image_ref_line` 改返回 `(String, Option<RawImage>)`，parse 构造 RawSegment 时收拢。
- 构造点波及面：全仓 `RawSegment {` 字面量构造处补 `images: Vec::new()`（机械，脚本批量）。

### 2.3 回填流程（serve ingest_sched + CLI session ingest 双点同构）

挂点：parse 后、docs-vision 步骤后、脱敏切段前（描述文本与原文同走 `Redactor::scrub`——截图内敏感信息可被脱敏）。

公共层新函数（lingtai-ingest/src/vision.rs，与 `describe_md_images` 并列）：

```rust
pub async fn backfill_session_images(
    segments: &mut [RawSegment],
    raw_dir: &Path,                        // <data_dir>/imgraw
    describer: Option<&dyn ImageDescriber>,
    cache: Option<&ImgDescCache>,
) -> (Duration, usize, usize)            // (耗时, ok, fail) 同 describe_md_images 返回形态
```

流程：

1. `raw.images` 逐张落盘 `<data_dir>/imgraw/<sha256>.bin`（原子写 tmp+rename；已存在幂等跳过；写失败降级为仅本轮内存可用）。
2. 扫 raw.messages 文本占位行（手写扫描 `sha256=<hex>` 锚，img_refs 同风格）：`ImgDescCache.get(hex)` miss → 读 imgraw 字节 → `prep_image` → `describer.describe` → `cache.put`。
3. 描述行内追加：`[图片 ...] <desc>`（与 docs 面 M93 产物形态一致，占位行锚不变）。
4. fail-open 全链：字节缺失 / VLM 失败 / 缓存写失败 → 占位行原样（零漂移路径）；`sha256=?` 退化形态天然跳过。

### 2.4 配置与裁定

- **复用 `[llm.vision]` 同键同控**（无独立开关）：vision 在场 = docs 面 + session 面都回填；零配置 = 占位行原样直通零漂移。describer 与 ImgDescCache 实例两面共享（`docs_vision` 内部变量顺带更名 `vision`——单 tick 内消费点改名，签名不动）。
- 原图落盘隐私面：原图本就存于用户本机 JSONL，落 `<data_dir>/imgraw` 同域不扩大暴露面（data_dir 既有备份面已覆盖）。

### 2.5 多模态三步走收官

M70 会话图片占位符 → M87 PDF → M93 docs VLM → **M102 session JSONL 回填**——architecture §10 该路径记档转正。

## 三、零漂移矩阵

| 面 | 缺省行为 |
|---|---|
| `extract_on_add=false`（缺省） | add 全路径现状逐字节等价；wire 无新键 |
| `extract_on_add=true` + 无 `[llm.chat]` | 启动单次 warn，能力关闭（query_rewriter 同款） |
| 抽取失败/事实 <2 条 | 原文单条直通（fail-open） |
| `[llm.vision]` 缺省 | 占位行原样直通；RawSegment.images 落库链路旁路字段不入 transcripts wire |
| imgraw/imgcache 写失败 | 降级增益件缺失，摄取不阻断 |

## 四、测试计划

- **D1 单测**（lingtai-mcp extract.rs）：提示词构造 / JSON 解析容错矩阵（非 JSON、非数组、body 空、type 未知、tags 非 str、超限截断）/ should_extract 门。
- **D1 集成**（wiremock 假 chat，audit_pass 先例）：抽取成功 N 条落库（恒 pending / 锚一致 / extracted_ids 完整）/ 事实 <2 回退原文 / LLM 500 回退原文 / min_chars 门不触发 / auto-approve 与抽取叠加 / DTO wire 无 extracted_ids 键（未触发时）。
- **D2 单测**（lingtai-ingest）：claude_code images 填充（多图 / tool_result 内嵌图 / sha256=? 退化不填）/ backfill 流程（mock describer 恰调一次、缓存命中跳 VLM、字节缺失 fail-open、描述行内追加形态）。
- **D2 集成**（serve ingest_sched）：vision 配置注入后占位行被回填、脱敏仍生效、无 vision 配置零漂移。
- 既有回归：direct/rest DTO serde 快照（extracted_ids skip None 两形态同构）。

## 五、文档滚动清单

- docs/api.md + api.zh-CN.md：REST 计数不变（无新路由）；memory_add 工具描述加抽取行为 + DTO extracted_ids 键；§1.x 契约段。
- docs/configuration.md + zh-CN：[governance] 三键 + [llm.vision] session 面行为句 + 零漂移表。
- docs/architecture.md + zh-CN：§写入面抽取段 + §10 多模态三步走转正 + ingest 管道回填步。
- docs/milestones.md + zh-CN：M102 行 + 标题 M1–M102。
- config.example.toml / config.server.example.toml：三键注释示例。
- integrations/claude-code/CLAUDE-memory.md：写入长文本拆分行为提示（如有必要）。

## 六、非目标

- 不做写入面 UPDATE/DELETE 语义（round3 覆盖裁决维持）。
- 不做抽取质量自动评测（b16 encode-quality 臂口径可后续复用，本批仅落能力）。
- 不做其他 12 家 adapter 的 image part 解析（无格式样本；claude_code 先行）。
- 不做占位行格式变更（M70 冻结格式，回填只追加不改锚）。
