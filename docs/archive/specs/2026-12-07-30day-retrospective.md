# 30 天成本复盘（2026-11-07 → 2026-12-07）

> 过程产出记录（复盘报告 + 沉淀落地账）。现行规约以 CLAUDE.md「防返工规约」节为准，
> 本档是那五条的「为什么」与证据链。

## 一、复盘范围与总体形态

| 维度 | 读数 |
|---|---|
| 提交总量 | 1177 commits / 105 merges（23 天有产出，峰值日 123） |
| 类型分布 | feat 296 · docs 316 · fix 153 · refactor 76 · test 41 · chore 27 · style 17 |
| 真 revert 提交 | **0** |

**正面结论**：分支 → spec → SDD 账本 → 四段门禁 → merge --no-ff 的主干保护完全有效，
30 天零回滚成本。**全部质量成本集中在两类：批次内返工（fix/审查修复轮）与跨批次勘误
返工（发现早先的判断错了再返工）**。复盘焦点因此不是「防回滚」而是「防返工」。

## 二、事件清单（按成本量级）

### 返工/方案回退类

| 事件 | 成本 | 证据 |
|---|---|---|
| M106 敏感记忆零产出三步收敛 | 3 次落码+四门全绿+merge，前两次行为无效（system 增补段 0/3 → user 前缀 0/3 → 三件套 3/3） | `.superpowers/sdd/2026-12-06-lingtai-m106-encode-redact-addendum/plan.md` 进度日志 |
| 批 15 R-B15-1/2 涟漪 | 1 个语义默认值变更 → 7 个 fix commit 全仓测试夹具联动（种子 pending 批转 active） | b15 progress.md |
| M97 终审五修 | 5 个 fix：死键、文案键化 9 处、链接前缀、逗号形态、page 壳语言 | m97 progress.md |
| CLI/MCP 两轮更名残面 | accept-m3 旧命令名、config.example 漏扫、gen 残留、hooks 引导语五处、旧名残面 21+4 处 | 批 11/13 账本 |
| 编号考古出清 | 8 crate 数千处注释清洗 + CLAUDE.md/docs 两轮大出清 | 批 14 / 12-07 提交链 |
| rustfmt 漂移 | ≥4 处（一次 14 文件）→ b29 pre-commit hook 已根修 | b15b |

### Bug 类代表样本

敏感记忆零产出（M106）、检索默认面含 pending（R-B15-1）、dream 可淘汰人写条目（B1）、
local 网关无超时挂死（C1）、purge 牵连他人交接单（15c6ad6）、状态机竞态（361efea）、
重复提案被拒对（6a00fd6）、归一化设计了没接线（M97-R5）、前端消费不存在的 DTO 键
（M108 四死键）。

### 环境假象类（每次都差点被当代码回归）

IO 饥饿挂死 ×3（→ load 守卫已落地）、PG 守卫锁滞留 40+min、僵尸 watcher 污染连接面、
双跑 tee 交错、rtk 显示层误导 ×2（见 R2）、psql 垫片手建 ×2（→ 已固化进 accept-m3）、
eval 跑次坑一族（→ 已固化进 testing.md §1.7）。

### 新发现（本次复盘暴露）

**SDD 账本文件损坏**：b11/b12 三个 progress/plan 文件混入大量 `611611`/`612612` 数字
噪声——`.superpowers/sdd/` 不入库，损坏静默、无版本兜底。对策 = 防返工规约第五条
（批次收官把终态裁决段滚动进 docs/specs）。

## 三、共性根因（跨类归因）

### R1：计划层断言未经验证就下发（最高频，≥9 次）

- backlog 机制表述错误 → M106 照修 → 三步收敛（真因反转：代码早已全链替换式）
- M97-R1 plan 内嵌测试原稿双 bug（OnceLock 断言必败 + 并行竞态）——没跑过就进了 plan
- M97-R2 plan 断言与 RFC 7231 矛盾
- M97-R4 spec 前提「CLI 纯英文」建立在 grep 漏子目录上
- b11-T1 brief 侦察 3 处错（「无 name」/struct 实况名/include_str 指针）
- M97-R3 改造清单漏 10 键；M108 四死键 = 前端消费面没对照 DTO 键面核过
- R6-C① 收口漏曲线半边事后补

**机制**：SDD 流程里 plan/brief 是指令，但指令中的事实断言从未被要求「落笔前逐条
机械验证」。实现者发现断言错 → fix round 或扩围，一轮返工起步。

