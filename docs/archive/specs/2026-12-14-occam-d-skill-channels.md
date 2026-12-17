# 奥卡姆退役批 D：Skill 通道取一（2026-12-14）

**性质**：奥卡姆退役程序的第四批（总账：[`2026-12-12-occam-program.md`](2026-12-12-occam-program.md) 第 2、3 项）。总账把本批定义为「Skill 通道取一，`lingtai local` 降可选」；读码后拆成两段——本批只做 Skill 一段，`lingtai local` 一段挪到批 G 之后另立一批（§六裁定 1）。分支 `occam-d-skill-local`，自批 C 尖端 `2947fb14` 起，第一笔是把 main `c95e3d94`（第五批之后）合进来。

## 一、判定依据

**现状**：active 的 procedural 记忆经四条通道到 Agent。

| # | 通道 | 性质 |
|---|---|---|
| 1 | `lingtai generate --target skill-md` | 快照落盘 `.claude/skills/lingtai-<id>/SKILL.md`（`commands/generate.rs` 的 `write_skill_dirs`），重跑才同步；缺省目录只有 Claude Code 读 |
| 2 | MCP 工具 `skill_list` / `skill_read` | 实时直读（`crates/lingtai-mcp/src/lib.rs`）；十二件工具里的两件 |
| 3 | MCP Skills 扩展（`io.modelcontextprotocol/skills`）+ resources + 订阅推送 | 原生 skills，缺省开（`[mcp] skills_supply = true`；网关两面写死开） |
| 4 | 会话启动 hook 的 Skill 目录块（`lingtai skills`，截 30 行） | 实时目录，只在 Claude Code |

**既有通道已经覆盖的部分**（读码核实）：

- `memory_get(id)` 返回整条记忆，title 与 body 都在——它就是「读全文的路」。`skill_read` 与它的差别只有返回 SKILL.md 渲染、以及只在 active procedural 且未过期时才答。
- hook 的记忆索引块（`Lingtai::index_view`）已经把 procedural 行和其它类型并列列出（`- [标题] memories/<id> · procedural · 日期`，按最近修改截 200 行）；Skill 目录块是对同一批行的第二次列出，价值只在单列一类、不被别的类型挤出。
- `generate --target agents-md` / `claude-md` / `cursor-rules` 的流程节每条带全文（`section_of`），形状与 SKILL.md 正文相同；`memory_search` 跨类型检索含 procedural。

**总账原判**：「通道多余，目的不多余……留 hook 目录加一条读全文的路。`generate skill-md` 是第二份事实源，删；MCP Skills 扩展和变更推送降为可选。读全文留工具还是留扩展，取决于是否只服务 Claude Code。」

**读码与对标后的落定**：读全文的路既不是专用工具也不是扩展——`memory_get` 已经在；目录通道留 hook 一条；文件通道按原判删；扩展缺省关。

## 一之二、业界对标（有没有误删）

产品事实的来源档次：**已核实** = 2026-12-14 读到官方原文（Claude Code 文档、OpenAI Codex 文档、MCP 官方扩展规范与两份官方清单、agentskills.io、mcp-remote 与六家产品的 README）；Cursor 一条的文档域当日 308 重定向到 `docs.grok.com`，引文取自重定向目标。调研全文在控制目录 `/tmp/lt-occam-d-research/mcp-skills-clients.md`。

| 议题 | 成熟产品的做法 | 本仓现状 | 差距 | 修正 |
|---|---|---|---|---|
| Skill 的载体 | Agent Skills 开放标准：一个技能一个目录，`SKILL.md` 必填 `name` 与 `description`，启动只读这两项、用到才读全文。目录是各客户端的约定：`.agents/skills` 是 Codex、Cursor、Gemini CLI、OpenCode 四家共同读取的目录，Claude Code 只读 `.claude/skills`（已核实） | `generate --target skill-md` 缺省只落 `.claude/skills`；文档没有给另外四家指出落点 | 文件通道今天只服务 Claude Code 一家，而 Claude Code 另有 hook 目录 | **不补、按原判删**。流程类记忆到 Agent 的文件通道收成规则文件一条（`agents-md` / `claude-md`，批 H 的裁定）；代价是另外四家失去「按需读全文」的原生技能形态，流程多时规则文件会比技能目录占上下文——记进 §七的欠账候选，恢复成本见 §三 3.1 |
| 扩展的客户端覆盖 | 官方实现清单与客户端矩阵：Claude Code 公测、OpenCode 实验开关（`in progress`）、ChatGPT 侧部分；Codex 标 `planned`（2026 年 11 月回滚）；Cursor 与 Gemini CLI 未标支持（已核实）。矩阵页原话「Extensions are always opt-in」 | 缺省开 | 缺省开只对一家半有意义，其余客户端白白多一组能力位与四个方法 | **缺省关**，要用的部署显式开 |
| Claude Code 对 MCP skills 的行为 | 公测，v2.1.331+，命名 `<server>:<skill>`，每服务器最多 100 个；auto 模式（缺省）不弹提示，由分类器决定是否加载，Manual / `acceptEdits` 模式按版本「Allow this version」（已核实） | 缺省开 + hook 目录块同时在场 | 同一批技能在一次会话里列两遍（原生技能清单 + hook 注入）；100 个的上限与分类器都不可控 | 缺省留 hook：不挑版本、不占技能名额、条数与文案自己定；原生形态做成显式开启 |
| GitHub 官方服务器 | Skills 扩展自 v2.2.0 起 opt-in（已核实） | 缺省开 | — | 与「降为可选」同向 |
| `lingtai local` 网关 | 五个安装目标都原生支持远程 streamable HTTP MCP；凭证的公约是远程条目的 `headers.Authorization` 引用环境变量（Claude Code `${VAR}`、Cursor `${env:NAME}`、OpenCode `{env:NAME}`、Codex `bearer_token_env_var`），五家都内建 OAuth；mcp-remote 自述的适用面是「客户端只支持 stdio」；自托管先例（grafana、serena、Playwright）的 stdio 侧都是产品自己的进程（均已核实） | `lingtai install` 给五家注册的都是 stdio 网关；网关每次调用转发 REST，语义比直连弱 | 降可选成立。但多用户部署下，普通用户经 MCP 触达 team / project 库今天只有网关这一条路（直连被工具层钳到本人库，架构文档 §4.4） | **挪到批 G 之后做**（§六裁定 1）；配置形态与凭证放置的直接引用上面的核实结果 |

