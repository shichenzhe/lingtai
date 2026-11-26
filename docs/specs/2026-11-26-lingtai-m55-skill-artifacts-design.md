# M55 Skill 产物化（procedural 记忆 → SKILL.md 分发，编译+发布环）

> 状态：设计档（2026-11-26 领取竞品差距清单 GAP-1；协调会话指派本会话单独先行 brainstorming，五裁定方向经其业界惯例审阅全数认可 + 纠偏两条折入：frontmatter 防注入 R-M55-3a、孤儿清理语义显式化 R-M55-3b。裁定沿清单落点线索 + 业界成熟方案（agentskills.io SKILL.md 开放标准），按监督会话执行原则「不逐项请示、先确认无坑再动」自裁，全部裁定记录于 §0）。
> 动机：2025-2026「skill」成各家标配（Zep Agent Skills / Cognee / Letta / SpecStory Lore / Claude Code SKILL.md 生态）而灵台零等价物：procedural 记忆 + `gen --target agents-md` 输出的是**文本清单**，不是可被客户端直接装载的执行资产。灵台差异化「跨 Agent 中立」恰是「一次沉淀、多端分发」的正确位置——gen 已有 agents-md/cursor-rules 双 target 先例，扩 SKILL.md 是同一模式。

## 0. 范围与裁定

| 裁定 | 内容 | 否决项 |
|---|---|---|
| **R-M55-1 v1=分发面编译视图** | skill 工件 = **active procedural 记忆的编译投影**（不建独立工件表、不建独立端点）：`lingtai gen --target skill-md` 第三 target，每条记忆一个 skill 目录落盘 | Zep 式独立工件实体表（skill 工件独立生命周期：新表+新 REST 面+新版本/审批流——记忆行已是版本化受审实体，工件=视图即得全部治理属性，v1 YAGNI；递延 §6）；dream 新 pass 生产面（见 R-M55-5） |
| **R-M55-2 治理全复用（零新增治理面）** | 「可审批」= 记忆既有 pending→active 流（mem_add/REST 恒落 pending 人审；gen 只拉 `status=active`——既有测试 gen.rs 已锁 pending 不混入）；「可版本化」= memory_versions 快照链（工件修订=记忆修订，rollback 即工件回滚）；「agent 可提案修订」= M51 `lt:edit:`/`lt:deprecate:` 提案流零改动复用 | 新审批端点/新指针前缀 `lt:skill:`（编译视图无独立实体，溯源走记忆 id 尾注） |
| **R-M55-3 SKILL.md 形态（对齐 agentskills.io 开放标准）** | 目录 `<out>/lingtai-<id>/SKILL.md`；frontmatter 恰两键：`name: lingtai-<id>`（ULID Crockford base32 天然满足 [小写字母数字-] 合法域；id 含大写/路径分隔符/相对段一律 bail 双重防御）+ `description:`（headline 同源：title 在场取 title、缺席取 body 首行；截 300 字符、内部换行折叠空格）；正文 = `# <headline>` + 空行 + body + 溯源尾注 `> 来源: <id> ｜ scope: <scope> ｜ confidence: <c>`（沿 gen 条目惯例） | name 从 title slug 化（中文/多数非 ASCII title 无法转合法 name 域，且 slug 撞名需去重——`lingtai-<id>` 全局唯一零成本）；frontmatter 加 license/metadata 等扩展键（本机 anatomy skill 实证可用但 v1 非必需）；allowed-tools（beta 字段有效性未定，不碰） |
| **R-M55-3a frontmatter 防注入（协调会话纠偏，采纳）** | description 值**过模板转义**：`serde_json::to_string(&desc)` 引号形态（JSON 字符串是 YAML 双引号字符串的合法子集——`render_cursor_rule` 既有先例同款）。理由：① 记忆原文含 `---` 行或冒号开头行会破 YAML 解析；② description 会被 agentskills 客户端装进 **skill 路由系统提示**——恶意/污染记忆可借原始文本注入指令，frontmatter 必须过模板（body 进正文无定界语义，不转义——消费方只解析首块） | 原文直填（解析完整性 + 提示注入双风险） |
| **R-M55-3b 孤儿清理 = 全量重建快照语义（协调会话纠偏，显式化）** | 每次 gen **先清空本命名空间（`lingtai-*` 目录）再全量重建**——记忆被 deprecate/删除/降 pending 后重跑 gen，旧 skill 目录即被清出，产物 = 当前 active 集的精确快照（业界编译产物语义；ghost 清理既是幂等也是孤儿回收，同一机制） | 增量合并（陈旧 skill 被客户端持续装载的真实污染面） |
| **R-M55-4 CLI-only 零服务端面** | 无 serve/core/MCP/迁移/schema 改动；`GenTarget` 枚举第三值 `skill-md`（flag 值是对外契约，加值 additive）+ `run()` match 臂 + `render_skill_md`/`write_skill_dirs` 纯函数；数据获取复用 `fetch_active("procedural")`（`GET /api/memories?type=procedural&status=active&limit=200` + 截断警告既有） | MCP `mem_skill` 新工具（MCP 返回 JSON 无落盘通道，Agent 自写文件幂等性/ghost 清理都要提示层解决——弱于 CLI 落盘，递延）；REST `/api/skills` 新端点（编译视图由客户端渲染，服务端无新数据面） |
| **R-M55-5 生产面递延（v1 不做）** | dream skill 提炼 pass（SpecStory Lore 形态：从 transcripts 挖经验提议为 procedural）——**受 encode 治理约束**（encode.rs:248 「semantic/procedural 不开放：直产绕过升格治理」），独立设计递延 v2 | encode 白名单放开 procedural（绕过升格治理，破坏既有教义） |
| **R-M55-6 gen 脱敏面递延（v1 不做，记边界）** | gen 三 target（agents-md/cursor-rules/skill-md）对 title/body 一律直投——与既有两 target 同口径（零漂移）。redact.rs 实况：脱敏是 dream LLM 管道专属（R-M11-1：送 LLM 前 + LLM 产出入库前），mem_add/REST 直写链不脱敏——凭据入记忆是**入库面**议题非 gen 投影面新增风险；若未来裁定 gen 全 target 过 redact，属既有行为变更须单独线（记 §6 递延） | 仅 skill-md 加脱敏（三 target 行为不一致，且误导「另两 target 已安全」） |

