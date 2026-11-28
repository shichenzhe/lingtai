# M88 spec：编码双向回注 claude-md（D1 第一增量）

**立项**：竞品差距第二轮 backlog D1（2026-11-28 用户两裁定）。
**基点**：a69506b（M87 终态——回标小合并）。

## 一、裁定链（用户 2026-11-28）

- **R-M88-1（范围裁定）**：**只加 claude-md target**（CLI 单命令面最小增量）。理由：gen 已有 agents-md/cursor-rules/skill-md/finetune-data 四 target，Claude Code 读 CLAUDE.md 是天然行为，真增量只有 claude-md 形态；「双向」的另一半（agent→记忆）ingest 采集线（13 家 adapter）已覆盖。watch 自动化/install 联动两路全部**递延**（量级翻倍/时机尴尬）。
- **R-M88-2（语义裁定）**：**与 AGENTS.md 同构**——渲染完全复用 `render_agents_md`（含 L0/项目共享/交接单三 best-effort 段），仅缺省输出文件名不同（`CLAUDE.md`）。
- **R-M88-3（wire 契约）**：flag 值 `--target claude-md` 为对外契约（GenTarget 第五值）；既有四 target 值与行为零漂移。

## 二、改动面

1. `crates/lingtai-cli/src/cli/args.rs`：GenTarget 加 `ClaudeMd`（`#[value(name = "claude-md")]`）+ 解析测试 `gen_target_claude_md_parses`（M55 skill-md 同款先例）。
2. `crates/lingtai-cli/src/cli/commands/gen.rs`：
   - 常量 `DEFAULT_CLAUDE_MD = "CLAUDE.md"`；
   - match 臂合并 `GenTarget::AgentsMd | GenTarget::ClaudeMd`（L0/项目/交接单 best-effort 段与渲染全复用），臂内 path 按 target 分派缺省值；
   - 端到端测试 `claude_md_is_byte_identical_to_agents_md`（同库态两 target 产出**逐字节相等**——同构裁定的最强锁法：后续任何单边漂移当场红）+ 常量契约断言（无 chdir 面，不落盘测默认路径）。
3. 文档：api.md gen 行（target 五值 + `--out` 清单 + claude-md 同构说明）/ integrations.md §5 双向闭环段 gen→other tools 行补 CLAUDE.md / backlog D1 领取回标。

## 三、实施回标

- args.rs / gen.rs / 两测试 / api.md / integrations.md / backlog 回标全部落盘；`cargo test -p lingtai-cli --bin lingtai gen` 52 passed（含两新测）、clippy 零告警、fmt 通过。
- 零漂移面：既有四 target 行为不变（gen 52 测含全部既有先例测试）；serve/mcp/core/dream 零触碰。
- 递延记档：watch 自动化（记忆变化自动重生成）/ install 联动（install claude-code 时一并生成初版）——后续里程碑视需求领取。