**结论**：通道 1（文件）不是误删——它与规则文件的内容完全重合，而规则文件是批 H 留下的那一条；通道 2（两个工具）不是误删——`memory_get` 与 hook 已覆盖它的两个作用；通道 3（扩展）降为可选与最大同类的做法一致。真正被本批收窄的是另外四家客户端的原生技能形态，记为已知代价。

## 二、目标与非目标

**目标**

1. 删 `lingtai generate --target skill-md`（含 `write_skill_dirs`、缺省目录常量、文案键与用例）。
2. 删 MCP 工具 `skill_list` 与 `skill_read`：工具十二件收到十件。
3. `[mcp] skills_supply` 缺省 `true` → `false`；网关两面随缺省。
4. hook 的 Skill 目录块改指 `memory_get`，目录行给裸 id；`lingtai skills` 的输出随之。到期提醒的目录行同样去掉前缀（裁定 8）。
5. 文档、冻结契约与升级须知同步。

**非目标**

- `generate` 的其它目标（`agents-md` / `claude-md` / `cursor-rules` / `finetune-data`）不动——批 H。
- `lingtai local`、`lingtai install`、`client.gateway_bind` 不动——批 G 之后的那一批。
- MCP Skills 扩展的代码不动：四个方法、`supply_skills` / `supply_scope`、订阅推送、`render_skill_md` 一族全留，只翻缺省并改掉提到已删通道的注释。
- `lingtai skills` 命令与 `MemoryBackend::list_skills` 留（hook 与供给面的数据源）。
- 到期提醒的窗口、ack 与排序谓词不动（只改目录行的 id 形态，裁定 8）。

## 三、设计

### 3.1 文件通道：删 `skill-md`

- `GenerateTarget::SkillMd` 变体、`run` 里的 `SkillMd` 臂、`write_skill_dirs`、`DEFAULT_SKILLS_DIR`、文案键 `gen.skill_done`、帮助文本里的目标清单一并删除；`generate.rs` 不再从 `lingtai-mcp` 引 `render_skill_md`。
- 用例：`generate.rs` 里 13 个 `skill_md_*` / `write_skill_dirs_*` 用例删除，`args.rs` 里两个 `skill-md` 解析用例删除、`claude-md` 用例里提到 `skill-md` 的注释与断言随改；`tools_coverage` 等与工具同函数的断言在 3.2 一并处理。
- **存量产物不自动清理**：此前落盘的 `.claude/skills/lingtai-*`（或用户自定 `--out` 下的同名目录）不会再有工具去清，Claude Code 会继续把它们当原生技能装载、内容停在最后一次生成。升级须知给一行手工清理命令（§3.6）。
- 恢复成本（供日后裁定）：渲染单点 `render_skill_md` 留在 `lingtai-mcp`（供给面在用），恢复落盘只需把 `write_skill_dirs` 与一个目标变体从 git 史取回。

### 3.2 MCP 工具：删两件

- 删后工具恰十件，按名排序：`handoff_accept`、`handoff_get`、`handoff_list`、`memory_add`、`memory_deprecate`、`memory_edit`、`memory_get`、`memory_search`、`reminder_ack`、`source_view`。
- `skill_list` / `skill_read` 两个 `#[tool]`、入参/响应结构（`SkillListParams` / `SkillReadParams` / `SkillBrief` / `SkillListResponse` / `SkillReadResponse`）删除；工具总数锁三处（`tests/smoke_stdio.rs`、`tests/rest.rs`、`tests/direct.rs`）与两份 `tools_coverage_*` 的名单收到十件；两件的 wire 用例删除。
- 借这两件当「随手可用的读工具」的用例改用 `memory_search`：`local.rs` 的上游直连面只读冒烟那一例。`mcp_stateless.rs` 里没有借它作断言的用例，只有两处 rustdoc、另一处 rustdoc 与一处断言文案指向它，随改。
- 退役锁：`crates/lingtai-mcp/tests/smoke_stdio.rs` 既有的退役工具名清单（`memory_feedback` / `session_capture` 须报未知工具）加上 `skill_list` / `skill_read`，与检索反馈线退役批的先例同款。
- `get_info` 的服务器说明文字（instructions）不提技能，不动。
- 契约：MCP 工具减少属破坏性变更，记进 `docs/frozen-contracts.md` 的例外档案；调用方得到工具不存在（tools/call 报 unknown tool）。

### 3.3 扩展缺省关

