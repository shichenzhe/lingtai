# M82 设计：LLM 配置面扩展——判别小模型路由 + VLM 图片描述

**日期**：2026-11-28
**分支**：`m82-llm-model-split`（worktree `.claude/worktrees/m82-llm-model-split`，基点 = main HEAD `54a3161`）
**撞号注记**：M81 已被「README 特性速览补今日四能力」（merge `54a3161`，纯 docs bounded）正式用掉；另有残留 worktree `m81-refresh-token`（其内容经 R-M73-8 终态裁定不做，分支废弃待清）。本线取 M82。

## 1. 背景与目标

当前 `[llm.chat]` 单一 ChatCfg 供全部 LLM 消费方共用（dream 十 pass + 查询改写 + L0 摘要）。两类缺口：

1. **判别/抽取与生成不分级**：encode 总结（16384 token 长生成）与 audit/entity/link/merge/promote（≤4096 token 判别/抽取）同模型——判别类高频短输出用主模型浪费成本。业界区分派 Graphiti 口径：抽取/简单 prompt 走小模型（`small_model` "for generating responses of simpler prompts"），总结/复杂任务走主模型。
2. **docs 摄取无图片识别**：`DocsAdapter` 只吃 `.md` 纯文本（`docs.rs:42`），markdown 内嵌 `![](pic.png)` 引用只是一行文字，图片本体从不读取。业界（Cognee/Mem0/Supermemory）均有 VLM 图片面，且 Cognee 明示需"additional LLM configuration"。

**目标**：两包增量，均严格守降级铁则（缺省 = 现状零漂移）。

## 2. 用户裁定（设计输入）

| # | 裁定 |
|---|---|
| 裁-1 | 小模型配置形态：**独立段 `[llm.chat_small]`**（完整 ChatCfg 形状，可指向不同端点/鉴权），非 Graphiti 的段内 `small_model` 键 |
| 裁-2 | 路由口径：**对齐 Graphiti**——判别/抽取类走小模型，生成/改写类走主模型 |
| 裁-3 | VLM 触发面：**仅 markdown 内嵌图片引用**（`![alt](rel)`）；目录下独立图片文件不吃 |
| 裁-4 | 图片预处理：**识别前压缩**（业界/官方口径：服务端反正会 downscale，客户端预缩控成本降延迟；vLLM 本地部署下高分辨率图爆显存更是硬需求） |

### 路由表（裁-2 细化）

| 路由 | pass | 依据 |
|---|---|---|
| 小模型 | audit / audit_write / entity（三元组抽取+判同）/ link / merge / promote | 判别/结构化抽取，输出 ≤4096 token，Graphiti 同位置任务走 small |
| 主模型 | encode（总结 16384）/ upgrade（纠错改写）/ profile（画像摘要） | 生成记忆正文，质量敏感 |

## 3. 架构与落点

### 3.1 包 A：`[llm.chat_small]` 判别小模型

**core**（`crates/lingtai-core/src/llm.rs` / serve `lib.rs`）：

- `LlmCfg` 增 `chat_small: Option<ChatCfg>`（serde default，缺省 None）。

**serve**（`crates/lingtai-serve/src/dream_sched.rs`，路由集中此单点）：

- 建 `chat_small: Option<Arc<ChatClient>>`：`cfg.llm.chat_small` 建客户端；**缺省或建客户端失败 → fallback = 主 `chat` 的 clone**（R-M82-2，零漂移：不配时判别 pass 打主端点，行为与现状逐字节一致）。
- 路由改造：`audit_pass` / `entity_pass` / `link_pass` / `merge_pass` / `promote_pass` 传 `chat_small`；`upgrade_pass` / `profile_pass` 传主 `chat`。
- `if let Some(chat)` 门不动（小模型随主模型在场才启用——无主模型无 dream，语义不变）。
- 启动日志：chat_small 在场时补一行（model + base_url + fallback 态）。

**dream**（`crates/lingtai-dream/src/encode.rs`，本 crate 唯一签名改动）：

- `encode_pass` 增参数 `chat_audit: &ChatClient`——内挂 `audit_write::cross_check` 钩子（`encode.rs:599`）用它，encode 主路（总结）仍用原 `chat`。其余 pass 函数签名零改动（dream_sched 换传 client 即达路由）。

### 3.2 包 B：`[llm.vision]` VLM 图片描述

**core**（`llm.rs`）：

- `ChatClient::complete_image(system, user, image_b64, mime, max_tokens) -> Result<String>`：OpenAI 兼容多模态——user 消息 content 为数组 `[{type:"text"},{type:"image_url",image_url:{url:"data:<mime>;base64,<b64>"}}]`；system 仍字符串；请求体其余（model/max_tokens/temperature/enable_thinking/api_key）与 `complete` 同款。
- `LlmCfg` 增 `vision: Option<ChatCfg>`（serve 配置面）。

**ingest**（`crates/lingtai-ingest/src/vision.rs`，新模块）：

