# 奥卡姆批 D′：`lingtai install` 缺省直连，stdio 网关降可选

> 开工日期 2026-12-15；分支 `occam-dp-local-optional` 自批 G 尖端 `1b9fa8a3` 叠放（批 B–G 都停在合并确认点，未合入 main）。
> 状态：已收口，停在合并确认点（未合入 main、未推送；执行细节与读数见 §八）。

总账 [`2026-12-12-occam-program.md`](2026-12-12-occam-program.md) 拆批表批 D 行：Skill 一段先行（已收官），`lingtai local` 一段排在批 G 之后（批 D spec §六裁定 1 / R-D-1）。批 G 已收官：`/mcp` 直连面按角色授权，直连成为严格更全的形态——本批把 `lingtai install` 的缺省从 stdio 网关改为直连 `/mcp`，stdio 形态留作 `--gateway` 可选，文档随动降级。

## 一、事实（读码核实，行号对批 G 尖端 `1b9fa8a3`）

**安装面**：

- `lingtai install` 的五个目标全部写 stdio 网关条目（`crates/lingtai-cli/src/cli/commands/install.rs`）：
  - claude-code（`:617-620`）：`~/.claude.json` 的 `mcpServers.lingtai = {"command": <exe>, "args": ["local"]}`，另写 hooks 三脚本、settings.json 三段与 CLAUDE.md 记忆规范段（`:589-705`，与本批无关、不动）。
  - codex（`:264-306`）：`~/.codex/config.toml` 的 `[mcp_servers.lingtai]` 段 `command` + `args = ["local"]`。
  - cursor（`:310-323`）：`~/.cursor/mcp.json` 的 `mcpServers.lingtai = {command, args}`。
  - gemini-cli（`:327-340`）：`~/.gemini/settings.json` 的 `mcpServers.lingtai = {command, args}`。
  - opencode（`:347-364`）：`~/.config/opencode/opencode.json` 的 `mcp.servers.lingtai = {"type":"local","command":[<exe>,"local"]}`（V2 两级键路径）。
- uninstall 五家都按键 / 段删除（`uninstall_json_mcp_entry` / `toml_section_span`），与条目形态无关——直连形态无需改 uninstall。
- 参数面（`crates/lingtai-cli/src/cli/args.rs:196-208`）：`InstallArgs` / `UninstallArgs` 只有 `target`，无旗子。
- 文案（`crates/lingtai-cli/locales/cli.yml:152-175`）：`install.added` / `install.next` / `install.restart_hint` / `install.config_hint` / `install.line.mcp_toml`（内容点名 stdio: lingtai local）等；`install.line.mcp_json` / `mcp_oc` 同款。locales 键集守卫测试在 `src/cli/i18n.rs:97`。
- 既有测试 `src/cli/commands/install_tests.rs`（47 个用例）：五家的 install/uninstall 幂等与形态断言、hooks / 记忆规范段、`run` 编排。

**服务端定位**：`resolve_client`（`crates/lingtai-cli/src/config/settings.rs:261-283`）——`LINGTAI_URL` / `LINGTAI_TOKEN` env > `~/.lingtai/config.toml` `[client] server_url` / `auth_token` > 内置默认 `http://127.0.0.1:8420`。`lingtai doctor` 的 MCP 握手本就直连 `{server_url}/mcp`（`doctor.rs:216-221`）。hooks 与记忆类命令走 REST，不经网关。

**直连面（批 G 落地后）**：`/mcp` 直连对普通用户按角色授权（与 REST 同一套 `ScopeGuard`），无 scope 检索跨库；超管、无鉴权、单 token 部署零漂移；`lingtai local` 网关形态仍可用（工具层无身份，serve 按令牌判）。

**产品事实（五家的远程条目形态）**：批 D 于 2026-12-14 读官方原文核实并记档（`docs/specs/2026-12-14-occam-d-skill-channels.md` §一之二；调研全文 `/tmp/lt-occam-d-research/mcp-skills-clients.md`）：