- `MemServer::new` 与 `ServeConfig` 缺省 `skills_supply: false`；`lingtai local` 两面写死的 `true` 改 `false`（网关读不到服务端配置，只能随缺省）。
- 关着时的行为即现有 `skills_supply = false` 分支：能力位不广告 skills / resources / list_changed / subscribe，四个方法答 `method_not_found`，`subscriptions/listen` 的过滤集合为空——代码与用例都在（第二批速修补的拦截），不改。
- 两份样例配置带 `skills_supply = false` 并注明何时开。
- 存量部署里已经批准过原生技能的 Claude Code，升级后原生技能清单消失，显式设 `true` 即恢复（§3.6）。

### 3.4 hook 与目录渲染

`render_skill_catalog` 的行从 `lingtai-<id>：<description>` 改为 `<id>：<description>`——`lingtai-` 前缀只对已删的 `skill_read(name)` 与落盘目录名有意义，现在目录的唯一消费方是 hook，行首直接给 `memory_get` 能用的 id。hook 的 Skill 块改成：

```bash
# skill 目录注入（会话启动推送——启动时看不到就不会被选用）：active
# procedural 记忆单列一类、库内直读（改即生效）；截 30 行控注入体积。
skill_catalog="$(lingtai skills --scope "personal:${LINGTAI_USER:-default}" --max-lines 30 2>/dev/null || true)"
if [ -n "$skill_catalog" ]; then
  echo ""
  echo "【LingTai Skill 目录】以下为可复用技能（active procedural 记忆，执行任务前可对照选用）："
  echo "$skill_catalog"
  echo "读全文调用 MCP 工具 memory_get（id 即每行冒号前的标识）；这里最多列最近修改的 30 条，找更多用 memory_search（type=procedural）。"
fi
```

`lingtai skills` 命令本身不动（`--scope`、`--max-lines` 缺省 200）。

到期提醒块同理（裁定 8）：`render_due_catalog` 的行从 `lingtai-<id>：<body 首行>（due <trigger_at>）` 改为 `<id>：<body 首行>（due <trigger_at>）`，块的提示句改成 `读详情调用 MCP 工具 memory_get（id 即每行冒号前的标识）；处理完成后调用 reminder_ack 摘除提醒。`——同一个 hook 输出里的两个目录块行首统一给 `memory_get` 能用的 id；窗口、ack 与排序谓词不动。

### 3.5 渲染单点的归属

`skill_render.rs` 全留：`render_skill_md` / `skill_headline` / `skill_description` / `skill_name_to_id` / `skill_row_expired` 是供给面的单源，`render_skill_catalog` 是 hook 的，`render_due_catalog` 是到期提醒的。文件头与函数注解里「四通道逐字节同源」「与 gen 落盘同源」「skill_read 同口径」的说法改到现状。

### 3.6 升级须知（四处锐边与一处输出变化）

1. `lingtai generate --target skill-md` 不再是合法值，clap 报无效值。
2. 此前落盘的 `.claude/skills/lingtai-*` 目录不会自动清理，需手工删：`find .claude/skills ~/.claude/skills -maxdepth 1 -type d -name 'lingtai-*' -exec rm -rf {} +`。
3. 已安装的 hook 副本（`~/.lingtai/hooks/session-start.sh`）还写着「读全文调用 skill_read」——升级二进制后重跑 `lingtai install claude-code` 才换新（`lingtai doctor` 会报「已装的 hook 脚本 … 与当前版本不一致」）；在那之前 Agent 照旧话去调会得到工具不存在。
4. `[mcp] skills_supply` 缺省变 `false`；要 Claude Code / OpenCode 的原生 MCP skills，显式设 `true`。
5. （输出变化）hook 注入的两个目录块行首形态变了：`lingtai skills` 与 `lingtai due` 的输出不再带 `lingtai-` 前缀，行首就是 `memory_get` / `reminder_ack` 能用的记忆 id；照旧形态解析 hook 输出的脚本去掉剥前缀那一步。

### 3.7 测试环境

本批不动容器定义、不动私有库的建法；全量门照旧经包装脚本（私有库 `lingtai_r` / `lingtai_rpg` / `lingtai_rrestore`）。LDAP 面改用**会话自用的私有实例**：容器 `lingtai-openldap-occam`、宿主 `127.0.0.1:13890`，编排文件由 `environments/ldap/docker-compose.yml` 机械改三处生成（容器名、宿主端口、`bootstrap.ldif` 取主检出的绝对路径），`LINGTAI_TEST_LDAP_URL` 指向它，用例对地址没有硬编码。起因是共用的 `lingtai-openldap-test` 由别的会话的包装脚本起停，本批基线两遍红在 LDAP 用例上（登录 503「LDAP 上游不可达」）——对方收尾时在我的全量跑到一半把容器停了，排队后的落定期挡不住。包装脚本另有两道保险：排队结束后落定 45 秒再排一轮；起全量前先单跑 `ldap_login_container_e2e` 做功能探针（docker 的 healthy 只说明容器自检过了）。

**顺带修的一处偶发**：本批基线五遍里另有两遍红在 `eval::tests::wire_e2e`（临时 serve `bind … Address already in use`）。根因在 `crates/lingtai-cli/src/cli/commands/eval/serve_infra.rs` 的 `free_port()`——先绑 0 号口取号再放掉，取号与子进程绑定之间端口会被别的连接占走；子进程 bind 失败退出后调用方不查子进程，盲等满 60 秒才报。修法：起服统一走新增的 `spawn_serve`（子进程提前退出即判；日志尾显示端口被占就换号重试，最多三次），作为合并提交之后的第一笔独立提交，`docs/testing*.md` 的已知瞬态条目随动。审计速修账本（`docs/specs/2026-12-12-code-audit-fixes.md`）里记作「本批之外」的取端口竞态一条由这次修复了结；那本账在主干侧仍在修订，状态留到合并时联动。