**非目标（v1 明确不做）**：dream 提炼 pass；独立工件表；MCP skill 工具；UI skill 浏览页；install 编排集成（`lingtai install claude-code` 挂 skill-md 自动刷新）；watch/symlink 分发自动化；cursor-rules 既有 `.md` → `.mdc` 格式对齐（既有实现疑点，独立小项防混线）；gen 全 target 脱敏（R-M55-6）。

## 1. CLI 面（lingtai-cli，gen 第三 target）

```
lingtai gen --target skill-md [--out <dir>] [--scope <s>] [--project …] [--machine …] [--agent …]
```

- 缺省 `--out` = `./.claude/skills`（项目级 Claude Code skills 目录——与 cursor-rules 缺省 `./.cursor/rules` 同一「客户端原生目录」惯例；用户级分发 `--out ~/.claude/skills` 用户自定）。
- **拉取**：`fetch_active("procedural")` 一次（LIST_LIMIT=200，命中上限 stderr 警告既有）；`--scope` 省略 = 跨全部 scope（gen 既有惯例——含 personal，落盘暴露面由用户 `--scope` 自限，文档如实记边界）。semantic **不入 skill 面**（semantic 是「是什么」，procedural 才是「怎么做」）。
- **落盘 `write_skill_dirs`**（对称 `write_cursor_rules` 先例 + R-M55-3b 快照语义）：
  - **先清后建**：扫描 `<out>` 下**目录名** `lingtai-` 前缀的目录逐个 `remove_dir_all`（孤儿回收 + 幂等同机制）；非 lingtai 前缀目录（用户自有 skill）与 `lingtai-*.md` 文件（cursor-rules 产物）不在清理面；
  - 逐条建目录 `lingtai-<id>/` 写 `SKILL.md`；
  - id 双重防御：空 / 含 `/` `\` / 含 `..` / 含非 `[a-z0-9]` 字符（name 合法域）→ bail（服务端异常数据不得越出 --out）；
  - 空集：清 ghost 后零新建，stdout 汇总 0 条（沿 cursor-rules 空集惯例）。
- **渲染 `render_skill_md`**（纯函数，frontmatter 形态）：

```markdown
---
name: lingtai-01J…ULID
description: "<title 或 body 首行，截 300 字符，JSON/YAML 双引号转义>"
---

# <headline>

<body>