| 客户端 | 配置文件 | 远程条目形态 | 凭证的环境变量引用 |
|---|---|---|---|
| Claude Code | `~/.claude.json` | `{"type":"http","url":…}`（`streamable-http` 是别名；有 `url` 无 `type` 是配置错误） | `headers.Authorization = "Bearer ${LINGTAI_TOKEN}"`（`${VAR}` 展开覆盖 headers） |
| Codex | `~/.codex/config.toml` | `[mcp_servers.lingtai]` 的 `url = …` | `bearer_token_env_var = "LINGTAI_TOKEN"`（键值是环境变量名） |
| Cursor | `~/.cursor/mcp.json` | `{"url":…}`（type 键仅 stdio 必填） | `Bearer ${env:LINGTAI_TOKEN}` |
| Gemini CLI | `~/.gemini/settings.json` | `{"httpUrl":…}`（`url` 是 SSE、`command` 是 stdio） | **headers 无 env 展开**（官方文档：展开只发生在 stdio 条目的 `env` 块，`/tmp/lt-occam-d-research/gemini-mcp.md` L166-169、L190-204）；远程鉴权正路是内建 OAuth（授权码 + PKCE，令牌存 `~/.gemini/mcp-oauth-tokens.json`） |
| OpenCode | `~/.config/opencode/opencode.json` | `mcp.servers.<name> = {"type":"remote","url":…}` | `Bearer {env:LINGTAI_TOKEN}`；有 header 凭证时官方建议 `"oauth": false` |

五家都内建 OAuth；批 D 的 D2 探针实证过 Claude Code 以 `{"type":"http","url":…}` 直连 serve `/mcp` 可用。产品事实核于 2026-12-14，间隔一天、同版本窗口，本批不逐家重验（记入 §七）。

## 二、目标与非目标

**目标**

1. `lingtai install <target>` 缺省写直连 `/mcp` 的条目（五家各自的远程形态，URL 取 `resolve_client` 的 `server_url` + `/mcp`）。
2. 凭证：`resolve_client` 解析出非空 `auth_token` 时，按各家语法写环境变量引用（一律引用 `LINGTAI_TOKEN`，不写令牌值）；Gemini 裸条目 + 提示走内建 OAuth。未解析出令牌时五家都写裸条目。
3. `--gateway` 旗：`lingtai install <target> --gateway` 保持现行 stdio 网关条目（逐字节同现状）。
4. 文档降级：`lingtai local` 从「每机网关（完整形态）」降为「可选形态（客户端只支持 stdio、或要在本机中继时用）」。
5. 安装动作行与提示随动（含新增的条件提示行：令牌引用要求 / Gemini OAuth）。

**非目标**

- 不动 `lingtai local` 命令本身（保留原样，含 8421 挂载面）。
- 不动 hooks 三脚本、settings.json hooks 段、CLAUDE.md 记忆规范段（claude-code 安装的另外三件）。
- 不动 uninstall（按键 / 段删除，形态无关）。
- 不动服务端任何代码（`/mcp` 直连面批 G 已收口）。
- 不删 `[client] gateway_bind` / `default_user` 配置键，不加新配置键。
- 不做 install 的 `--url` / `--token` 旗（服务端定位沿用 config.toml / env 的既有单源）。

## 三、设计

### 3.1 五家的直连条目（缺省形态，逐字）

设 `U = {server_url}/mcp`（server_url 去尾部 `/` 后拼 `/mcp`）：

| 客户端 | 无令牌 | 有令牌 |
|---|---|---|
| claude-code | `{"type":"http","url":U}` | `{"type":"http","url":U,"headers":{"Authorization":"Bearer ${LINGTAI_TOKEN}"}}` |
| codex | `url = "U"` | `url = "U"` + 换行 `bearer_token_env_var = "LINGTAI_TOKEN"` |
| cursor | `{"url":U}` | `{"url":U,"headers":{"Authorization":"Bearer ${env:LINGTAI_TOKEN}"}}` |
| gemini-cli | `{"httpUrl":U}` | `{"httpUrl":U}`（同无令牌——headers 无 env 展开，不写静态值；提示走 OAuth） |
| opencode | `{"type":"remote","url":U}` | `{"type":"remote","url":U,"oauth":false,"headers":{"Authorization":"Bearer {env:LINGTAI_TOKEN}"}}` |

