# 指针消费位绑定属主 + 画像轮归档行容错 + 保留期豁免收紧（批 N 七级）

> 状态：已合入本地 main（2026-12-19，合并提交 `16ec910f`，父 = main `3a02e045` + 分支尖端 `02ae3c61`；未推送；合并点收口记档见 §六「合入记档」）。2026-12-19 开工，基线 main `3a02e045`，分支 `lt-consumer-scope-guard`，代码尖端 `11f416f0`，实施计划 `docs/superpowers/plans/2026-12-19-lt-consumer-scope-guard.md`；读数见 §四，执行轨迹、裁定与仪器教训见 §六，后续账见 §七。

批 N 六级让写面拒掉了一切以 `lt:` 打头的 `sources` 条目，`lt:` 行从此只由系统侧产出。但 dream 与合规面里按前缀判定、不看 scope 的消费位还在：批 N 六级之前经写面造出的存量伪造行（scope 与被指向的行不同）仍会被它们认领，其中一处不需要伪造就能触发——owner 归档自己的画像行之后，画像轮每轮在这一位 owner 上报错中止，后面的 owner 全部饿死。本批是 `lt:` 信任面的纵深：四个消费位加「属主一致」判定，画像轮把这一类逐 owner 失败转成计数，并把 SQLite 保留期豁免的两个现存绕过收掉。

## 一、事实（落笔前逐一核过；行号取自基线 main `3a02e045`，与分支 `lt-namespace-guard` 尖端 `40f4513d` 同树）

1. 本批涉及四族指针，合法产物的落库 scope 都可以由被指向的行推出：
   - `lt:e:<episodic_id>`：dream upgrade 的 semantic 行携带；same-scope 聚类门使合法簇与产物行的 scope 恒等于原件的 scope（`tests/upgrade.rs:1321` `cluster_groups_never_cross_scope`）。
   - `lt:promote:<id>`：L1 产物行 scope = `project:<project>`（`promote.rs:655`）；`lt:generalize:<id>`：L2 产物行 scope = 项目映射到的 team（`promote.rs:847`）。
   - `lt:profile:<库用户段>`：画像件落归纳库——personal owner 落 `scope_of_owner(owner, default_user)`，team owner 落 team 主 scope（`profile.rs:104-113`）。