- `pub trait ImageDescriber { async fn describe(&self, image_b64: &str, mime: &str) -> Result<String>; }`——**ingest 保持零 core 依赖**（R-M82-5），实现在消费侧（CLI/serve 各自 `impl ImageDescriber for ChatClient`——两 crate 均依赖 core 与 ingest，impl 合法）。
- `pub async fn describe_md_images(text, md_dir, describer: Option<&dyn ImageDescriber>, cache: Option<&ImgDescCache>) -> String`：
  - 正则 `!\[([^\]]*)\]\(([^)]+)\)` 找引用；**仅相对路径** join `md_dir` 解析；`http(s)://`、绝对路径、空路径行原样保留（非目标）。
  - `describer = None` → 整函数直通返回原文（零漂移短路）。
  - 读文件失败 / 解码失败 / describer Err → **fail-open**：该行保留原文，warn 计数，不阻断整文件（R-M82-6）。
  - 命中流程：读字节 → **原图 sha256**（缓存键 + 占位指纹，R-M82-4）→ 缓存查（命中直接用描述，跳过 VLM）→ 未命中走预处理 → `describer.describe` → 写缓存。
  - 替换格式：`![alt](path.png)` → `[图片 alt="<alt>" path="<原引用路径>" sha256="<16hex>"] <描述>`（描述内换行压成空格保单行；占位行格式沿 M70 先例）。
- **预处理**（裁-4，R-M82-7）：解码 → 长边 > 1568px 等比缩到 1568 → 重编码 JPEG q85 → base64 + `image/jpeg`；长边 ≤1568 原样 base64 透传（保 mime 原值；避免多重压缩伪影——Claude 官方文档警告点）。解码支持 png/jpeg/webp/gif（`image` crate 缺省 feature 面）；GIF 取首帧（官方同口径）。
- `ImgDescCache`：目录构造；`<dir>/<sha256 全量 hex>.txt` 读/原子写（tmp + rename）。目录不存在惰性建。
- **新依赖**：`image`（workspace 统一版本；仅 default features 关到 png/jpeg/gif/webp 解码 + resize/jpeg 编码所需最小面——`default-features = false, features = ["png","jpeg","gif","webp","imageops"]` 按编译实测定格）。

**CLI**（`crates/lingtai-cli`）：

- `Settings`（`~/.lingtai/config.toml`）增 `#[serde(default)] llm: CliLlmCfg`，内含 `vision: Option<ChatCfg>`（复用 core 类型；仅客户端消费面，无 chat/chat_small——R-M82-8：CLI ingest 是客户端，切段后 POST `/api/capture`，serve 拿不到 md 路径，图片识别必须在 CLI 本地做）。
- `ingest docs` 接线（`ingest.rs` `run_import_with`）：`ad.agent() == "docs"` 时（R-M82-9：仅 docs agent——其他 agent 文本里的 `![]()` 是代码块/原文概率高，误识别风险大；M70 已给会话图片另立占位口径），`ad.parse` 得 RawSegment 后、消息时间过滤/脱敏/切段前，逐消息跑 `describe_md_images(text, f.path.parent(), …)`；describer 由 `settings.llm.vision` 建的 `ChatClient` impl 提供；缓存目录缺省 `~/.lingtai/imgcache/`。
- 描述完成后计数进 `ImportReport`（additive：`images_described` / `images_failed`）。

**serve**（`ingest_sched.rs`）：

- `[ingest.roots]` 增量调度同形接线：docs agent 的 parse 后跑 `describe_md_images`；describer 由 `cfg.llm.vision` 建（缺省 None = 直通零漂移）；缓存目录缺省 `<storage.data_dir>/imgcache/`。

## 4. 配置面汇总

| 段 | 位置 | 缺省 | 语义 |
|---|---|---|---|
| `[llm.chat_small]` | serve config | None | 缺省/无效 → 判别 pass 走主模型（零漂移） |
| `[llm.vision]` | serve config | None | 缺省 → docs 摄取图片行原样（零漂移） |
| `[llm.vision]`（客户端段） | `~/.lingtai/config.toml` | None | CLI `ingest docs` 的 VLM 端点 |

- `config.example.toml`：两段**注释示例**（零生效键冻结不破，`example_config_effective_keys_frozen` 照绿）。
- CLI 侧配置无冻结契约面（`~/.lingtai/config.toml` 用户文件）。

## 5. 裁决清单

