# Spec：记忆四层对齐（L0-L3 业界语义）+ 梦稿自动审政策

> **状态：已批准实施**（用户 2026-11-21 批准）。**与主 spec（2026-11-15-agent-memory-hub-design.md）冲突时，以本 spec 为准**——§B5 清单所列既有裁定按本 spec 推翻，实施时在主线台账逐条补立新裁定记录（纪律性留痕，非阻塞）。
>
> **执行原则**（用户 2026-11-21 授权）：实施过程中**不再向用户逐项请示**——有疑问时参照业界成熟方案（mem0 提取即生效 + LLM 决策器自动执行、Zep/Graphiti 时序自动失效、Letta 自编辑 memory 的已验证形态）裁定，**先确认无坑再动**（新行为需测试锁定 + 版本链回滚路径验证）；拿不准的实现选择取业界已验证形态而非自创。
>
> 来源：2026-11-21 图谱化能力检查会话的对照分析（业界四层记忆框架 vs lingtai 现状）与审核负担优化讨论；数据佐证：M21-M27 各里程碑 README/design 记载、/tmp A 组矩阵留档复核。

## 0. 背景与术语消歧

**术语冲突先行声明**：lingtai 文档既有 L0-L4 是**系统架构分层**（L0 存储底账 / L1 服务层 / L2 dream 提炼层 / L3 客户端适配层 / L4 治理层）。本 spec 的 L0-L3 采用**业界记忆内容分级**语义（L0 完整对话 / L1 事实与偏好提取 / L2 按项目组织的知识块 / L3 长期用户与团队画像），两套编号重名不同义。为避免混淆，本 spec 内业阶层一律写作 **T0-T3**（Tier）。

**业界参照系**：mem0（提取即生效 + LLM 决策器 ADD/UPDATE/DELETE/NOOP 自动执行）、Zep/Graphiti（时序知识图谱自动失效旧事实）、Letta/MemGPT（agent 自编辑 core memory）、ChatGPT memory（全自动 + 事后管理面）。共同形态：**人工介入只留破坏性操作（DELETE 类）与合规敏感面，冲突由 LLM/时间线自动仲裁，安全网靠"版本可回滚 + 事件可观测"而非事前人审**。

**现状诊断**（两层）：

1. **分层沉淀强、分层消费弱**：T0/T1/T3(用户侧) 已实现且工程质量高（三态重捕获、矛盾审计、版本链、多租户），但组织维度缺项目层（T2 半覆盖）、缺团队画像（T3 半覆盖）、检索无层优先级路由、Agent 面无法回溯 T0 原文。
2. **审核负担**：四条 LLM 提炼管道（encode/merge/upgrade/profile）产出全部待人工（pending / candidate / 恒 pending），仅 decay 软降、link 边、Rewrite 联动为自动。`/review` 队列随使用线性堆积，人工是全管道默认路径而非例外分支。

---

## Part A：四层记忆（T0-T3）补全

### A1. T2 项目维度组织（upgrade 产侧打标，零新机制起步）

**问题**：upgrade 升格管道产出 semantic 知识块，但组织维度只有 scope 归属域（`personal:<owner>` / `team:<x>`），无项目/topic 维度；"按项目整理的知识块"无从谈起。

**提议**：
- **A1-1（约定先行，零机制改动）**：项目子 scope 约定 `team:<组>:<项目>` / `personal:<owner>:<项目>`——scope 前缀递归检索（M11 尾星语法）已支持按段过滤子树，机制面零改动即可用。
- **A1-2（产侧打标）**：encode/upgrade 的 LLM 提取 prompt 增加可选 `project` 字段产出（从 transcript 上下文判断当前项目）；有值时落子 scope（或 tags），无值/低置信不落（不虚构项目标签）。判重沿内容寻址既有口径。
- **A1-3（消费侧）**：gen agents-md 的 semantic 清单按 project 分组展示（纯展示层，`/api/memories` 已有 scope 前缀过滤）。

**边界**：项目名规范化（别名/更名）不在本提议范围（递延）；跨项目知识块归属单选。

### A2. T3 团队画像（profile_pass 扩 team owner）

**问题**：profile_pass 逐 owner 只聚 personal 库，无 team 级画像。

**提议**：
- owners 集扩展：`transcripts DISTINCT owner` ∪ personal 持有者（现状）**∪ team scope 持有者**（`team:` 前缀库的聚合 owner，形如 `team:eng`）。
- team owner 聚合该 team scope 库的 user/feedback 型 active 记忆（排除 `lt:profile:` 派生物，同现状口径）→ LLM 归纳 → `lt:profile:team:<name>` 单键 upsert 落**该 team scope 库**（pending→自动批准沿 Part B 政策）。
- 事件 `dream.profile` payload 的 `owner` 键对 team owner 记 `team:<name>`（additive）。