2. 升格轮批准对账不看 scope：`reconcile_archived`（`upgrade.rs:368`）对每个 active semantic 行的 `lt:e:<id>` 按 id 归档目标（目标须 active、episodic、未置顶）；视图 `status_by_id` 的值只有 `(status, type, pinned)`（`:373-377`），取目标处（`:386`）没有 scope 可比。
3. 升格轮参与资格判重不看 scope：`upgrade_pass` 步骤 2（`upgrade.rs:168-174`）`memories_by_source("lt:e:<id>")` 非空即 `skipped_dup`——任意 scope、任意状态的引用都算。
4. 晋升 / 泛化判重①不看 scope：L1 `memories_by_source_prefix("lt:promote:<id>")`（`promote.rs:568`）、L2 `memories_by_source_prefix("lt:generalize:<id>")`（`:746`）非空即 `skipped_promoted`。这个口返回的是完整行（`Vec<Memory>`，`backend/trait_def.rs:699`），scope 在手而未用。L2 的目标库随项目 → team 映射可变（`mapping.get(&project_slug_of(&m.scope))`，`promote.rs:740`）——改映射之后旧行留在原 team 库里，新 team 库永远拿不到泛化产物。
5. encode 的判重已按属主过滤：`encode.rs:593-597` 要求命中行 `m.scope == scope || m.scope.starts_with(&subtree_prefix)`（模块文档 `encode.rs:22-24` 记作「判重范围裁定」）——同 crate 里的既有先例，本批把它推到其余三个消费位。
6. 画像轮探测不看 scope：`probe_by_source`（`profile.rs:485-495`）用 `memories_by_source`（前缀）取 id、逐条精确核对成员后返回首见，任意 scope。探测在 LLM 调用之后（`:423`），`Some(old)` 分支直接 `lt.update(&old.id, &new, …)`（`:465`）。
7. 画像轮单 `?` 中止整轮：`profile_pass` 的逐 owner 循环是 `profile_owner(…).await?`（`profile.rs:227`）——任一 owner 的 `Err` 直接上抛，后序 owner 本轮不处理。
8. 首见行已归档 → 整轮报错：画像件 `new` 的 status 恒 active，`lt.update` 落到存储层 `update_memory` 的归档守卫——`WHERE id = ?13 AND NOT (status = 'archived' AND ?6 != 'archived')`（`sqlite/memories.rs:89`，PG 同形 `pg/memories.rs:166`），0 行命中返回 `IllegalTransition`（`sqlite/memories.rs:102-107`）→ 经第 7 条的 `?` 中止整轮；水位不写，下一轮重演，每次先付一趟 LLM 调用。触发条件不需要伪造：owner 归档自己的画像行，之后本库输入再变。
9. `ProfileReport`（`profile.rs:152-166`）是七个 usize 字段的 `Copy` 结构；结构体字面量构造全仓只有定义一处；事件 payload 的键在 `finish_with_event`（`profile.rs:498`）手写；调度层日志逐字段列出（`lingtai-server/src/dream_sched.rs:465-476`）。`skipped_archived` 这个名字全仓未占用。
10. 保留期「被引用豁免」两后端形态不同：
    - SQLite（`sqlite/compliance.rs:32-43`）整列 LIKE：`m.sources LIKE '%"lt:t:%' || t.id || '%' OR m.sources LIKE '%:' || t.session_id || ':%'`。第二析取式不要求 `lt:t:` 前缀；SQLite 的 LIKE 对 ASCII 大小写不敏感。两条都是**现存**的保留期绕过：客户端写一条 `x:<session>:y`（不需要 `lt:`，写面不拦）或 `LT:t:<machine>:<session>:<hash>`（批 N 六级的判定区分大小写，不拦），持有者引用的那条转录就免于清理。
    - PG（`pg/compliance.rs:518-532`）走 `jsonb_array_elements_text` 元素级、前缀锚定 `lt:t:%`，但两处 LIKE 把 `t.id` / `t.session_id` 直接拼进模式——session id 里的 `_` / `%` 是通配（`sqlite/compliance.rs:24-26` 的注释记作「保守侧，记档接受」）。
    - 同一文件里已有正确的写法：`SqliteStore::memories_by_source`（`sqlite/memories.rs:810-819`）用 `json_each` + `substr` 逐字节等值，注释点名「不用 LIKE：SQLite LIKE 对 ASCII 大小写不敏感」。
11. 保留期豁免没有按 owner 绑定（两后端同）：`t.owner` 与 `m.scope` 之间没有判定。绑定要在 SQL 里把 owner 映射成 scope（default owner → `personal:<default_user>`，`common.rs:11-17`），等于给 `purge_expired_transcripts_ids` / `count_expired_transcripts` 两条存储契约加参数。
12. 现有用例面：
    - 保留期：`sqlite/tests/export_purge.rs:531 / :637 / :693` 与 `dual_tests/compliance.rs:16 / :117`；夹具全是合法的 `lt:t:` 两形态，没有用例钉住上面任何一种绕过形态。
    - 升格：`tests/upgrade.rs:1390` `legacy_pending_cross_scope_proposal_is_not_cleaned` 钉了 `skipped_dup == 2`——alice 库的存量提议引用了 alice、bob 两侧原件，两名成员都被判重滤除。
    - 画像：`tests/profile.rs` 十三条；夹具 `chat_returning`（恒定应答）与 `dead_chat`（整轮不可达）。

## 二、设计