> 来源: <id> ｜ scope: <scope> ｜ confidence: <confidence>
```

  - `headline`：title 在场取 title；缺席取 body 首行；换行/连续空白归一单空格（`display_title` 同款注入防御口径）——**不截断**（300 上限仅施于 description）。
  - `skill_description`：headline 同源截 300 字符（超长加省略号）→ `serde_json::to_string` 引号转义（R-M55-3a）。
  - body 在 frontmatter 之后，内嵌 `---` 行无 YAML 定界语义，不转义（消费方只解析首块）。
- **stdout 汇总**：逐路径行 + `共生成 N 个 skill（scope: …）`（沿 cursor-rules 汇总惯例）。

## 2. 零漂移与已知边界

- 既有 agents-md/cursor-rules 两 target、serve/core/MCP 全部零改动；既有测试 + accept-m3 照绿（**CLI-only 里程碑：路由计数/MCP 工具数/子命令数全不变——gen 既有子命令加 target 值**）。
- 已知边界（如实记）：① `--scope` 省略含 personal 记忆落盘项目目录（.claude/skills 若进 git 则暴露——用户 `--scope` 自限，integrations.md 记录用例）；② LIST_LIMIT=200 截断（既有，命中即警告）；③ description 自动生成质量依赖 title/body 首行质量（skill 触发路由效果由记忆书写质量决定——辅助优化递延）；④ skill 是快照非订阅（记忆更新后需重跑 gen——watch 叠加递延）；⑤ gen 直投不脱敏（R-M55-6——与既有两 target 同口径，入库面议题递延）。
- 与三 target 组合的「一次沉淀多端分发」：agents-md（通用 AGENTS.md）/ cursor-rules（Cursor）/ skill-md（Claude Code 及 agentskills.io 兼容生态）——同一批 procedural 记忆三形态分发。

## 3. 测试计划

| 层 | 用例 |
|---|---|
| args 解析 | `--target skill-md` 解析为 `GenTarget::SkillMd`；`--target skill_md`（下划线 bogus）仍拒 |
| render 纯函数 | frontmatter 恰两键形态；name=lingtai-<id>；description=title 优先/缺席 body 首行兜底；截 300+省略号；**YAML 转义（含引号/反斜杠/换行/`---`/冒号开头行的记忆原文不破解析——引号形态在场断言）**；中文 description 原样（转义后 Unicode 保留）；headline 归一（换行/连续空白→单空格）；headline 不截断（350 字首行正文标题 350）；溯源尾注三段 |
| write_skill_dirs | 先清后建（ghost 目录清理 + 非 lingtai 目录不动 + lingtai-*.md 文件不误删）；逐条目录+SKILL.md 落盘；id 防御四态 bail（空//\../大写）；空集清 ghost 零新建 |
| e2e（real-serve 惯例） | 拉真实 serve：active procedural 出现在产物、pending 不出现（复刻既有 pending 不混入测试形态）、semantic 不出现；SKILL.md 与 render_skill_md 逐字节一致；--scope 过滤生效；二次运行孤儿清理（改播新 id → 旧目录消失） |
| 回归 | test-all rc=0（三路专用库——共享库已被 M54 线升 v17，main v16 代码 fail-closed）+ accept-m3 照绿 |

## 4. 文档滚动

docs/api.md + .zh-CN.md（CLI 表 gen 行：--target 三值 + skill-md 小节：形态/缺省 out/快照重建语义/边界）；docs/integrations.md + .zh-CN.md（Claude Code 接入：skill-md 用例——项目级 `.claude/skills` 与用户级 `--out ~/.claude/skills` 两形态 + personal 暴露面提示）；docs/architecture.md + .zh-CN.md（远期候选清单「skill/resource unified context packages」移除改已落地 + gen 段补 skill-md 一句）；CLAUDE.md（lingtai-cli 行 gen 描述若有 target 列举则补，无则不动）；README 双语（doc-map 若列 gen target 则补；计数不变）。configuration.md/frozen-contracts 不涉（零新配置键零契约面）。

## 5. 实现面预估

Task 1（cli：GenTarget+headline/skill_description/render/write+args 与纯函数测试，单 commit）；Task 2（e2e：active-only 审批门/semantic 不混入/scope 过滤/孤儿清理复跑，单 commit）；Task 3（文档滚动）；Task 4（全量回归+终审）。无 serve/core 改动 → 无编译耦合波及面；lingtai-cli inline tests + real-serve e2e 沿 gen.rs 既有测试基建。

## 6. 递延清单

dream skill 提炼 pass（学习端自动化，受 encode 治理约束需独立设计）；独立工件表（若未来 skill 需独立于记忆的生命周期）；MCP mem_skill 工具；UI skill 浏览页；install 编排集成（install claude-code 挂 skill-md）；watch/symlink 分发自动化；cursor-rules `.mdc` 格式对齐（既有疑点独立小项）；skill 内容 lint（description 质量/best-practice 检查）；**gen 全 target redact 脱敏面**（R-M55-6——既有行为变更须单独线）。