- 写入位置、merge 语义、幂等收敛、uninstall 全部沿用现行实现（只换条目内容）。
- codex 的 TOML 段体从 `command` / `args` 两行换成 `url`（+ 有令牌时 `bearer_token_env_var`）一行或两行；段替换 / 追加 / 空行收敛逻辑不动。

### 3.2 服务端定位与凭证判定

- `install`（仅 install，uninstall 不读）经 `resolve_client(None)` 取 `server_url` 与 `auth_token`：`LINGTAI_URL` / `LINGTAI_TOKEN` env > `~/.lingtai/config.toml` > 内置默认——与其余客户端命令同源同优先级。安装时在场的 env 覆盖同样生效（与「hooks / 验收脚本依赖 env 覆盖」的既有口径一致）。
- `auth_token` 非空 → 「有令牌」形态（写引用，不写值）；空 → 裸条目。安装机解析到令牌不等于客户端运行环境里有——提示行说明。

### 3.3 CLI 面与文案

- `InstallArgs` 加 `#[arg(long)] pub gateway: bool`（帮助文案双语：缺省直连 serve `/mcp`；`--gateway` 写 stdio 网关条目）。`execute` / `run` 透传。
- `--gateway` 时五家逐字节写现行 stdio 条目（含 claude-code 的 hooks 等三件照常）。
- 动作行带直连地址：`install.line.mcp_json` / `mcp_toml` / `mcp_oc` 的括注改为 `%{detail}` 占位——直连时 detail 为「直连 <U>」、`--gateway` 时为现行 stdio 字样（mcp_oc 现行是 `local: lingtai local`）。
- 新增两个条件提示键：`install.auth_hint`（直连 + 有令牌 + 目标非 gemini：鉴权头是 `LINGTAI_TOKEN` 的环境变量引用，需在客户端会话环境可见）与 `install.oauth_hint`（直连 + 有令牌 + gemini：远程条目不支持环境变量引用，走客户端内建 OAuth 或手加静态头）。不满足条件不打印。`install.config_hint`（未配置服务端地址时的提示）不动。

### 3.4 文档降级

- `docs/integrations.md`（两语）：§2.2 安装写入面改为直连条目（`--gateway` 一句带过）；「stdio 网关形态」一节降级为可选（排在 http 形态之后，一句话说明适用面：客户端只支持 stdio、或要本机中继）；§5 模板注释里的 `lingtai local` 措辞随动。
- `docs/deployment.md`（两语）：§2 第 2 步「接 agent 客户端」随动；§4.3 升级须知系列加批 D′ 一条（install 缺省改直连；重跑 install 即迁移，stdio 用 `--gateway`）。
- `docs/architecture.md`（两语）：L3 适配层的接入描述、§2.3 / §4.4 里「网关」的定位措辞（直连为缺省、网关可选）。
- `docs/api.md`（两语）：CLI 表 `install` 行（缺省直连 + `--gateway`）与 `local` 行（可选形态）。
- `docs/configuration.md`（两语）：`[client] gateway_bind` 的说明补「可选形态（`--gateway` 安装时用到）」。
- `README`（两语）：Quickstart 里若提及网关形态则随动。
- 核实过 `config.example.toml` 无 `[client]` 段、无网关措辞——不动。

## 四、涟漪清单