**边界**：team 画像的输入不含成员 personal 库（个人偏好不进团队画像——隐私边界，跨库聚合递延）；个人对团队的 feedback 记忆（写在 team scope 的）自然进入。

### A3. 分层检索路由（需实验证据，不先行动）——**M36 已兑现证据闭环（2026-11-23，见下）**

**问题**：`mem_search` 跨 type 统一混合排序，无"先 T3 画像/T2 知识块、后 T1 情景"的层优先级；业界"Agent 优先读高层快速进入状态"在检索面无对应物。

**提议**：**降级为实验项**——type 加权/分层路由是真实检索行为变化，按 M12 教训（无 eval 证据不调参）不直接实施。先行动作仅两个零风险面：
- **A3-1**：Agent 提示层约定（接入物/CLAUDE.md 模板）：会话启动先 `mem_search type=user`（画像）+ `type=semantic`（知识块），需要过程细节再全类型检索——纯消费方约定，不改服务端。
- **A3-2**：将"type 路由 A/B"加入 eval 扫参待办（复用 LOCOMO 通道与 Part C 预热库基建）。

**M36 终局裁定（2026-11-23 实跑，四臂 dev 库矩阵——细读数主 spec §12.32 / README）**：
- **A3-2 销账**：服务端 `[search.type_weights]`（缺省 identity 零漂移）已落地为可选配置；温和档 ×1.5 是唯一净收益形态（画像面 +20 点 / 事实面稳 / cross -7.5 小样本代价）——不进生产缺省，画像密集负载可开；强档 ×3.0 无边际收益判负。
- **A3-1 判负**：消费层两步分层调用（先查画像/知识块再全类型）QA 总分 -9.8 点（事实面大伤远超高层面收益）——提示层建议不落地（未落地过，维持不推荐）；冷启动「进入状态」场景价值未被本评测覆盖（任务面差异脚注）。

### A4. T0 回溯工具（mem_source / transcript 读端点）

**问题**：episodic 记忆 sources 的 `lt:t:` transcript 指针对 Agent 不透明——MCP 四件套无回溯工具，"需要细节时回溯 T0"只在服务端内部链路（audit 级）存在。

**提议**：
- **A4-1 REST**：`GET /api/transcripts/:id`（owner 门 + 行级租户隔离，M18 口径；返回 content + 元信息，content 截断策略沿 encode 的 24k 上限或参数化）。
- **A4-2 MCP**：`mem_source(id)`——取记忆行，解析 sources 中 `lt:t:` 指针，回表取 transcript 原文（两代指针分径沿 audit 级既有实现：旧格式按行 id、新格式按 `(owner, session)` 取最新行 + 哈希门控——**哈希不等时如实返回当前内容并标注"已非编码时原文"**，不静默对照）。
- **A4-3 消费提示**：mem_get 返回体附 `sources_readable: true/false`（Agent 可感知可回溯性）。

**边界**：transcript 原文含未脱敏内容（dream 输入侧才脱敏）——读端点对普通用户限**本人租户**（M18 行级谓词同款）；跨租户读沿显式 ACL 递延。

---

## Part B：梦稿自动审政策（人工介入收窄至 DELETE 类）

### B1. 自动批准（四管道默认生效）

| 管道 | 现状 | 政策后 |
|---|---|---|
| encode | pending 人审 | **自动批准生效**（confidence 沿 LLM 产出，不做门） |
| merge | candidate 进 `/review` | **LLM 判可并即执行**：旧条版本链快照 → archived（reason `merge: superseded by <id>`），新条 active |
| upgrade | "升级永不自动生效" | **自动批准 + 同轮对账归档原件** |
| profile | 恒 pending（R-M12-3） | **自动批准**（本就单键 upsert + 版本链） |

- confidence 保留为**遥测字段**（事件 payload / stats 观测面），不再做批准门。
- 自动批准动作统一 actor=`dream`、reason 带 `auto:` 前缀，`memories.approved` 审计事件照落（additive 区分人工/自动批准）。

### B2. 冲突 LLM 仲裁（audit 级从标记改为执行）

audit_pass 裁决三分支（替换现状"contradictory → conflict 进队列"）：

