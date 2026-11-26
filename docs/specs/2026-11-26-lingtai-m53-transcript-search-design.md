# M53 会话原文检索（transcripts list + 包含匹配，底账暗仓开仓）

> 状态：设计档（2026-11-26 领取竞品差距清单 GAP-5；裁定沿清单落点线索 + 业界成熟方案，按监督会话执行原则「不逐项请示、先确认无坑再动」自裁，全部裁定记录于 §0）。
> 动机：transcripts 底账按 `(owner, machine, session_id)` upsert 沉淀（12 家 Agent 采集），但 40 路由中只有按 id/`lt:t:` 指针直取——「上个月那个会话聊了什么」无回查路径，存量底账是只写不查的暗仓。业界（Cursor Conversation Search / SpecStory search / Codex thread 搜索）全有。

## 0. 范围与裁定

| 裁定 | 内容 | 否决项 |
|---|---|---|
| **R-M53-1 v1=列表+包含匹配** | `GET /api/transcripts` 一端点两用：q 缺省=元数据/时间过滤列表；q 在场=content **子串匹配**（SQLite `LIKE ... ESCAPE '\'` / PG `ILIKE ... ESCAPE '\'`——`%`/`_`/`\` 转义为字面，双后端行为等价：ASCII 大小写不敏感 + 中文字节序列字面匹配） | BM25/FTS（需给 transcripts 建第二索引——tantivy 第二 writer 或 pg_search DDL 迁移，面大且 v1 场景不需要；**递延**见 §6）；正则匹配（语义过强） |
| **R-M53-2 owner 行级硬门** | 普通用户（多用户态）**服务端强制 `owner=自己`，入参 owner 无视**（沿 M18「owner 由 token 解析，租户不可客户端声明」教义——transcripts 无 team/project 共享语义，比 memories ScopeView 更硬：等值过滤非可见性谓词）；超管/无鉴权：owner 入参可用（过滤任意 owner）或缺省全量 | 沿用 ScopeView 四通道（transcripts 无 ACL 面——过度设计）；入参 owner 对普通用户生效（越权探测面） |
| **R-M53-3 摘要投影** | store 返回**摘要行**：`{id, owner, machine, project, session_id, agent, at, excerpt, content_len}`——excerpt=SQL 侧 `substr(content, 1, 200)`（双后端均按字符截断，等价）、content_len=`length(content)`（**字符数**双后端等价——sqlite `length(TEXT)` 与 PG `length(text)` 皆字符）；全文经既有 `GET /api/transcripts/{id}` 下钻 | 返回全行（PG 拉大 content 网络浪费）；serve 侧切片（store 已拉全文，同浪费） |
| **R-M53-4 过滤栈与分页** | 可选等值过滤 owner/machine/session_id/project + since/until 闭区间（`TimeRange` 既有，空串守卫沿 /api/search）+ q 包含；排序 `at DESC, id ASC`（确定性次序沿 list_memories 惯例）；`limit` 缺省 20 上限 100（钳 `max(1)` 沿 /api/search）、`offset` 缺省 0；分页窗口在全部谓词过滤后的行集上取 | 游标分页（v1 offset 够用）；全文高亮（递延） |
| **R-M53-5 REST-only** | UI 列表页与 MCP 检索工具递延（清单钦定「UI 可后置」；agent 侧底账回查后续按需）；39→40 路由；**零迁移**（transcripts 表既有列全覆盖，与 M50 v16 无撞面） | — |

**非目标（v1 明确不做）**：BM25/FTS 全文索引、内容高亮、MCP 工具（mem_tsearch）、UI 列表页、跨 owner 聚合检索（超管已可全量）、transcript 删除/编辑（底账不可变语义）。

## 1. store 层（StoreBackend +1 方法，双后端等价）

```rust
/// 列表过滤栈（全 None 不参与过滤）。
pub struct TranscriptFilter {
    pub owner: Option<String>,
    pub machine: Option<String>,
    pub session_id: Option<String>,
    pub project: Option<String>,
    pub query: Option<String>,      // content 子串包含（%/_/\ 已由调用方转义或此处转义——见下）
    pub range: Option<TimeRange>,   // at 闭区间
}