1. **批准对账只认同库指针**。`status_by_id` 的值加 scope；取到目标后先比 `sem.scope == target.scope`，不等 → `debug` 日志后 `continue`（与置顶原件同档：存量行稳态下每个升格轮都会撞到，不进告警面）。归档后的视图回写带上 scope。同库的其余判定（active、episodic、未置顶）与次序不变。
2. **参与资格判重只认同库引用**。新私有函数 `referenced_in_own_scope(lt, episodic) -> anyhow::Result<bool>`：`memories_by_source_prefix("lt:e:<id>")` 一次取回前缀命中的整行（与 `memories_by_source` 同一元素级前缀语义、id 升序、静默——`backend/trait_def.rs:694-699` 的本意就是「免 N+1 回读」），存在 `row.scope == episodic.scope` 即 true。状态口径不变（任意状态的承载行都算）。
3. **晋升 / 泛化判重①只认目标库的指针行**。L1：命中行须 `row.scope == target`（`project:<project>`）；L2：须 `row.scope == team`（映射的 team）。返回值已是完整行，不多取一次。
4. **画像件探测绑定本人库，并提前到 LLM 调用之前**。`probe_by_source(lt, source, scope) -> anyhow::Result<Probe>`；`Probe { Absent, ArchivedOnly, Row(Box<Memory>) }`（行装盒——否则 clippy `large_enum_variant`：`Memory` 约 328 字节，另两个变体不带数据）：`m.scope == scope` 且精确含键的行里取首见的**非归档**行；只有归档行 → `ArchivedOnly`。别库里的同键行不更新、不当锚；实现上用 `memories_by_source_prefix` 一次取回前缀命中的整行、在内存里比 scope（静默，不触 recency）。
5. **归档的画像件不更新、不复活、不调 LLM、不中止整轮**。水位检查通过、输入非空之后、LLM 调用之前探测：`ArchivedOnly` → `skipped_archived += 1` → 写水位 → 落事件 → 返回报告。水位推进后下一轮安静，直到输入再变。
6. **报告与可观测面**：`ProfileReport` 加 `skipped_archived: usize`；事件 payload 加同名键（additive）；调度层 `info` 日志加同名字段。模块文档的契约「返回 `Err` 仅当整轮不可达或底账读写失败」从此成立——已知的逐 owner 失败类只有归档一种，已在函数内转成计数。
7. **保留期豁免两后端统一成「元素级 + `lt:t:` 前缀锚定 + 精确子串」**，两形态（旧行 id 指针、内容寻址指针）保留：
   - SQLite：`EXISTS (SELECT 1 FROM json_each(m.sources) je WHERE substr(je.value, 1, 5) = 'lt:t:' AND (instr(je.value, t.id) > 0 OR instr(je.value, ':' || t.session_id || ':') > 0))`。
   - PG：`EXISTS (SELECT 1 FROM jsonb_array_elements_text(m.sources) AS je(val) WHERE starts_with(je.val, 'lt:t:') AND (strpos(je.val, t.id) > 0 OR strpos(je.val, ':' || t.session_id || ':') > 0))`。
   - 语义变化（都是收紧）：SQLite 不再豁免「没有 `lt:t:` 前缀但含 `:<session>:`」「`LT:t:` 大小写变体」「id 恰被切断分布在相邻两个元素之间」；PG 不再把 session id 里的 `_` / `%` 当通配。「同 session 多段共享豁免」「非 active 引用不豁免」「dream 水位豁免」不变。存储契约的签名不动。
8. 两侧的 rustdoc 同步改写：SQLite 侧删掉「整列 LIKE」「双后端形态微差」「session_id 含 `_` 记档接受」三段，PG 侧的形态描述改成与代码一致。

## 三、边界

- **不做**：
  - 保留期豁免按 owner 绑定（要给两条存储契约加参数，波及两实现与测试替身；批 N 六级之后合法行的 owner 天然一致，剩下的暴露面是存量伪造行与跨 owner 的 session id 撞号）→ §七。
  - 存量伪造行的巡检与批量处置（等仓库主人裁定）；本批只是让消费位不再认领它们——行本身不动（不删、不改状态、不落版本）。
  - pending / conflict 状态的画像行：现状是 `lt.update` 翻回 active，保持不动 → §七。
  - `new.validate()` 失败路径：画像件是 user 型，校验只可能败在 scope 形状上，而 scope 出自 `scope_of_owner` / team owner 串，实际走不到；保留 `?`。
  - 循环层兜底（未知错误计数后继续）：没有可测的注入口，且第 6 条之后剩余的 `Err` 按契约只有全局性故障（底账读写失败、chat 不可达），中止是对的。
  - encode 判重（已绑定，事实 5）；Rewrite 软失效联动、`source_view`、图谱面的指针消费（读路径已由批 N 五、六级处理）。