1. **新代旧**（UPDATE 语义，mem0 形态）：旧条 `memory_versions` 快照 → archived（reason `audit: superseded by <new_id>`），新事实条目 active。新事实条目来源：编码管道自然产出；audit 级自身无新内容时不产新条、只作废旧条（reason `audit: contradicted, no successor`）。
2. **并存不裁**：LLM 判两者皆真（视角/时间尺度不同）→ 双 active 不动作，事件记 `coexist` 计数。
3. **unverifiable → 兜底进 `/review`**：证据链断裂不硬裁——安全阀分支，保持人工可见。

Rewrite 软失效联动、decay 软降维持现状（本已自动）。

### B3. 人审面收窄（`/review` 队列新语义）

人工介入仅剩两处，均为 DELETE 类或兜底：

1. **decay 硬提议终审**（现状铁则"永不自动归档"**保持不变**——全系统唯一删除终审口，天然满足"DELETE 类才人审"）。
2. **unverifiable 兜底**（B2-3）。

**语义决定**：merge/upgrade 的"归档原件"视为**软删**（archived + 版本链可回滚、不物理丢数据），归自动执行，不算 DELETE 类——否则 upgrade 自动化被"批准-归档绑定"铁则架空。物理删除路径（当前生产不存在；边级联删挂点除外）未来若引入，一律进人审。

### B4. 安全网换位

事前人审 → **事后可回滚 + 全程可观测**：

- 版本链全量快照（一切自动动作可回滚，现状机制）；
- `dream.*` 事件审计（现状机制）；
- **audit_sample 重估**：现为阻塞门设计的 20/轮，政策后成为唯一主动质控面——密度/抽样策略需重估（提高抽样或改全量扫新激活条目，成本模型随 LLM 端点吞吐定）；
- gen/UI 侧新增"自动批准最近 N 条"观测面（`/review` 页改造，非新端点优先）。

### B5. 被推翻的既有裁定清单（须逐条立新裁定）

| 既有条款 | 出处 | 处置 |
|---|---|---|
| 梦稿不轻信（人工是质量守门人） | M1 设计立场 | 推翻，立场改为"版本链兜底 + 事后回滚" |
| 升级永不自动生效 | M5 升格级 | 推翻（B1） |
| 画像提议恒 pending | R-M12-3 | 推翻（B1） |
| contradictory → conflict 人工终审 | M2 audit 级 | 收窄为三分支仲裁（B2），conflict 状态保留给 unverifiable 兜底与 decay 硬提议 |
| `/review` 队列语义 | M1-M7 多处 | 收窄（B3） |

---

## Part C：实施切分建议（供主线排期参考）

- **C1（政策批，纯 Part B）**：最小争议面先行——B1+B2+B3+B4；工程量为政策分派 + audit 仲裁分支 + 事件 additive，无 schema 变更（版本链/事件机制全复用）。
- **C2（工具批，A4）**：transcript 读端点 + mem_source——独立可交付，与 Part B 无耦合。
- **C3（组织批，A1+A2）**：项目打标 + 团队画像——A1-1 纯约定可即行，A1-2/A2 涉 prompt 与 owners 集扩展。
- **C4（实验批，A3）**：type 路由 A/B 挂 eval 扫参待办（复用主线会话规划中的"预热库"基建与 LOCOMO 通道），有证据再议实施。——**已销账（2026-11-23，M36 四臂矩阵终局裁定：×1.5 温和加权唯一净收益落为可选配置〔不进生产缺省〕/ ×3.0 与消费分层判负，见 §A3 终局注与主 spec §12.32）**。

## 开放问题（需主线裁定）

1. B1 自动批准是否保留"低置信例外路由"（如 confidence < 0.3 仍进队列）——本稿取"不做门"（对齐 mem0），可辩。
2. A2 团队画像的 LLM 输入是否包含成员在 team scope 写的 feedback 之外的隐性行为信号（递延保守：不包含）。
3. B4 audit 质控面重估的具体密度（需按 omlx 端点吞吐实测定）。
4. A4 transcript 读端点与既有 `/api/l0` 的关系（摘要层 vs 原文层是否统一端点族）。

## 验收面（生效后）

- 缺省配置下，四管道产出零人工介入即达 active（事件审计可回放每条自动动作与回滚路径）。
- `/review` 队列仅出现 decay 硬提议与 unverifiable 条目（accept 脚本断言队列构成）。
- mem_source 对新旧两代 `lt:t:` 指针均能回溯，哈希不等时如实标注（测试锁定）。
- 团队画像逐 team scope 单键 upsert，事件 owner 键区分个人/团队（测试锁定）。
- 既有全量测试 + accept m1..m9 的零漂移面：受影响断言随裁定逐条更新（不静默改）。
