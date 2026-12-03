//! lingtai-dream：离线固化（dream）——编码 transcripts 为 episodic 记忆、
//! 对照底账纠错、把跨场景重复的 episodic 升格提议为 semantic、把语义
//! 等价的重复记忆对自动归并（M30：早入者归档、后入者保留），并对长期
//! 无人访问的记忆做衰减退场（人工裁决兜底）。
//!
//! 编码级（encode pass，M18 起逐 owner）由水位（`dream_state` 表
//! `enc:o:<owner>` 键，R-M18-4）驱动：owners 集 = transcripts DISTINCT
//! owner，逐 owner 扫描水位之后的 transcripts（全局扫描后按 owner 过滤，
//! R-M18-3），逐条交 LLM 提炼为 episodic 记忆（M30 起自动批准生效：
//! 直接 active + 逐条 `memories.approved` 事件审计，人工面收窄至
//! /review——spec §B1/B3），落捕获者本人的 `personal:<owner>` 库；幂等
//! 判重按 sources 中的内容寻址指针（裁定 R-M2-3）。M43（spec 薄弱点②）
//! 起 encode 每条新记忆入库后挂 on-write 横向对账钩子（cross_check 模块，
//! DreamCfg `audit_on_write` 缺省开）：同 scope 近邻检索 + 智能门 + LLM
//! 矛盾裁决——supersede 新代旧（旧条归档 + `memories.approved`
//! pipeline=audit_on_write 事件）/ new_suspect 新条 conflict 进 /review
//! （不拒新安全阀）；钩子失败计数跳过不阻断 encode 主路，false 时整体
//! 短路零漂移。
//! 纠错级（audit pass，M2-5）无水位、每轮独立随机抽查 active episodic 记忆，
//! 对照 sources 指针所指 transcript 原文交 LLM 三分支仲裁（M30 起政策
//! spec §B2，推翻 M2「contradictory → conflict 人工终审」）：
//! contradictory 有 correction → 新代旧（correction 落新条 active +
//! `memories.approved` 事件，旧条归档 `superseded by <新条id>`）/ 无
//! correction → 作废旧条（`no successor`）；coexist → 双 active 不动作；
//! unverifiable → conflict 兜底进 /review（conflict 状态保留给
//! unverifiable 与 decay 硬提议）；consistent 不动（版本链快照可回滚，
//! 人工翻案走 rollback）。升级级（upgrade pass，M5-T2）无水位、
//! 每轮取最近 active episodic 窗口聚类，跨 ≥2 session 的相似簇交 LLM 裁决，
//! M30 起自动批准生效（spec §B1，推翻 M5「升级永不自动生效」）：提议直接
//! active（confidence 0.6 遥测）+ 逐条 `memories.approved` 事件 + 同轮
//! 对账归档原件（`upgraded to <semantic_id>`，裁定 R-M5-1；存量 pending
//! 提议人工批准后仍由轮首对账延迟归档；非 episodic 指针目标 warn
//! 跳过不归档，M6-A4）。LLM 判 false 的簇记忆化（dream_state `ug:` 键）
//! ——成员集不变则 10 轮内不重送（M6-A3）。归并级（merge pass，M5-T3）
//! 无水位、每轮取最近 active 记忆窗口按 (type, scope) 分组找 knn(3) 近邻
//! 对（无向量退化 BM25 交叉近似），M30 起（spec §B1，推翻 R-M5-2 的
//! conflict 人工终审政策——归档原件属软删：archived + 版本链可回滚，归
//! 自动执行）等价对自动归并：早入者归档（reason
//! `merge: superseded by <晚者id>`，落款即翻案防重判的判重锚；晚入者链
//! 存量 `merge candidate: ~` 落款兼容剔除），后入者保持 active；近邻但
//! 不等价只计数并在 `dream.merge` 事件记对（M6-A1 起记忆化：dream_state
//! `nm:`/`mj:` 键，成员被编辑才重判，稳态零重送零事件；被翻案对解锁
//! 语义见 merge 模块文档，M6-A2）。衰减级（decay pass，M7）**纯规则无
//! LLM**、按 dream_state
//! `decay_cursor` 水位游标分批（每轮钳 500，批满推进/扫尽回卷，M8-T3
//! R-M8-4）：窗口扫描三衰减型（user/feedback 永不衰减铁则）的 active
//! 记忆，软级
//! confidence ×0.9（地板 0.1，直写不进版本链，裁定 R-M7-1），硬级
//! confidence <0.2 且超硬窗口 → conflict 提议（`decay candidate:` 前缀
//! 判重幂等，R-M7-2；**硬提议永不自动归档**）。链接级（link pass，
//! M21 第七位，spec §12.17）：水位（`lk:o:<owner>` 逐 owner）驱动的新
//! 记忆 memory↔memory 无向边生产——两阶段（候选纯规则 knn + LLM 确认
//! 降级链：chat 缺席降规则边 weight 0.5，无 embedder 整体 skip），边经
//! canonical 归一 + `replace_edges` 触达端全换落库（见 link 模块文档）。
//! 晋升级（promote pass，M44 第八位，spec Part C）：无水位、每轮取最近
//! active 记忆窗口（modified_at DESC，`scan` 条）里的三段
//! `personal:<owner>:<project>` semantic/procedural 候选，经 ACL 资格门
//! （`(project:<project>, owner)` 行角色 writer|admin——reader/无行不晋，
//! 超管旁路不获资格，R-M44-2）+ 防重三路（已晋升指针 `lt:promote:<id>` /
//! 否决 memo `pv:<id>:<hash16>` 内容寻址 / 目标库 knn 前置查重，R-M44-7）
//! 后交 LLM 单条判定，值得且高置信 → `project:<project>` 双活晋升（原件
//! 不动，confidence 0.5 + `memories.approved` pipeline=promote 事件 +
//! M43 on-write 对账钩子）；低置信 → pending 提议；不值得 → 否决 memo
//! （编辑后 hash 失配可重判）。L2 泛化相（project→team，R-M44-4/6）
//! 同轮紧随：两段 `project:<slug>` 候选经 project_team 归属映射（无映射
//! 跳过）+ 同形防重三路后，携等价簇信号（其它项目近余弦记忆，仅判定
//! 输入零写入）交泛化判定器，org_level 且高置信 → `team:<name>` 双活
//! 泛化（sources = 候选 + 簇成员各一条 `lt:generalize:` 指针）；低置信
//! → pending；不泛化 → `gv:` memo。实体级（entity pass，M46，spec
//! 2026-11-24 实体图谱，dream 序列 link 之后同轮）：水位（`ent:o:<owner>`
//! 逐 owner）驱动的新 **active** 记忆三元组抽取——LLM 逐条抽 `实体-谓词-实体`（prompt
//! 约束：实体名规范化小写、短谓词、空数组正常、每记忆 8 实体上限；
//! M17 清洗纪律：坏 JSON 计数跳过、超长截断、悬空/自环剔除），经
//! `upsert_entity`（(scope, 归一名) 幂等合并）+ `insert_relation`（四元
//! 主键幂等 + 溯源记忆）落实体-关系图（Mem0 方式，lingtai 加溯源与
//! scope 纪律；`enabled=false` 缺省整体 skip——逐记忆 LLM 成本闸门，
//! 见 entity 模块文档）。
//! 调度（周期触发）在 lingtai-serve 的 dream_sched。