/// 摘要投影行（content 不出库）。
pub struct TranscriptSummary {
    pub id: String,
    pub owner: String,
    pub machine: String,
    pub project: String,
    pub session_id: String,
    pub agent: String,
    pub at: String,
    pub excerpt: String,     // substr(content,1,200)
    pub content_len: i64,    // 字符数
}

async fn list_transcripts(&self, filter: &TranscriptFilter, limit: u32, offset: u32)
    -> anyhow::Result<Vec<TranscriptSummary>>;
```

- **q 转义单点在 store**：`query` 字段传**原始子串**，store 实现内转义 `%`/`_`/`\`（加 `\` 前缀）后拼 `LIKE '%<escaped>%' ESCAPE '\'`——调用方（REST）不感知转义，双后端转义逻辑同形收口各自实现（或 core 公共 helper `escape_like(&str) -> String`，两后端共用——**取公共 helper**，单一事实源）。
- 排序 `ORDER BY at DESC, id ASC`；`LIMIT ?limit OFFSET ?offset` 在全部谓词后取窗口。
- PG：`ILIKE`（大小写不敏感与 sqlite LIKE 对齐）；substr/length 按字符与 sqlite 等价。
- 等价测试矩阵见 §4。

## 2. REST 面（39→40 路由）

`GET /api/transcripts?owner=&machine=&session_id=&project=&q=&since=&until=&limit=&offset=`

- **门与 owner 收口**（serve handler）：
  - guard_of → 普通用户（guard 有身份非超管）：`filter.owner = Some(guard.user)` **强制覆盖**（入参 owner 无视——不报错不提示，静默收权，沿 transcripts owner 教义）；
  - 超管/无鉴权：owner 入参可用，缺省全量。
- 参数校验：since/until 空串 → 400（沿 /api/search 守卫文案）；limit/offset 非法负数 → serde 层 400；q 空串与其余六参统一 400（守卫口径——控制器修正折入：q 不再视为缺省）。
- 响应：`200` **裸数组** `[TranscriptSummary…]`（沿 `GET /api/memories` 既有列表惯例——裸 `Json(dtos)` 无包络无回显；分页参数由调用方自持）。
- 既有 `GET /api/transcripts/{id}`（双语义下钻）零改动。

## 3. 零漂移与已知边界

- 既有 39 路由行为、MCP 八件套、检索/decay/merge 全不动；既有测试 + accept-m3 照绿。
- 已知边界（如实记）：① LIKE 子串无相关性排序（命中按 at 倒序）——FTS 升级后改善；② `length()` 字符数对 emoji/组合字符与直觉可能有差（码点口径，双后端一致即等价）；③ 大库全量 LIKE 无索引——v1 量级（单机会话底账）可接受，性能读数后议 FTS 提前；④ 普通用户静默收权（入参 owner 无视）——api.md 如实记录该行为。

## 4. 测试计划

| 层 | 用例 |
|---|---|
| store 等价（sqlite+pg） | 过滤矩阵（owner/machine/session_id/project 单独与组合）；q 子串命中/不命中/**转义**（q 含 `%`/`_`/`\` 字面命中）；时间窗闭区间两界；排序 at DESC+id ASC 并列确定性；分页窗口（limit/offset 翻页完整性）；摘要投影（excerpt 200 字符截断/content_len 字符数/中文按字符）；空集 |
| REST | 超管全量+owner 过滤；普通用户 owner 硬门（入参 owner=他人被无视，只见自己）；无鉴权全量；since/until 空串 400；limit 钳制；响应形态（transcripts 数组+回显） |
| 回归 | test-all rc=0（三路专用库）+ accept-m3 照绿 |

## 5. 文档滚动

docs/api.md + .zh-CN.md（40 路由 + 端点小节含 owner 硬门行为与已知边界）；docs/architecture.md + .zh-CN.md（transcripts 段补检索面一句）；docs/testing.md + .zh-CN.md（等价矩阵补 transcripts 检索族）；CLAUDE.md（api.md 计数 39→40）；README 双语（计数）。integrations/configuration/frozen-contracts 不涉。

## 6. 递延清单

BM25/FTS 索引（tantivy 第二 writer / pg_search DDL 两路评估）；内容高亮；MCP mem_tsearch 工具；UI 会话列表页；相关性排序；游标分页；transcripts 时间线导出。
