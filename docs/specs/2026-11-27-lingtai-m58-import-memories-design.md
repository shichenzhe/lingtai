# M58 他牌记忆/rules 导入（T-4：gen 反向闭环）

> 状态：设计档（裁定经用户 2026-11-27 批准；来源 = gap-backlog T-4 + 导入面侦察五项）。
> 前置：`upsert-by-source` 通道（watch 先例）、gen 三 target（agents-md/cursor-rules/skill-md）、`memory_md`/OKF 全字段镜像——均已满足。

## 0. 裁定总表

| 裁定 | 内容 |
|---|---|
| **R-M58-1** | 命令重排：既有 `lingtai import <AGENT>`（transcripts 采集）改名 **`lingtai ingest`**（语义对齐 lingtai-ingest crate）；他牌记忆导入接管 **`import`** 名。全仓机械跟改（文档/测试/CLAUDE.md 子命令清单 18→19），不保留别名；跟改属机械面非断言弱化 |
| **R-M58-2** | 自由 markdown（无 frontmatter）按 `##` 二级标题拆条（title=标题文本），无 `##` 则整文件一条（title=文件名） |
| **R-M58-3** | 入库走 `upsert-by-source` 直 active（watch 同族机器源同步语义）：source 键幂等、重跑 no-op、confidence 0.6；`--dry-run` 预览；安全网 = 版本链回滚 + source 前缀批量下线 + governance require_approval 按需拦 |
| **R-M58-4** | source 键形态 `import:<format>:<rel-path>#<n>`（每条唯一；`#<n>` 拆条序号，整文件条 `#0`）——非 `lt:` 前缀合法惰性（drilldown 白名单只认 `lt:` 六前缀），`memories_by_source_prefix` 现成认领口 |
| **R-M58-5** | 零新依赖：frontmatter 手写简易解析（标量 `key: value` 行级，支持引号串与 JSON 数组形 tags；嵌套/多行 YAML 不支持——边界记录） |
| **R-M58-6** | 安全：导入内容过 `Redactor` 十条凭据正则（他牌文件可能含 secret；ingest `redact_rules()` 实数十条——omlx-key/api-key/bearer/dsn-password/github-pat/slack-token/gitlab-pat/google-key/aws-akid/jwt，旧口径「九条」系漏计）；时间用文件 mtime 兜底（vscdb/gemini 先例裁定口） |

**非目标**：反向清理（prune 删除源侧已删条目——watch 也没做，远期）；skill-md 反向解析（M55 产物 frontmatter 仅 name/description，缺元数据过多，v1 归 clinerules 拆条族）；复杂 YAML 全支持；MCP 面导入（REST-only，CLI 入口）。

## 1. 命令面

```
lingtai import [--format auto|mirror|cursor-rules|windsurf|clinerules|agents-md]
               [--path <p>] [--scope <s>] [--type <semantic|procedural|episodic>]
               [--dry-run] [--limit N]
```

- `--path` 缺省 `.`；目录则递归收集 `.md`/`.mdc`，文件则单文件。
- `--format auto` 嗅探序（逐文件独立判定，混合目录合法）：`.mdc` 扩展名 → cursor-rules；路径含 `.windsurf/` → windsurf；路径含 `.clinerules` → clinerules；正文含 `## 规则（semantic）` 或 `## 流程（procedural）` 节头 → agents-md；frontmatter 含 `type:` 且值为合法记忆类型 → mirror；其余 → clinerules（自由拆条族）。
- `--scope`/`--type` 显式覆盖（覆盖该批全部条目的对应字段——含 mirror/agents-md 解析出的值）；缺省：scope 不设（落服务端缺省——`AddMemoryRequest.scope` Option 语义），type 缺省 `semantic`。
- `--dry-run`：解析 + 报告，零网络调用。
- `--limit`：最多导入 N 条（防误指大目录）。
- 报告形态沿 ingest 先例（`ImportReport` 风格）：逐文件 → 条数/跳过原因（格式不识别/超 limit）；stdout 尾部汇总行。

