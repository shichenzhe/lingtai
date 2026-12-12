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

## 三、仍待用户裁定（默认没动）→ **2026-12-11 已裁定，逐项落地见 §六**

- 约 21 个配置结构体是否加 `deny_unknown_fields`（本次只改文档表述）。
- `lingtai watch` 去留。
- LICENSE、README 一键安装入口。
- `engine.rs` 超 2000 行的单一职责硬上限。
- 集群首启扩展竞态是否根治；生产样例是否钉 ParadeDB 版本。
- 是否提交 / 合并本分支。

## 四、验证证据

- 修复批次收官时的全量门 `scripts/test-all.sh`：`ALL PASS`，2132 通过 / 0 失败（双后端 + LDAP 真库实跑），用时约 55 分钟。
- 其上叠加的 WebUI 批次见 [2026-12-11-webui-management-console.md](2026-12-11-webui-management-console.md)。

## 六、2026-12-11 后续裁定与落地（fix-followup-decisions）

§三 的待裁定项当日由用户一次给出七条决定（原话见下表「裁定」列）并全部落地：

| 待裁定项（§三） | 裁定 | 落地 |
|---|---|---|
| 约 21 个配置结构体是否加 `deny_unknown_fields` | 加（「未知键……如果确定多余就去掉」） | 29 个结构体（服务端 23 / 模型接入 3 / 客户端 3）全部拒绝未知键——拼错或残留已废弃的键在解析层报错指名；逐段守卫（服务端 31 段 / 客户端 4 段）与仓库样例严格解析守卫 |
| `lingtai watch` 去留 | 移除（「如果功能有问题或者和其它功能重复先确认下保留哪个好」——确认结果：它同步的是 Markdown 记忆文件而非底账，对现行 Claude Code 记忆布局零同步，与 hooks / `session ingest` / `pull` 重叠） | 独立提交（03336b4）可单独回退；顶层子命令 16 → 15；客户端配置 `memory_dir` / `watch_scope` 两键随之移除（残留行启动报错指名） |
| LICENSE、README 一键安装 | 先不打 tag | 未动（一键安装在打 tag 前本就不可用——`/releases/latest` 404） |
| `engine.rs` 超 2000 行 | 未裁定（不在本轮七条内） | 未动 |
| 集群首启扩展竞态是否根治；生产样例是否钉 ParadeDB 版本 | 根治；样例走本机 `lingtai-pg17-all`，ParadeDB 版本没必要再钉 | 库级引导锁（键按库 OID 派生）串行化建扩展 + 迁移，AGE 建图同锁；`deploy/compose` 换 `lingtai-pg17-all` 与 PG17 卷布局，守卫从「卷用 PG18 布局」改为「库镜像与卷挂载匹配」 |
| 是否提交 / 合并本分支 | 提交合并到 main | 按主题六笔提交（4b6a3b5…68b2da8），`--no-ff` 合并进本地 main（2a09ea3，未推送） |

另有两条不在 §三 清单内的裁定：**超管可读、写他人底账**（读门三态对超管放行、写面 `owner` 裁定单点、工作台底账清单行链接化与溯源链接带所有者——浏览器套件 101 → 107 项）；**中文用词保留**（零改动）。

顺带补的守卫盲区：浏览器套件开跑前先过**脚本语法门**（`scripts/ui-verify/syntax-check.cjs`，带 `import` 的 `.js` 复制成 `.mjs` 再查——裸 `node --check` 对它恒回 0），接线有源码守卫锁定「排在 `--build` 之前」。

验证证据（最终树上一次跑全）：

- 全量门 `scripts/test-all.sh`：`ALL PASS`——workspace 95 目标 2182 通过 / 0 失败（双后端 + LDAP 真库实跑；Neo4j 缺省不注入），examples / clippy（`-D warnings`）/ fmt 三段均过，总计 3189s。中途两轮失败各有处置：① 旧守卫 `production_sample_db_volume_uses_the_pg18_layout` 因样例库镜像换 pg17-all 而红——按新口径改写（镜像 / 卷挂载 / 预载三断言）并做 3 组变异核验；② 新守卫两处排版不合 rustfmt——fmt 归一后按最终树重跑全门。
- 浏览器级 `scripts/ui-verify.sh --build --form both --suite all`：497/497（页面 82 + OAuth 59 + 管理控制台 107，两种交付形态；上轮 485 → 497）。
- 端到端首启冒烟（生产样例库 + 宿主 serve ×4 同时首连）与集群参考栈整栈重跑（全新卷、三容器零重启）：读数记 docs/deployment §7.1。
- `lingtai-cli` 全套（`--no-fail-fast` 逐二进制）：主二进制 353 + bin_e2e 10 + cli_e2e 1 + cli_lang_e2e 5 + eval_selfcheck 2，全过。
- 六笔提交中的四个部分暂存点（4b6a3b5 / 079be43 / befc8d4 / 0865a37）逐点 `cargo check` 通过（bisect 友好）。

## 五、运维影响

- **MSRV 抬到 1.91**：新代码一律写 let 链（嵌套 `if` / `if let` 会被 clippy 拦）；`x % k == 0` 写 `is_multiple_of`。
- 每次 schema 版本抬升都会让开发库被最低版本拒绝门拒掉（未发版迁移截断的既定裁定）——首发前必须换成真增量迁移。