- **不溯往**：存量跨 scope 指针行留在原处。其中「存量 pending 跨库提议」人工批准之后，提议行所在库的原件照旧被对账归档，另一库的原件不再被归档（保持 active）。
- **须记档的行为变化**：`legacy_pending_cross_scope_proposal_is_not_cleaned` 的 `skipped_dup` 从 2 变 1——bob 侧原件不再被 alice 库的提议压制，重新获得升格资格（单候选不成簇，该用例本轮仍不产提议）。映射改过的 team 同理重新获得泛化。
- **行为门不适用**：本批不动 prompt、解析语义与检索排序，判定全在 LLM 输出之后的确定性代码里，由 mock chat 的集成用例覆盖。
- **不动的面**：REST / MCP 的路由与应答、Web UI（`static/` 与 Web 路由文件零改动）、存储契约签名、schema 与迁移。

## 四、验收读数

验收口径（读数收口时填在 §六）：

- **尖端全量门**：`scripts/test-all.sh`（`--all-targets`，四段）在分支代码尖端上跑——预期用例数 2471 → 2479（lingtai-store lib +1、lingtai-dream tests/upgrade 18 → 20、tests/promote 16 → 18、tests/profile 13 → 16），零失败；PG 臂真跑（保留期用例的 pg 臂在内）。
- **变异核验**：十五条（保留期 SQLite 3 + PG 2、升格 2、晋升 / 泛化 2、画像 6），每条 killed 须有 FAILED 的用例行；PG 臂两条带 DSN 跑；基线组不绿即中止。
- **不重跑的面与依据**：ui-verify 与 accept-m3——`static/`、Web 路由文件、serve 的路由与应答零改动，收口时以 `git diff --stat` 的空输出为据，按面等价采纳。
- **行为门**：不适用（§三）。

## 五、对标（产品事实为「推断」，未逐条核过文档）

| 议题 | 业界做法 | 本仓现状（改前） | 本批 |
|---|---|---|---|
| 引用别的对象的自动化动作 | 对象级授权在每个引用点校验：调用方拿到的引用不代表有权对被引用对象动手（OWASP API Security 的 BOLA 一条） | 四个消费位只看指针字面、不看属主 | 消费位加「承载行与目标同库」 |
| 用户明确处置过的自动化产物 | 推荐类系统把「不再显示 / 归档」当作负向信号，不自动重生成 | 归档的画像行每轮被撞、整轮报错 | 归档即不再归纳，水位推进 |
| 多租户定时任务的失败隔离 | 单租户的有毒状态计失败后继续，不拖垮其余租户（bulk 操作的 partial failure 语义） | 单 `?` 中止整轮，后序 owner 饿死 | 已知的逐 owner 失败类转计数；全局性故障仍中止 |
| 保留期 / 法务保全的豁免判定 | 豁免是显式的链接记录 + 精确匹配，不在自由文本上做模式匹配 | SQLite 整列 LIKE、无前缀锚定、大小写不敏感；PG 把用户串当 LIKE 模式 | 两后端元素级精确匹配；owner 维度的链接化记后续账 |

## 六、执行轨迹与门