- **代码**：`crates/lingtai-cli/src/cli/commands/install.rs`（五个 install 函数的条目构造 + `run` 透传）、`crates/lingtai-cli/src/cli/args.rs`（`InstallArgs.gateway`）、`crates/lingtai-cli/src/main.rs`（接线，如有）、`locales/cli.yml`（改 3 个键 + 新增 2 个键，双语）。
- **测试**：`install_tests.rs` 的五家形态断言改判（直连条目、URL 拼接、令牌两臂、`--gateway` 保 stdio、幂等与 uninstall 往返）；`i18n.rs` 的 locales 键集守卫随动。
- **文档**：§3.4 清单；`docs/specs/README.md` 与总账的批 D′ 行。
- **接入物**：`integrations/claude-code/` 的模板 / 注释若点名 stdio 网关则随动（hooks 三脚本不动）。
- **不受影响**：服务端、`lingtai local` 命令、hooks、doctor、frozen-contracts（install 的旗子是 CLI 面 additive，不在冻结面）。

## 五、验证

- 单测改判与新增如上；全量门 `scripts/test-all.sh` 与验收 `scripts/accept-m3.sh` 按常规（私有库）。浏览器级不触发（不动 `static/` 与 Web 路由）。
- **D′-B1 真客户端探针**（行为门）：无头 Claude Code 以 `{"type":"http","url":…}` 直连本地 serve——无鉴权臂与令牌臂（令牌臂的 `headers` 引用 `${LINGTAI_TOKEN}`，探针环境注入该变量）各 2 次会话，通过线：init 事件里 mcp_servers 恰含被测服务器、`memory_search` 工具调用成功返回。估时 < 5 分钟、费用 < 0.5 美元。批 D 的 D2 已证过无鉴权直连可用；本批补令牌臂。
- 本批不改服务端行为，无确定性两面探针的必要（G1 / G2 / G3 已在批 G 收口直连面）。

## 六、裁定

1. **缺省直连、`--gateway` 保 stdio**（R-DP-1）。业界常态是远程 HTTP 直连（五家原生支持、凭证公约齐备）；stdio 网关是本仓自加的一层中继，语义弱（REST 转发）且批 G 后不再有「团队库只有网关可达」的理由。加旗而非加配置键——安装形态是一次性选择，不是运行时配置。错了的代价：惯用 stdio 的用户重装时要多打一个旗；补救是改回缺省。
2. **凭证写环境变量引用，不写令牌值**（R-DP-2）。公约如此（四家语法已核实）；把令牌值写进客户端配置文件会把明文秘密扩散到五处新的落盘点，与「凭证只经 env / lingtai 自己的 config.toml」的现行口径冲突。Gemini 例外：headers 无 env 展开，裸条目 + OAuth 提示（静态写值不做）。错了的代价：用户须确保 `LINGTAI_TOKEN` 在客户端环境可见——提示行说明。
3. **URL 与令牌判定走 `resolve_client` 单源**（R-DP-3）。与其余客户端命令同源同优先级；不给 install 另开 `--url` / `--token`（避免第二事实源）。错了的代价：安装时 env 在场会覆盖 config 写出不同 URL——与既有 env 语义一致，可预期。
4. **`lingtai local` 命令保留不动**（R-DP-4）。降级是定位降级（文档 / 推荐形态），不是删功能；stdio-only 客户端与本机中继场景仍在。错了的代价：无。
5. **OpenCode 有令牌时 `oauth:false` + headers**（R-DP-5）。官方文档明确该组合用于纯 header 凭证场景；无令牌时裸条目（serve 挂了 OAuth 时客户端可在 401 挑战后走内建流程，不写死关断）。错了的代价：无。

## 七、已知边界与欠账

1. Gemini 远程条目不带凭证：headers 无 env 展开（官方文档），静态写值违反 R-DP-2——多用户 + Gemini 的组合走客户端内建 OAuth 或用户手加静态头。
2. 环境变量引用要求 `LINGTAI_TOKEN` 在客户端运行环境可见；`~/.lingtai/config.toml` 的 `auth_token` 不会自动进客户端环境（提示行说明，不做自动写入 shell profile 的事）。
3. 五家远程形态的产品事实核于 2026-12-14（批 D），本批未逐家重验；若某家改了远程条目 schema，安装会写出该家不认的条目——重装后 `doctor` / 客户端报错可发现。
4. 已装 stdio 条目的存量用户重跑 install 即迁移到直连；不主动扫描或迁移用户手写的其它条目。
5. `install` 在安装机上解析 `server_url`——远端 serve 场景下写的 URL 是安装机视角（LAN 地址等），与现状一致。