pub mod audit_pass;
pub mod common;
pub mod cross_check;
pub mod decay;
pub mod encode;
pub mod entity;
pub mod feedback;
pub mod link;
pub mod merge;
pub mod profile;
pub mod promote;
pub mod upgrade;

pub use audit_pass::{AUDIT_SYSTEM_PROMPT, AuditReport, audit_pass};
pub use cross_check::{CROSS_CHECK_SYSTEM_PROMPT, Outcome, Verdict, cross_check};
pub use decay::{DECAY_CURSOR_KEY, DecayReport, decay_pass};
pub use encode::{ENCODE_PROSPECTIVE_ADDENDUM, ENCODE_SYSTEM_PROMPT, EncodeReport, encode_pass};
pub use entity::{ENTITY_SYSTEM_PROMPT, EntityReport, entity_pass};
pub use link::{LINK_SYSTEM_PROMPT, LinkReport, link_pass};
pub use merge::{MERGE_SYSTEM_PROMPT, MergeReport, merge_pass};
pub use profile::{PROFILE_SYSTEM_PROMPT, ProfileReport, profile_pass};
pub use promote::{
    GENERALIZE_SYSTEM_PROMPT, L1Rep, L2Rep, PROMOTE_SYSTEM_PROMPT, PromoteReport, promote_pass,
};
pub use upgrade::{UPGRADE_SYSTEM_PROMPT, UpgradeReport, upgrade_pass};