### R2：显示层/二手读数被当结构事实采信（2 次事故同根因）

rtk 过滤后的 `git log` 读数 → M110 误判「merge 被吞 --no-ff」→ 多余 merge 重放，差点
重写已 push 历史（cat-file 铁证零损坏）；rtk 精简的 `ps` 输出 → 批 15 误判 test-all
挂死 → 双跑并行 tee 交错写日志。同族：SIGTERM 杀测试日志无 FAILED 段差点被当代码回归。

**机制**：token 优化代理对浏览性读数有效，但结构事实（拓扑/活性/父指针）被过滤层
改写后形成假象，凭假象行动 = 纯损回合。

### R3：门禁只验组装正确，不验行为有效（最贵的一次）

M106a 四门全绿 + merge 后 eval 复跑才发现 PROD=0；M106b 又一轮全绿+发布后三发仍 0；
最终靠稳定性重放实验矩阵（A 0/3、B 2/3、C 2/3、D 3/3）定案。M97-R5 同型：归一化函数
设计了、文档如实写了、四门照样全绿——但 `parse_pref` 零调用方，根本没接线。

**机制**：四段门禁验证「代码组装没坏」；LLM 行为类/接线类改动的有效性证据（真模型
采样、调用方核实）不在 merge gate 内，无效改动一路绿到 main。

### R4：全局语义/契约/命名变更的涟漪面无预判清单

R-B15-1 默认可见集变更 → 7 crate 夹具联动（种子的隐式全局假设）；CLI 更名两轮残面 +
批 11 终扫漏 `config.server.example.toml`（扫描面没显式枚举文件类型）；契约/DTO 扩位
每次全仓机械随动（VersionRow 14 处、mock 桥三处 E0046、MemoryDto 三连 fix——后者是
有意的编译期强制设计，成本已知）。

### R5：环境异常与代码回归的判别靠人肉记忆

IO 饥饿、PG 锁滞留、双跑互 truncate、psql 垫片——每类发生 2-3 次，靠 memory 与
CLAUDE.md 文字规则兜着，判别入口此前只有 load 守卫一处自动化。

## 四、沉淀落地（本档同步记账）

| 落点 | 内容 | 对应根因 |
|---|---|---|
| CLAUDE.md「防返工规约」节 | 五条：计划断言先验证 / 行为门 / 结构事实走原始命令 / 全局变更附涟漪清单 / SDD 账本兜底 | R1 / R3 / R2 / R4 / 账本损坏 |
| `scripts/test-all.sh` | 启动自检扩展：PG 测试实例 lingtai% 库残留外部连接检测（psql 缺席走容器垫片；WARN 非硬失败） | R5 |
| `scripts/accept-m3.sh` | psql 容器垫片固化（缺省 15436 布局自动垫，`LINGTAI_ACCEPT_DOCKER_CTX`/`LINGTAI_ACCEPT_PG_CONTAINER` 可覆盖） | R5 |
| `crates/lingtai-server/tests/static_ui.rs` | i18n 双向键集守卫 `i18n_js_keys_bidirectional_guard`：缺键方向（JS 引用 ⊆ 字典）+ 死键方向（字典 − 消费面 = 空，动态模板前缀显式登记）；顺手清掉两个存量死键 `common.delete` / `tr.untrusted.note` | R1（死键族） |
| docs/testing.md 双语 §1.7 | eval 跑次运维守则（环境/内联 TOML/stderr 进度/挂死判定与试探先行/时长口径） | R5 |
| docs/testing.md 双语 §5.3 | PG 残留连接自检 + psql 自动垫片两条同步改写 | R5 |

**评估后不落地项**（记档备查）：

- mock 桥转发宏——编译期强制是设计意图，转发成本已被批次吸收，动测试基建收益存疑。
- 编号考古 grep 守卫——刚出清完且 CLAUDE.md 规则已有，误报风险大于收益。
- eval SOP skill——docs/testing.md §1.7 承载同等内容且随仓库走，不另建 skill。

## 五、正面事实（保持不动的东西）

- 真 revert = 0：分支 + --no-ff + 四门主干保护有效，勿加码。
- 「侦察反转」模式（R7-C stats 现有键零后端、R7-K ingest 前缀核实）已多次省钱——
  即 R1 规则的正向形态，继续保持。
- 双后端等价测试矩阵、契约无缺省实现、键集 parity 守卫等既有结构性防线运转良好。