**主干同步追到 `c95e3d94` 为止**：基线期间主干又前进 18 笔到 `6aef3cf2`（审计速修第六批——登录限流的遗留项与客户端地址取值），与批 D 的代码面不相交，只在文档上重叠（接口、配置、测试、里程碑索引、在飞账本索引）。本批不再追，留到合并时或下一批开工前一并同步；合并点的全量门读数见 §八。

## 四、涟漪清单

| 面 | 位置 | 改法 |
|---|---|---|
| MCP crate | `crates/lingtai-mcp/src/lib.rs`、`src/lib_tests.rs`、`src/skill_render.rs`；`tests/direct.rs`、`tests/rest.rs`、`tests/smoke_stdio.rs` | 3.2、3.4、3.5 |
| CLI crate | `src/cli/args.rs`（枚举、帮助、`Skills` / `Due` 注释、用例）、`src/cli/commands/generate.rs`、`src/cli/commands/skills.rs` 与 `due.rs`（模块注释）、`src/cli/commands/local.rs`（两处写死值、一例）、`src/cli/commands/install.rs`（hook 用例）、`locales/cli.yml`（删一键） | 3.1–3.4 |
| server crate | `src/config.rs`（缺省）、`src/config/tests.rs`、`src/run.rs` 无需改（读配置）；`tests/serve.rs` 等依赖「缺省开」的用例显式置 `true`；`tests/mcp_stateless.rs` 的夹具已参数化 | 3.3、3.2 |
| 接入物 | `integrations/claude-code/hooks/session-start.sh` | 3.4 |
| 样例配置 | `config.example.toml`、`config.server.example.toml` | 3.3 |
| `docs/api*.md` | 概览表「12 tools + skills supply face」、§3 两条工具、§3.1 的缺省与「与 generate 同源」说法、CLI 表的 `generate` 目标、`lingtai skills` 行与 `lingtai due` 行、`GET /api/due` 说明里的行形态、Transports 段 | 3.1–3.4 |
| `docs/architecture*.md` | L3 一行、接口表、架构图两行注释、「第三消费通道」一段 | 全批 |
| `docs/configuration*.md` | `[mcp]` 两行、缺省表一行 | 3.3 |
| `docs/integrations*.md` | §1 表「分发回写」一行、§3.1 hook 一句、§3.4 整节 | 3.1、3.4 |
| `docs/deployment*.md`、`configuration*` 的升级须知 | 四处锐边 | 3.6 |
| `docs/frozen-contracts*.md` | 例外档案加三条（CLI 目标、MCP 工具、能力位缺省）；第 4 条（2026-12-10 的描述更正）标注已被本批取代 | 3.2、3.3 |
| `README*.md`、`CLAUDE.md` | 工具数、文档地图一行、crate 表一行 | 全批 |
| `docs/testing*.md` | 全量标准校准 | 收口 |
| 不动 | `docs/milestones*.md`（历史）、`docs/archive/`、`docs/superpowers/plans/` 旧计划、`static/`、`locales/ui.yml`、`scripts/` | — |

## 五、验证

- **行为门 D1（无模型、真二进制）**，改前二进制作阳性对照：
  - 两形态（直连 `/mcp`、stdio 网关）`tools/list`：改前恰十二件、改后恰十件且名单同 §3.2；
  - `tools/call skill_list`：改前答目录、改后报工具不存在；
  - `lingtai generate --help`：改前列 `skill-md`、改后不列；`--target skill-md` 改后被拒；
  - `lingtai skills`：播种一条 procedural 后，改前行为 `lingtai-<id>：<描述>`、改后为 `<id>：<描述>`；
  - 真跑 hook 脚本：改后输出含「读全文调用 MCP 工具 memory_get」，不含 `skill_read` / `skill_list`；空库不出 Skill 块；
  - `lingtai due`：播种一条已触发的提醒后，改前行首 `lingtai-<id>`、改后为裸 id；hook 到期块的提示句改后点明 id 位置（裁定 8）；
  - `/mcp` 能力位：改前广告 skills / resources，改后不广告；改后设 `skills_supply = true` 重启，四个方法恢复、`skills/list` 答出播种的那条（显式开启仍可用）。
- **行为门 D2（真模型、改前改后两臂各 6 次采样、交错起跑）**：无头 `claude -p` 直连临时 serve，prompt 开头放真跑 hook 脚本取得的注入文本，播种三条带口令的 procedural，要求「原样读出某一条流程的全文」。通过线：改后臂每次都调 `memory_get` 且 id 等于播种 id、回答含该条口令、无工具报错；改前臂用 `skill_read` 读到口令（证明场景确实走到这条通道）。开跑前在对话里报估时与费用。
- **全量门** `scripts/test-all.sh`、**端到端验收** `scripts/accept-m3.sh`。
- **浏览器级** `scripts/ui-verify.sh` 不跑：`static/`、`/app`、`/static`、`/login` 路由与 OAuth 授权流都不动。
- **终扫**：`skill_list`、`skill_read`、`skill-md`、`skill_md`、`write_skill_dirs`、`DEFAULT_SKILLS_DIR`、`lingtai-<id>` 在源码、测试、脚本、接入物、样例配置、现行文档里的残留，允许项只有退役记档、缺席断言与冻结契约的例外档案。