- 规格与计划 `2c11f34a`；分支 `lt-consumer-scope-guard`（基线 main `3a02e045`）。计划订正两笔：`c94f2855`（任务 1 的 PG 替换片段多带一行收尾括号）、`cc769232`（派发前预演抓到的七处，见下）。
- 任务 1 `92395539`；任务 2 `905e4416` + 注释订正 `c0bfd854` + 审查 Minor 补丁 `d68bdd59`；任务 3 `b067aeb0` + 审查 Minor 补丁 `c0f92626`；任务 4 `630a4849` + 控制者补丁 `71700fab` + 审查 Minor 补丁 `039bd646`；计划随动 `dcb86612`；任务 5 `3f665f98` + 审查 Minor 补丁 `375d230c`；整分支终审后的修复波次 `12ead606`；收口记档是其后的一笔。代码尖端 `11f416f0`。
- **门**：尖端全量门 ALL PASS **2479 / 0 / 99**（`640` 秒）——`scripts/test-all.sh` 四段在 `11f416f0` 上实跑（`^test result:` 行求和、99 个 Running 段）；同一读数此前在 `71700fab`（729 秒）与 `12ead606`（637 秒）上各得一遍，三次之间只有文档与注释提交；尖端这一遍起跑时宿主 load1 = 7.90，PG 实例上 6 条外部连接全在非测试库（`lingtai_ui` / `lingtai_m73pg` / `lingtai_m82p`），测试库没有共存的全量。变异十五条全部 killed（`11f416f0` 上；`71700fab` 与 `12ead606` 上同；基线四组全绿，每条都有点名的 FAILED 用例行；store 组带 PG DSN，S1 / S2 / S3 打 sqlite 臂、P1 / P2 打 pg 臂）。ui-verify 与 accept-m3 不重跑：`static/`、Web 路由文件、`scripts/`、`integrations/`、配置示例零 diff，serve 只多一行调度日志。合并点读数见本节「合入记档」。
- **审查链**：任务审查五组 Approved（任务 1–5；Minor 共 1 + 3 + 2 + 2 + 2 条全部处置，其中任务 2 的「夹具串带批次名」普查后连任务 3、4 片段里的两处 rustdoc 一并改成日期）；整分支终审（opus）「可合并」0 Critical / 0 Important / 6 Minor → 修复波次 `12ead606` → 定向复审（opus）七条全部处置、无新的 Critical / Important（两条不阻塞的 Minor 与一条范围外观察随尾项 `11f416f0` 处理）。
- **执行订正**（计划与现实的差）：
  - 预演（派发前在临时检出里按 TDD 顺序真跑任务 2–5）抓到七处干跑与自检看不见的缺陷：红测引用未出生的字段（编译错而非断言红）、归档用例没证到它声称的路径（第二轮同一份正文走「内容未变」短路到不了归档守卫）、原样断言的基线取在状态翻转之前、同毫秒落库的 id 先后不定（红测时红时绿）、探测片段没跟上设计复核（仍是取 id + 逐条回读）、模块文档片段丢了列表项头、clippy 两处（`large_enum_variant`、`double_ended_iterator_last`）。
  - 既有用例数按 `-- --list` 取（数 `#[tokio::test]` 把注释里的算进去，18 写成 21）。
  - 实现者核出两处片段缺陷：任务 1 的 PG 常量替换片段多一行收尾括号（落盘即 PG 语法错，本地无 DSN 看不见）；任务 4 的 after 动作插入文本带锚点行副本（落盘即模块文档重复一行）——后者预演的 `sync` 照样报等（片段确实逐字节在场）。
  - 计划把 `cross_scope_reference_does_not_mask_upgrade_eligibility` 的红点写偏：旧代码轮首对账先把原件跨库归档，它进不了候选窗，红在成簇断言而不是 `skipped_dup`。
- **裁定**（全账在执行账本，这里只列会影响后续的）：
  - 保留期豁免不按 owner 绑定（要给两条存储契约加参数）——记 §七；对账跳过跨库指针记 `debug`（存量行稳态下每轮都撞到，`warn` 会刷屏）。
  - `Probe::Row` 装盒而不是 `#[allow]`；报告字段并入红测步骤当脚手架。
  - 归档画像件的窄窗（探测在 LLM 之前、update 在其后）本批不兜：一次性自愈，文档写准，闭合路径记 §七 第 6 条。
  - 畸形 4+ 段 scope 与精确相等的交互（同簇每轮重提）本批不改——动的是前一批的「按三段收窄」裁定，修法等仓库主人裁定（§七 第 7 条）。
