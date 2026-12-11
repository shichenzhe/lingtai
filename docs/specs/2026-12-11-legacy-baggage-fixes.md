# 历史包袱复审与修复批次（2026-12-10 → 12-11）

**性质**：2026-12-10 对全仓做「有意为之 / 历史遗留 / 可安全移除」考古并逐项复审后的修复批次。**分支** `fix-legacy-baggage`（自 `main`@`b98ff9e`，未合并）。本文件是该批次的终态记档（批次没有走 SDD 账本，裁决与读数直接落这里）。

## 一、复审后确认为真问题的项与处置

| # | 问题（复审基线 `b98ff9e`） | 处置 | 证据 |
|---|---|---|---|
| 1 | OAuth refresh 不回查账号态：`token_refresh` 只验 kv 记录，JWT 通道只信 claims——禁用 / 删除 / 降级 / 重置令牌对 OAuth 客户端不构成撤销，滚动 30 天 | 刷新时回查账号态：禁用 / 已删除即焚毁凭证；读库失败回 500、不动凭证；超管位取现值 | `crates/lingtai-server/tests/oauth_flow.rs` 18 例 |
| 2 | 未知配置键被静默忽略（实测），而文档与注释声称会报错 | 本批只让文档说实话（未给约 21 个配置结构体加 `deny_unknown_fields`，见 §三） | docs/configuration 双语 |
| 3 | `environments/cluster/` 参考栈起不来（镜像只有 ENTRYPOINT 无 CMD，裸 `lingtai` rc=2） | 镜像带 `CMD serve`；db 指向 `lingtai-pg17-all`；nginx 等 api 健康且 `connect` 超时 2s；classic builder 可构建 | 仓库级守卫 |
| 4 | MSRV 声明不实（声明 1.85，依赖 `notify-types 2.3.1` 要 1.91） | 抬到 1.91 并加守卫；涟漪 = clippy `collapsible_if` / `is_multiple_of` 全仓机械折叠 79 处 | `Cargo.toml` `rust-version = "1.91"` |
| 5 | `deploy/compose/.env.example` 被全局 gitignore 的 `.*` 挡在库外 | 强制入库 | `git status` 可见 `A` |
| 6 | `lingtai watch` 只同步 `memories/**.md`，与现行 Claude Code 记忆布局不匹配（零同步） | **未动**，待裁定（§三） | — |
| 7 | MCP 工具描述仍写已退役的 `lingtai gen`；`lingtai --help` 首行仍是「LingTai M1」；`frozen-contracts.md` 写 stats dream「五键」而代码六键；milestones 止于 M104 | 描述改 `lingtai generate`；`--help` 去里程碑标签；文档随动 | docs 十个板块双语 |
| 8 | hooks 调用的四个 CLI 命令 `RestBackend` 无超时 | hooks 四命令与 CLI 快读面 10s 超时（检索面 60s） | 单测 |
| 9 | README 一键安装解析 `/releases/latest`（远端 0 tag，匿名 404） | **未动**，待裁定（§三） | — |

## 二、复审后撤回或降级的项（不是问题）

`encode_watermark` 迁移读、旧格式 `lt:t:` 回表、SQLite 全链初始化、PG v15 形态自愈——都是不可达分支，零行为影响，纯清债；doctor 握手常量靠协议回落恒成功；backup `interval_secs=0` 钳 1 秒与其它 interval 键同约定；memory 臂 warmup 缺省 0；零漂移缺省（`transcript_enabled=false` 等）文档已如实写明，属产品裁定。

## 三、仍待用户裁定（默认没动）

- 约 21 个配置结构体是否加 `deny_unknown_fields`（本次只改文档表述）。
- `lingtai watch` 去留。
- LICENSE、README 一键安装入口。
- `engine.rs` 超 2000 行的单一职责硬上限。
- 集群首启扩展竞态是否根治；生产样例是否钉 ParadeDB 版本。
- 是否提交 / 合并本分支。

## 四、验证证据

- 修复批次收官时的全量门 `scripts/test-all.sh`：`ALL PASS`，2132 通过 / 0 失败（双后端 + LDAP 真库实跑），用时约 55 分钟。
- 其上叠加的 WebUI 批次见 [2026-12-11-webui-management-console.md](2026-12-11-webui-management-console.md)。

## 五、运维影响

- **MSRV 抬到 1.91**：新代码一律写 let 链（嵌套 `if` / `if let` 会被 clippy 拦）；`x % k == 0` 写 `is_multiple_of`。
- 每次 schema 版本抬升都会让开发库被最低版本拒绝门拒掉（未发版迁移截断的既定裁定）——首发前必须换成真增量迁移。