## 六、裁定

1. **`lingtai local` 降可选挪到批 G 之后**（R-D-1）。多用户部署下普通用户经 MCP 触达 team / project 库今天只有网关这一条路；现在把 `lingtai install` 的缺省改成直连，团队用户会丢访问。批 G 给 MCP 面补上团队权限后，直连是严格更全的形态，那时一次做完（install 缺省写直连、stdio 形态留作可选、文档降级）。代价：队列里多一批，总工作量不变。
2. **读全文的路取 `memory_get`，两个工具一起退**（R-D-2）。总账原判把读全文的路留给「工具或扩展」二选一；读码后 `memory_get` 已覆盖，专用工具只是同一动作的第二种写法，目录工具则与 hook 目录块重复。代价：MCP 工具 wire 收窄两件（记例外档案）；没有 hook 的客户端失去「按类型列目录」的工具，流程类记忆改经检索与规则文件到达。
3. **扩展缺省关**（R-D-3）。覆盖面只有一家半且都是 beta；与 hook 目录同时开会让同一批技能列两遍。代价：已批准原生技能的 Claude Code 用户升级后要显式开。
4. **hook 目录行给裸 id**（R-D-4）。`lingtai-` 前缀的唯一剩余消费方是显式开启的原生技能命名，与 hook 无关；行首直接给 `memory_get` 能用的 id，少一次变换。代价：`lingtai skills` 的输出形态变了（唯一消费方是 hook）。
5. **文件通道删了不补 `.agents/skills` 的落点**（R-D-5）。对标看到 `.agents/skills` 是四家共同目录，补它等于把「第二份事实源」扩到四家；按总账「规则文件留一条」的终态，流程类记忆经 `agents-md` / `claude-md` 的流程节到达。代价见 §一之二第一行，记进 §七。
6. **存量 `.claude/skills/lingtai-*` 不自动清理**（R-D-6）。退役即删、不留开关，也不为清理旧产物留一条隐式路径；升级须知给命令。代价：没看升级须见的用户会留着一批停在旧版本的原生技能。
7. **网关两面随缺省关**（R-D-7）。网关读不到服务端的 `[mcp]`，今天写死开本身就是一个不看配置的例外；随缺省关之后，想在网关形态下用原生技能的部署没有开关——网关的适用面在批 G 之后收窄，届时一并看。代价：这一小类部署暂时用不上扩展。

8. **到期目录行同样去前缀**（R-D-8）。规格书初稿把 `render_due_catalog` 列为非目标；读码时发现它与 Skill 目录行是同一个问题——hook 的到期块本来就写「详情用 memory_get」，而行首的 `lingtai-<id>` 要 Agent 自己剥前缀才能用，两件 skill 工具删掉后缺省路径上没有任何工具认这个前缀，同一个 hook 输出里留两种 id 形态没有道理。业界做法也是给用户看的句柄就是工具认的句柄（Linear 的 `LIN-123`、GitHub 的 `#123`）。代价：`lingtai due` 的文本输出变了，照旧形态解析它的脚本要去掉剥前缀那一步。

## 七、已知边界与欠账

- **另外四家客户端的原生技能形态**（R-D-5 的代价）：流程类记忆多的时候，`AGENTS.md` 的流程节全文内联会比技能目录占上下文。若日后有真实需求，候选做法是恢复落盘并把缺省目录改到 `.agents/skills`（渲染单点还在，成本约一个函数加一个目标变体）。
- **扩展的订阅推送与规范的缓存语义**：扩展规范没有 `skills/list_changed`，新鲜度靠 `ttlMs` / `cacheScope`；本仓的推送走基础协议的 `notifications/resources/list_changed`，且框架把缓存提示填成最保守值（`docs/api.md` §3.1 已记）。缺省关之后这段代码只在显式开启时运行，不在本批处理。
- **已安装 hook 副本不随二进制升级**（既有边界，`docs/integrations.md` §2.2 已记）：本批是第一次让旧副本指向一个已不存在的工具，升级须知点名；`lingtai doctor` 会报「已装的 hook 脚本 … 与当前版本不一致」，重跑 `lingtai install claude-code` 即换新。
- **`lingtai local` 降可选**：见裁定 1，批 G 之后做；业界事实（五家都支持远程、凭证放置的公约）已核实，记在 §一之二。
- **集成测试里另一份取号函数**：`crates/lingtai-cli/tests/bin_e2e.rs` 自带 `free_port()`，同样是先占后释、为子进程取号。该文件用例并发低，本批五遍基线没在那里见过红，未改；日后若出现同形态的红，照 `spawn_serve` 的写法处理。
- **`spawn_serve` 换号重试那一半没有确定性用例**：要测须把取号做成入参（测试面重构），超出本批；「子进程提前退出即判」有用例，端口被占换号只有既有的 `wire_e2e` 顺利路径带到。
- **服务端共享测试夹具仍显式开供给面**：`crates/lingtai-server/tests/common/mod.rs` 的夹具写 `skills_supply: true`，多数服务端集成用例因此跑在非缺省能力位上。缺省路径另有覆盖（`mcp_stateless.rs` 的关断分支、`bin_e2e.rs` 与 `local.rs` 的能力位锁）；下一轮测试面整理时可以考虑改回缺省。
- **别的进程在同一端口应答时，就绪探测会被对方骗过**（端口重试修复的残余，未观察到实例）：就绪探测在子进程走到 bind 之前就能被应答，紧跟着查 `try_wait` 抓不到；不加身份核对，要闭合须在就绪后做带延迟的二次活性检查。