- **仪器教训**：
  - 派发前预演，红测态与转绿态各连跑二十五遍：干跑（锚点恰一次）与派生自检都过了的计划，真跑仍抓到七处。
  - 手写替换文本会丢行或带重复：给自检加了「锚点每行在文本里找相似行」与「首尾形态一致」两项。
  - 设计复核改了计划文本要回头核片段——文本与片段是两份拷贝。
  - 落盘器按「第几处」重落要先打印清单再数序号；它不幂等，重落「before 插入」会重复定义。
  - 子代理的显示层会丢改测试输出与 `assert_eq!` 里的数字（实现者与审查者各撞一次）：读数以落盘文件为准，数值用 grep / od 对字节核。
  - 变异文本里 Rust 字面量的内嵌双引号要转义——S3 首轮是编译错，不算 killed。

### 合入记档（2026-12-19）

仓库主人 2026-12-19 裁定「继续」——对上一报告「停在合并确认点」的放行。合并提交 `16ec910f`（非快进，父 = main `3a02e045` + 分支尖端 `02ae3c61`；合并树与分支尖端同树 `cd9a318f`）。合并点全量门**不在主工作区重跑，按树等价采纳**：合并树就是分支尖端的树，分支尖端相对实跑门的代码尖端 `11f416f0` 只多一笔文档提交（收口记档 `02ae3c61`，六个文档文件；没有任何用例读取这几份文档），所以上面「门」一条的读数就是合并点的读数——**2479 / 0 / 99**（640 秒，`scripts/test-all.sh` 四段）与变异十五条全 killed。ui-verify 与 accept-m3 同理不重跑（`static/`、Web 路由文件、`scripts/`、`integrations/`、配置示例零 diff）。未推送——推送单独等令。

## 七、后续账

1. 保留期豁免按 owner 绑定（`purge_expired_transcripts_ids` / `count_expired_transcripts` 加 `default_user` 参数，SQL 里 owner → scope 映射后限定 `m.scope`）。
2. 存量伪造行巡检与批量处置——等仓库主人裁定；巡检口径可直接复用本批的四条「跨库指针」判定。
3. pending / conflict 画像行的处置口径（现状：下一轮内容变化时被 `lt.update` 翻回 active）。
4. 画像探测的前缀共享：用户名互为前缀时（`lt:profile:a` 命中 `lt:profile:ab`、`lt:profile:abc`），一次查询会多取回若干整行、在内存里滤掉；只在该 owner 输入变化的那一轮发生，先观察。
5. 批 N 六级规格 §七 的其余条目不变：后端契约静默读口（`ensure_identity_row`、直连 `memory_get`）与 REST 三条写面的取行次序、重嵌改静默读、`/api/conflicts` 侧记忆快照、`source_view` 触 recency 失败降级、`memory_add` 的 `sources` 参数描述。
6. 画像轮探测与更新之间的窄窗（探测在 LLM 调用之前、`lt.update` 在其后）：① 期间画像件被归档——update 撞归档守卫，整轮 `Err` 一次、水位不写，下一轮按已归档跳过（后面的 owner 延后一轮，不饿死）；窗口内被 per-user purge 物理删行（NotFound）同样一次性自愈。② 期间人工编辑画像件、且编辑结果恰与 LLM 产出相同——「内容未变」比对的是探测时刻的快照，会多写一个内容相同的版本（覆盖人工编辑的行为改前改后一致，pinned 不受影响）。闭合路径（终审建议，本批不做）：`lt.update` 报 `IllegalTransition` 时重探测一次，`ArchivedOnly` → 计 `skipped_archived` + 写水位 + 落事件，否则上抛——生产侧改动很小，难的是测试夹具。
7. 畸形 4+ 段 scope 的 episodic 原件成簇：提议按既有「三段收窄」裁定落在截断后的 scope（`upgrade.rs` 的 `proposal_scope`），与本批的精确相等两头都不过——原件不再被对账归档、同簇每轮重提（LLM 判 true 时每轮多一条提议；改前归档原件、只提一次）。前提是经 REST 直接构造的 4+ 段 scope（encode 永不产出）。修法二选一：截断分支改取 `majority_scope`（动既有「按三段收窄」裁定），或维持现状、接受这个窄边缘——等仓库主人裁定；本批只在代码处留一句指针（`proposal_scope` 截断分支的注释，只写规格文件名不写目录——归档后路径会变）。