## 六、推荐批次收口（2026-12-12 合入 main，236b95f）

七条裁定合入后的推荐批次四项，全部收口：

1. **同事姓名 `/api/me/peers`**（977be83）——非超管可见本人 + 所在团队全部成员的
   `{username, display_name}`（排序、未登记为 null、界面回落用户名）；不开全量用户目录
   （他队与陌生用户不出面）。工作台姓名表第四来源；console 套件 107→109 项。
   - **回归与修复（9f2a296）**：该端点属 `/api/me` 自助面，鉴权关闭形态（没配 `auth_token`）
     无身份恒 401；工作台 `app.people()` 直接经 `api()` 去取，而 `api()` 的 401 分流跳
     `/login`（该形态下是 404 空白页）——会话页与交接单页（列表 + 详情）一打开即被弹走，
     其余页面不受影响。修法：取同事姓名前先问身份（`selfFace`），鉴权关闭就不取，与
     `adminUsers` 的既有门同法；服务端契约不动。页面套件「鉴权关闭」段原先只访问个人
     设置页（漏网原因），新增四页停在原页的检查——修前 82/87，修后两种交付形态 pages
     87/87、oauth 59/59、console 109/109。同批顺手：ui-verify 发布形态替身的沙箱规则改用
     真实路径（仓库在软链之下时逻辑路径屏蔽不到，自检会中止）。
2. **`session ingest --follow`**（103581f）——持续采集：每轮完成后把本轮开始时刻
   （RFC3339 纳秒）作下一轮 `--since` 水位线；四家适配器 mtime 过滤改全精度（原两侧
   截秒 = 同秒文件永远重发）；与 `--dry-run` 互斥，`--follow-interval` 缺省 30s。
   watch 移除后的常驻替代路径。
3. **模型接入设置热加载**（3c2d33a）——`PUT/DELETE /api/system/settings/llm` 保存成功后
   按「文件基线 + 库内文档」逐槽重建运行客户端（检索 embedder/reranker/查询改写、L0
   chat、写入面 extractor/judge、dream 双模型、采集 vision）；槽挂 llm_settings 进程级
   全局态（`HotAttach::attach`），AppState 零新字段；`restart_required` 热刷新后恒 false
   （未装配面回落重启旧语义）；GET `running` 改读生效快照。行为证据 tests/hot_reload.rs
   （wiremock A/B 端点全链）+ 变异核验；console 套件「系统设置」条目随动热加载语义。
   - **适用前提更正**：这里的「保存后即时生效」只覆盖处理保存请求的进程；跨进程缺口与
     补法见 §七。
4. **错误文案本地化评估**（裁定不动代码）——协议层英文错误串是面向 Agent 的稳定契约；
   Web UI 已有本地化管道（ApiError 挂 code/field、showErr 中文模板）；两个窄收口点
   （HTTP 前缀、q 语法错误）收益有限不做；日后若做只加 additive `code` 不改 error 原文。

验证读数：全量门 `ALL PASS`（2552s，96 目标零失败）；浏览器级 501 项全过（页面 82×2 +
OAuth 59×2 + console 109×2 + 沙箱 1，console「系统设置」条目按热加载语义随动后重跑
219/219）；clippy `-D warnings` 零告警；密钥扫描 0 命中。推送待授权（origin/main 仍
e762470）。

## 七、跨进程传播批次收口（2026-12-12 合入 main，06e25e9）

§六第 3 项热加载的缺口：槽位重建只有保存接口这一个触发点，只作用于处理请求的
进程——集群形态（2 个 api 副本 + 1 个 worker）下其余副本与跑 dream / 采集调度器的
worker 仍按旧配置运行到重启。用户裁定：「做，30 秒缓存后从数据库重新获取即可」。

- **方案**：进程内槽位即缓存；每个 serve 进程（所有角色，api 副本不跑调度器但持有
  检索 / 生成 / 写入面槽位）跑 30 秒一轮的传播循环——读回库内文档密文，与上次相同
  不解密不重建，变了才解密并逐槽重建。变更探测单源 = 上次读到的密文（取代原明文
  指纹）；保存接口与传播循环共用同一个拉平入口。读库失败下轮重试；不可解密单次
  warn 沿用当前配置（在设置面重新保存可恢复）。设置面 GET 读前先拉平。
- **退役 `restart_required`**：GET / PUT / DELETE 响应不再带该字段，DELETE 回 `{}`；
  前端去掉重启提示条与「待生效」标签及对应 i18n 键。
- **验证读数**：全量门 `ALL PASS`（626s，97 目标 2188 过 0 失败；跳过仅 Neo4j 未注入 /
  rerank 真端点未配 / 本机无 pg_dump 三类预期）；浏览器级 511/511（页面 87×2 +
  OAuth 59×2 + console 109×2 + 沙箱 1）；clippy `-D warnings` 零告警；密钥扫描 0 命中。
- **行为证据与边界**：`tests/llm_propagation.rs` 在单进程内模拟多进程（把先前的密文
  回写库内制造滞后态，1 秒循环启动后 l0 打回原端点、旧端点不再被调）；接线由源码
  守卫锁定（启动在调度器角色门之前、间隔 30 秒）；变异核验两组各自必红。**未做真实
  双进程实测**。