## 八、收口记档（2026-12-14）

**执行形态**：SDD（实现者 → 任务级评审 → 整分支终审 → 一次修复派单 → 定向复审），分支 `occam-d-skill-local`，自批 C 尖端 `2947fb14` 线性叠放（批 B、C 都停在合并确认点，未合入 main）。开工前先把 main `c95e3d94` 合进来（合并提交 `45004029`）；执行期间 main 又前进 18 笔到 `6aef3cf2`，没有再追（见改判 11）。Task 0（合并、基线、行为门仪器）与 Task 7（全量门、验收、行为门、终扫、收口）由控制者执行；Task 1–4（代码）由 sonnet 实现者完成；Task 5–6（文档）由一位 opus 实现者完成；任务级评审 Task 1–4 为 sonnet；文档面的整分支终审与 Task 5+6 的任务审查合并为一位 opus，代码面的整分支终审另一位 opus；终审后一次修复派单（代码面 sonnet 新实现者、文档面续用原实现者，并行），其后一次定向复审（opus）。

**规模**（相对合并提交 `45004029`，到代码尖端 `49030762`）：50 文件 +1134 / −1487——代码面（`crates/`）26 文件 +428 / −1327；文档面 18 文件 +683 / −141（其中规格书与实施计划 +554）；hook 脚本 +5 / −6；两份样例配置 +8 / −6 与 +5 / −2；`README.md` +1 / −1；`CLAUDE.md` +3 / −3。没有整删的代码文件，整增的一个是测试文件（`eval/tests/serve_spawn.rs`）；测试属性行删 20、增 5（净减 15）。

**提交序列**（合并提交之后，自旧到新）：`c3d2f5ea` 评测临时起服的端口重试 → `8a6d20d3` 规格书 → `40940f4a` 实施计划 → `29d484b8` 退役两件工具 → `8368a11d` 规格书与计划并入裁定 8 → `14a34d2d` 退役锁加两名 → `4658ebf7` 目录行给裸 id、hook 提示改指 `memory_get` → `87bdf99d` 计划里的注释文本压到三行 → `1b087a58` 目录渲染的注释收口 → `a6c51aa2` 退役 `skill-md` → `3b690e8a` 扩展缺省关 → `30adf946` 文档（上）→ `a314f83a` 文档（下）→ `a44898e2` 终审修复（文档面）→ `61c974e5` 终审修复（代码面）→ `49030762` 定向复审带出的残留 → 收口记档（本笔，只动文档）。

**执行中的改判**（编号接 §六）：