## 八、收口记档

**执行形态**：控制者 + 两轮子代理（Task 1 安装面 haiku 实现 + sonnet 任务审查 + 修复回合；Task 2 文档 haiku 实现 + sonnet 任务审查 + 控制者补条）；文档替换表驱动（40 条 + 模板整文件重写，check/apply 断言每条旧串恰一处，收口前对 BASE 重构与工作树逐字节复核）。

**提交序列**（分支 `occam-dp-local-optional`，自批 G 尖端 `1b9fa8a3` 线性叠放）：`be202848` 规格（含 specs README 索引行）→ `64c060b1` 实施计划 → `a06b781e` Task 1 安装面（六文件 482+/100−）→ `23037c46` Task 2 文档与模板（14 文件）→ 收口记档一笔。

**执行中的改判与裁定**：
- Task 1 审查裁定：Direct 动作行括注不得硬编码中文——新增 `install.detail.direct` 双语键、`detail()` 改走 ctf（zh 渲染逐字节零漂移），i18n 键数守卫随动 87。简报逐字代码不豁免仓库级「用户可见文案双语」规则。
- Task 2 审查裁定：补 4 条替换（计划表 39–42 条）——README / integrations 两语手动接线步骤 1 的 `env.LINGTAI_URL` 指引在模板改直连后失实，属本批范围，随批修掉。
- 简报缺陷四处（实现者与审查者实证、最小修）：`--lib` 测试口径在纯 bin crate 跑不通（改 `--bin lingtai`）；计划 `run` 尾部代码自身 E0382（`match (&target, uninstall)` 借用匹配）；新用例 12 个非 13（总数 60 含 args 解析 1 个）；i18n.rs 精确键数断言须随新键改动（简报称无需改守卫有漏）。
- 控制者事故一条：替换表扩条后对已应用树重跑全表 apply，锚插入条（升级须知）不幂等被插了两份——python 去重收敛为一份，随后 40 条对 BASE 重构与工作树逐字节全对。教训：已部分应用的树只用增量条目专用 runner；带副作用的脚本不接 `||` 兜底。

**读数**（2026-12-15，探针二进制 sha256 前 16 位 `008261fcf66fa697`，自 `23037c46` 树）：
- **D′-B1 真客户端探针 4/4 PASS**（无鉴权臂 ×2 + 令牌臂 ×2）：init 事件 `mcp_servers` 恰含 lingtai、`memory_search` 命中预播口令；令牌臂的关键增量——headers 的 `${LINGTAI_TOKEN}` 环境变量展开——实证可用。负例闭环：无凭证 401 / 错令牌 401 / 对令牌 initialize 200（406 为缺 Accept 头的内容协商层，在鉴权之后）。
- **全量门** `scripts/test-all.sh`：2361 / 101 测试目标 / 0 失败 / 0 忽略（批 G 2349 + 12 个新 install 用例），rc=0。
- **验收** `scripts/accept-m3.sh`：ALL PASS（私有库 `lingtai_rpg`）。
- 浏览器级不触发（不动 `static/` 与 Web 路由）。

**已知边界补记**：缺省直连读客户端配置——`~/.lingtai/config.toml` 损坏时 `lingtai install <target>` 报错拒写（文件缺失回落骨架默认、可正常安装；`--gateway` 不读配置不受影响），与 doctor 同链语义。审查 Nit 留档：模板注释「env 优先于 `[client] auth_token`」半句在直连路径上比较对象不存在（stdio 语境沿袭）、api/README 两处轻微双语不对仗——后续文档巡检顺手改。

**停在合并确认点**：未合入 main、未推送。合并顺序 B → C → D → E → F → G → D′（均 `--no-ff`）。合并时随动：specs README 与总账行、docs/testing.md 标准句已随本批收口更新，无需另做；存量 stdio 条目重跑 install 即迁移（升级须知已载）。