## 2. 格式解析器族（cli crate 新文件 `commands/import_mem/` 模块族）

- **mirror**（灵台 `memory_md`/OKF 条目）：frontmatter `type/scope/tags(JSON 数组)/sources(JSON)` 无损映射 + body；`title` frontmatter 键或首个 `# ` 标题。
- **cursor-rules**（`.cursor/rules/*.mdc`）：frontmatter `description`（→ 若 body 无 `# ` 标题则作 title 前缀参考）/`globs`（→ tags 追加）；body 即 content。
- **windsurf**（`.windsurf/rules/*.md`）：frontmatter `trigger`/`description` → tags；同上。
- **clinerules/自由 md**：R-M58-2 拆条；`## ` 之下的 `###` 内容归并入该条（不单独拆）。
- **agents-md**（自家 gen 产物往返）：头部 `> scope: <s>｜共 N 条` 行解析 scope 缺省；`## 规则（semantic）`/`## 流程（procedural）`/`## 项目：<p>` 节 → type/scope 映射（项目节条目 scope=`project:<p>`、type 沿所在父节）；节内 `### <title>` 拆条；`> 来源: <ULID>` 尾注行剥离并记入该条 sources（保留溯源）；L0 摘要节与交接单节跳过（非记忆条目）。
- 全族公共步：`Redactor::redact(content)` → mtime RFC3339 → source 键构造。

## 3. 入库编排

- 逐条 `POST /api/memories/upsert-by-source`（既有端点，body 形态以 `watch.rs` 消费方为准对齐）；命中同 source 且内容同 → no-op 计「unchanged」；新 → 计「imported」。
- CLI 纯远程消费方铁则不变（`RestBackend`，绝不直连 Store）。
- 〔勘误 2026-11-27 R-M58-7：`extra_sources`（mirror 原 sources/agents-md 来源 ULID）**不上送**——冻结通道单 source 语义，机器 source 即 `import:` 键（含文件路径，溯源可达）；解析层继续剥离来源行保 body 洁净；真跨库溯源需求出现时再 additive 扩端点。mtime 形态从「RFC3339」让位为 **f64 epoch 秒**（端点契约 + watch 同款）。〕

## 4. 零漂移论证

既有 `ingest`（原 import）transcripts 语义与断言面：改名跟改后行为零漂移（同一代码换子命令名）；`upsert-by-source` 端点零改动（既有消费方 watch 不涉）；无新配置键、无 schema 迁移；MCP wire 不动。

## 5. 测试矩阵

- 解析器族单测：每格式正/负样例（字段映射断言、拆条边界〔无 `##`/`###` 归并/尾注剥离〕、auto 嗅探序逐臂、frontmatter 简易解析边界〔引号/数组/不支持形〕）。
- source 键：`#<n>` 唯一性、`memories_by_source_prefix("import:")` 认领。
- Redactor 过导（样例含 sk- 串 → 落库已脱敏）。
- e2e（真 serve + CLI 子进程）：导入 mixed 目录 → 检索命中/字段正确 → **重跑全 unchanged** → dry-run 零落库 → `--type` 覆盖生效；改名面：`lingtai ingest claude-code` transcripts e2e 既有断言机械跟改后照绿。
- 全量门：test-all 四段 rc=0。

## 6. 文档滚动

- api.md（+zh）：CLI 清单 18→**19**（ingest + import 双列）。
- integrations.md（+zh）：新增「他牌记忆导入」节——五格式表、auto 嗅探、source 键纪律、与 gen/pull 的双向闭环（gen 出 agents-md/cursor-rules/skill-md → 他牌消费；他牌 rules/CLAUDE.md → import 入库；OKF pull/push 树）。
- CLAUDE.md：cli 行 18→19 子命令。
- README（+zh）：特性行一句。
- configuration.md：无新键不动；backlog 回标 T-4=M58。

## 7. 验收口径

不新增 accept 脚本（R-SCRPT-2）；cargo + e2e 覆盖；test-all 四段 rc=0。