9. **测试容器改用会话私有的 LDAP 实例**（R-D-9）。共用的 `lingtai-openldap-test` 在基线六遍里两遍被别的会话的包装脚本收尾时停掉（一次起跑即 503，一次跑到一半被停）；排队与落定期只能错开起跑，挡不住对方收尾。改起私有实例 `lingtai-openldap-occam`（@13890，编排文件由仓库那份机械改容器名、宿主端口、`bootstrap.ldif` 绝对路径三处）。全量门口径不变（同镜像、同 ldif）。代价：多一个容器与一个端口，仓库编排文件变了要重新生成。
10. **评测临时起服的端口竞态顺手修**（R-D-10）。基线六遍里另两遍红在 `eval::tests::wire_e2e`：`free_port()` 先占后释，取号与子进程绑定之间端口被占走，子进程带「Address already in use」退出后用例仍盲等 60 秒。新增 `spawn_serve`（子进程提前退出即判；端口被占换号重试，最多三次，各次日志尾保留进最终报错），作为合并之后的第一笔独立提交（`c3d2f5ea`），只动评测与测试的临时起服路径。审计账本（`docs/specs/2026-12-12-code-audit-fixes.md`）里同一条遗留项由它解决，合并时翻转状态。终审后的修复补了「提前退出即判」的确定性用例；换号重试那一半没有用例（要测须把取号做成入参），记进 §七。
11. **主干同步追到 `c95e3d94` 为止**（R-D-11）。基线期间 main 又前进 18 笔（审计速修第六批：登录限流遗留项与客户端地址取值），与批 D 的代码面不相交、只在文档上重叠；主干由别的会话持续推进，逐笔追追不完，而合并时本来就要再跑一次合并点全量门。代价：合并时多解几处文档冲突（校准句、冻结契约、在飞账本索引）。
12. **自动合并带出一处语义错**。main 侧校准成 34 的 `ui.yml` 键数守卫，合并后实际是 33（批 C 删了图谱页的标题键）——合并后先跑受影响 crate 的单元测试才发现，守卫随合并提交改到 33。合并之后不跑单元测试直接起全量门，就会拿一次全量门的时间去换这一条。
13. **到期目录行同样去前缀**（R-D-8，已记在 §六 8）。规格书初稿把 `render_due_catalog` 列为非目标，读码时改判；并入任务 2 / 3 / 5 / 6，规格书与计划随动（`8368a11d`）。同时更正规格书两处描述：被删的 generate 用例是 13 个不是 14 个；`mcp_stateless.rs` 里没有借 `skill_list` 的断言，只有说明文字。
14. **退役锁加两名**（R-D-12）。`smoke_stdio.rs` 既有的退役工具名清单加上 `skill_list` / `skill_read`——与检索反馈线退役批同款，是终扫允许的「缺席断言」，防止日后悄悄加回；任务 1 的修复回合落地（`14a34d2d`）。
15. **计划给的逐字文本有两处错，都由评审拦下**（R-D-13）。(a) 任务 2 的 `render_skill_catalog` rustdoc 目标文本是四行，与「rustdoc ≤ 3 行」相抵——实现者指出，计划与代码同改（`87bdf99d`、`1b087a58`）。(b) 任务 6 把 `supply_scope` 的钳制类比成「`lingtai skills` 目录同款」——`lingtai skills` 走 REST 列面的读门（带 scope 逐段判 reader、不带 scope 走行级可见视图），供给面是非超管恒钳本人库，同源物是工具面的 `resolve_scope`；文档面的终审拦下（Important），终审修复改准（`a44898e2`）。两条是同一种失败：计划里的逐字文本照着实现，按同一份文本核对的任务级评审看不出来。逐字文本省掉实现者的取舍，但它的语义只有对着现行代码复核才看得出错。
16. **冻结契约：交叉引用，不另立第四条**（R-D-14）。工具摘除记在「门槛（每批）」清单第 8 条（批 C 摘路由的先例也在那份清单），「已记录的 MCP wire 破例」一节只把引言的「仅此三处」改准并指向第 8 条——记录只留一份。
17. **派单形态的三处裁量**（R-D-15）。只读的评审者与下一任务的实现者并行（评审者只读差异文件、不占工作树的索引）；文档两个任务并成一次派单（同形、文件不相交，分两笔提交）；文档面的整分支终审与任务 5+6 的任务审查合并为一位审查者、代码面另派一位。代价：文档面少一个独立视角。
18. **终审后的修复一次派单、两面对行**（R-D-16）。代码面与文档面的文件不相交，两个实现者同时开工，提交一律带显式路径（`git commit -m … -- <路径>`，不暂存、不 `-a`）——带路径的提交只收点名的路径，不会把对方改到一半的文件卷进来。比批 C 的「后进的只改不提交、控制者代提交」少一步交接。
19. **hook 两句提示词的用例锁改成整段比对**（R-D-17，代码面终审的 Important）。hook 第 14 行（索引段指引）无条件输出 `memory_search / memory_get`，Skill 段用例的逐词 `contains` 恒真，到期段的新句完全没锁——审查者的变异核验里把提示句删掉照绿。改成「从标题行到输出结尾」整段逐字相等，到期段另加一条真跑用例；网关两面随缺省关同理补了两处能力位锁（stdio 面在 `bin_e2e.rs`、挂载面在 `local.rs`），此前「四处一致」只有两处有锁。这两句是本批唯一面向 Agent 的行为变化，D2 是一次性的人工门，长期靠这两条用例。
20. **终审里不修、只记档的三条**：别的进程在同一端口应答时就绪探测会被对方骗过（不加身份核对——就绪探测在子进程走到 bind 之前就能被应答，紧跟着查 `try_wait` 抓不到，要闭合须带延迟的二次活性检查）；服务端共享测试夹具仍显式开供给面；`spawn_serve` 换号重试那一半没有确定性用例。后两条见 §七。
21. **简报对行为的断言也是断言**（R-D-18）。定向复审只剩一条没解决到位：修复简报让实现者把一条冒烟用例的 rustdoc 改成「不传 scope 的无身份调用按缺省回填」，而无身份的 `memory_search` 走的是自由路径——scope 原样透传、`None` 即不过滤，`lib.rs` 的注释里就明写着「不走 resolve_scope 的缺省回填」。实现者照做，报告里也照错（「真走缺省回填」）；播种的行恰在缺省库上，两种语义用例都绿。定向复审对着代码拦下，控制者核实后把 rustdoc 改到与调用一致。与改判 15 同类：逐字文本会被照着实现，简报里对现状的断言同样会被照着写进注释——落笔前都要对码。同一次提交里顺带：新用例从编排文件的内联测试模块挪进评测测试目录（`eval/tests/`，沿既有惯例），接口总览的 MCP 行与手工验证项点明网关不带原生 skills 面（`lingtai install` 注册的正是网关，照原步骤走不到 skills 面）。

**评审轨迹**：Task 1 Approved（Minor 2：退役锁没加两名——已有裁定；一条既有栏注释带里程碑号，不是本任务重写的行）→ 修复回合 1（`14a34d2d`）→ 控制者读差异代做定向复审；Task 2 Approved（Minor 1：到期用例里一条注释带过程词）→ 修复回合 1（`1b087a58`，连同 rustdoc 压到三行）→ 控制者读差异代做定向复审；Task 3 Approved（Minor 2，都是报告措辞，不需要修复回合）；Task 4 Approved（Minor 1：`skill_render.rs` 模块文档没写「缺省关」——并入终审后的修复）。文档面（Task 5+6 的任务审查兼整分支终审）：覆盖过，Critical 0、Important 3、Minor 5，判 Needs fixes；实现者五条顾虑的处置——冻结契约引言改准，16 处联动里 14 处必要且准确、1 处带进不准的类比（改判 15 的 b）、1 处略失准（网关不带供给面），产品事实转述忠实，接入 §3.3 与接口 §3.1 的两处表述成立。代码面整分支终审：With fixes——Critical 0、Important 1（hook 提示句的用例锁）、Minor 8。一次修复派单（`a44898e2`、`61c974e5`；实现者的变异核验五个变异全杀，控制者另换一种改法抽检也红）后定向复审：17 条里 16 条已解决；第 15 条的子项没解决到位——简报让实现者把 rustdoc 写成「按缺省回填」，而无身份的 `memory_search` 走的是自由路径（scope 不过滤），实现者照做、报告里也照错（见改判 21）。修复差异本身的新增问题只有次要级别（`smoke_stdio.rs` 一条既有超长 rustdoc 多了一行、冻结契约引言的新句一行过长——后者已重新折行）。范围外观察里属于本批的两处（接口总览的 MCP 行、手工验证项的第一步）随残留一并改准。