| # | 裁决 |
|---|---|
| R-M82-1 | chat_small 为独立完整 ChatCfg 段（可异端点/鉴权），非段内换名键（裁-1） |
| R-M82-2 | chat_small 缺省/无效 → fallback 主模型 clone；不做"小模型在场才启用判别 pass"的耦合（无主模型 = 无 dream，语义不变） |
| R-M82-3 | 路由表 §2；dream crate 唯一签名改动 = `encode_pass` 增 `chat_audit`（audit_write 内挂钩子走小模型，encode 主路走主模型） |
| R-M82-4 | VLM 描述缓存键 = 原图 sha256（非压缩后字节）——压缩参数调整不破缓存；占位行指纹同原图口径 |
| R-M82-5 | `ImageDescriber` trait 注入，ingest 保持零 core 依赖；impl 放 CLI/serve 消费侧 |
| R-M82-6 | 图片链路全 fail-open：读/解码/VLM 任一失败保留原引用行 + warn 计数，不阻断文件摄取 |
| R-M82-7 | 预处理 = 长边 >1568 等比缩 + JPEG q85 重编码；小图原样透传（防多重压缩伪影）；1568 取 Claude 官方口径，不设配置键（YAGNI，改值成本 = 改一行常量） |
| R-M82-8 | CLI 侧图片描述在客户端本地做（serve 收不到 md 路径）；配置走 `~/.lingtai/config.toml` 新 `[llm.vision]` 段（仅 vision，不引 chat 面） |
| R-M82-9 | 仅 docs agent 做图片描述（其他 agent 的 md 图片语法误识别风险高，会话图片已有 M70 占位口径） |
| R-M82-10 | MCP wire / REST API 形状零改动；`/api/capture` 收到的是已替换文本，无协议变化 |

## 6. 任务分解

| # | 内容 | 面 |
|---|---|---|
| T1 | core：`complete_image`（多模态 content 数组）+ `LlmCfg` 增 `chat_small`/`vision` | core |
| T2 | dream：`encode_pass` 增 `chat_audit` 参数（cross_check 改用）+ 既有测试机械适配 | dream |
| T3 | serve：dream_sched 双客户端 + 路由表 + 启动日志；ingest_sched vision 接线 + 缓存目录 | serve |
| T4 | ingest：`vision.rs`（trait / describe_md_images / ImgDescCache / 预处理）+ `image` 依赖 | ingest |
| T5 | CLI：`Settings.llm.vision` + ingest docs 接线 + `ImageDescriber` impl + 报表 additive 计数 | cli |
| T6 | `config.example.toml` 注释示例 + docs 滚动（configuration.md 两段全参考 / architecture.md 路由表+摄取管线 / integrations.md ingest 图片）+ README 特性速览 | docs |

## 7. 测试计划

- **core**（wiremock）：`complete_image` 请求形状锁（content 数组双元素、data URL 形态、model/max_tokens 透传、enable_thinking 注入同 complete）；4xx 错误带状态码；LlmCfg 解析（chat_small/vision 缺省 None + 完整段）。
- **dream**：`encode_pass` 新参数机械适配（既有测试补 `&chat`/`&chat_small` 实参）；新增一测：audit_on_write 时 cross_check 打 chat_audit 端点、encode 主路打主端点（双 mock server 断言）。
- **serve**：路由断言——配 chat_small 后 audit/entity/link/merge/promote 打 small 端点、encode/upgrade/profile 打主端点；**零漂移锁**——不配 chat_small 时判别 pass 打主端点（既有 dream 测试隐式覆盖 + 显式一测）；ingest_sched vision 接线（docs agent + fixture 图 + mock vision 端点）；vision 缺省直通。
- **ingest**：fixture 1×1 PNG——替换格式断言 / 缓存命中跳过 describer（计数 describer 调用）/ 读失败 fail-open / http URL 与绝对路径不动 / 非 docs 文本含 `![]()` 由调用方门控（模块层只管文本与目录）；预处理——大图 fixture（如 2000×1000）触发缩放（describer 收到的 b64 解码后尺寸 ≤1568）+ 小图透传（b64 与原字节一致）。
- **CLI**：settings 解析（llm.vision 段）+ ingest docs 集成（mock vision，报表计数）。
- 全 wiremock / 本地 fixture，无真端点依赖；`scripts/test-all.sh` 四段 rc=0 门槛。

## 8. 冻结契约合规

- `config.example.toml` 零生效键：两段仅注释示例 ✓
- MCP wire：零改动 ✓（R-M82-10）
- REST 形状：`/api/capture` 语义不变（收到的是替换后文本）✓
- 零漂移：三段全缺省 = 现状逐字节一致（chat_small fallback / vision 直通 / CLI settings serde default）✓
- `/api/stats` dream 段五键不动 ✓

## 9. 递延项（记档不做）

- **PDF 摄取（用户裁定 2026-11-28：递延不做）**：业界 PDF 确为文档摄取第一频率，但 Rust 生态仅 `pdf-extract`（0.10.0，2025-10）文本层抽取成熟；内嵌图片提取（`pdf` crate 遍历 XObject）与扫描版 OCR 无现成件、量级上一档。裁定 M82 维持两包，PDF 需求用户先用外部工具转 markdown 再进 docs 目录（Graphiti 生态 Docling 外部预处理同款路线）。后续若领取，session_key 注意：PDF rel_path 去扩展名与同名 .md 会互覆（`(owner, machine, session_id)` upsert 键），需保留扩展名或另行区分
- 独立图片文件摄取（裁-3 边界外）
- 预处理参数配置键（R-M82-7：常量硬编码）
- 远程图片 URL（http 下载后识别）——fail-open 保留原文
- 非 docs agent 的图片描述（R-M82-9）
- vision 段的独立 timeout / max_tokens 配置键（沿 ChatClient 缺省 60s；描述 max_tokens 定 512 常量）