**读数**：

| 门 | 读数 | 测量点 |
|---|---|---|
| 全量门 `scripts/test-all.sh`（基线） | ALL PASS，2320 通过 / 99 个测试目标 / 0 失败；607 秒 | `c3d2f5ea`（合并提交加端口重试修复） |
| 全量门（早期） | ALL PASS，2302 通过 / 99 个测试目标 / 0 失败；626 秒 | `a314f83a` |
| 全量门（最终） | ALL PASS，2305 通过 / 99 个测试目标 / 0 失败 / 0 忽略；685 秒（段 1 workspace 642 秒） | `61c974e5` |
| 全量门（代码尖端复跑） | ALL PASS，2305 通过 / 99 个测试目标 / 0 失败 / 0 忽略；536 秒（段 1 workspace 510 秒） | `49030762` |
| 端到端验收 `scripts/accept-m3.sh` | ALL PASS（rc=0，两次；sqlite 与 PG 两后端核心链、快照 dump→restore 冒烟、两后端等价抽检逐字段一致） | `61c974e5`、`49030762` |
| 浏览器级 `scripts/ui-verify.sh` | 不跑：`static/`、Web 路由、鉴权面与 `locales/` 自合并提交起零改动 | — |
| 行为门 D1（真二进制、无模型） | 改前对照臂 27 / 27；改后臂 28 / 28（三次） | 改前臂 `lingtai-pre`（合并后的树）；改后臂 `3b690e8a`、`61c974e5`、`49030762` |
| 行为门 D2（真模型，两臂各 6 次采样、交错起跑） | 改前 6 / 6（经 `skill_read` 读到口令）；改后 6 / 6（经 `memory_get`，id 等于播种 id，无旁路）；工具报错 0；共 0.784 美元、4.6 分钟 | `lingtai-pre` + 改前 hook；`lingtai-post-3b690e8a` + 现行 hook（hook 源文件到最终尖端逐字节未变） |
| 终扫（八模式 × 代码面与现行文档） | 意外命中 0（代码面 112 处均为允许项：缺席断言、退役锁、退役记档、原生 skills 的 `lingtai-<id>` 命名、`render_skill_md` 一族） | `a314f83a`、`61c974e5`、`49030762` |
| 测试增减 | 基线 2320 → 最终 2305：任务 3 删 13 个用例并把两个解析用例并成一个（−14）、任务 1 删 5 个（−5）、任务 4 新增缺省用例（+1）= 2302；终审修复新增 3 个（到期段真跑、挂载面能力位、临时 serve 提前退出）；测试目标数不变 | 全量门结果行求和 |

D2 的两次 6 / 6 都每次命中：回答含被要求那一条的口令、不含另外两条的。改前臂是阳性对照——场景确实经 hook 注入的目录走到读全文这一步；改后臂证明目录行给裸 id、提示句改指 `memory_get` 之后模型照做。全量门的 skip-warn 两条与基线相同（真 rerank 端点、pg_search 缺失分支），与本批无关。代码尖端复跑那一遍 test-all 开头报了两条提示（宿主 load1 4.97 高于 4；PG 测试实例上有 1 条外部连接残留），结果仍全绿。

**环境备注**：(1) 行为门 D1 的到期行播种——`[prospective] scan_secs` 被钳到下限 30 秒，播种后要等 30–50 秒目录行才出现。(2) 无会话代际（2026-07-28）的 `/mcp` 请求须在 `params._meta` 携代际信号并配 `mcp-protocol-version` / `mcp-method` 头（`tools/call` 另带 `mcp-name`），能力位里 skills 走 `extensions` 键。(3) REST 保存的 procedural 记忆恒停在 `pending`，行为门播种后要显式改状态。(4) 副产品：无头 Claude Code 能直连 http 形态的 `/mcp`（`{"type":"http","url":…}`，D2 探针实证）——`lingtai local` 降可选那一批的安装缺省可以用它。(5) 基线六遍里五遍红（LDAP 两遍、端口偶发两遍、合并语义错一遍），全是环境或合并问题，没有一遍是批 C 留下的红。

**顺带发现（批前已有，不在本批）**：既有注释里的里程碑号（`tests/rest.rs` 的栏注释、`lib_tests.rs` 的模块名 `m92_skill_catalog_tests` 等）——本批只改重写到的行，其余留给注释巡检。

**停在合并确认点**（沿批 C 的 R-C-10）：分支尖端是 `49030762` 之上的收口记档提交（只动文档：本节、§七的欠账补记、`docs/specs/README.md` 与总账的状态行、`docs/testing*.md` 的全量标准校准句、实施计划里一处旧用例名）。不合并、不推送，等用户发话。合并时的随动：顺序 B → C → D（后一批叠在前一批上）；`docs/milestones*.md` 两语补行；合并点全量门；审计账本里端口竞态那条遗留项翻成已解决；批 C 的升级提醒（`~/.lingtai-ui-verify/config-pg.toml` 删 `[storage.graph]` 与 `graph_backend` 两行）；批 D 的升级锐边（§3.6——重跑 `lingtai install claude-code`、清 `.claude/skills/lingtai-*`、要原生 skills 的部署显式设 `skills_supply = true`）。
