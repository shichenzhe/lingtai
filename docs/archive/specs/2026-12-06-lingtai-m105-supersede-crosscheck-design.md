# M105 设计 spec：同槽取代判定面强化（round6 R6-A 落产——on-write cross_check 第六裁决补时间与槽位约束）

**日期**：2026-12-06　**分支**：m105-supersede-crosscheck　**裁定链**：R6-A-1（backlog §一）→ 本 spec

## 1. 背景与事实源

- StaleBench supersession 臂（testing.md §2.1，B1 wave 2）：无约束的同槽判定 live ~10% false-positive（同实体不同槽位行在候选里被误取代）；**更早年份过滤**（时间约束）把 FP 类主导形态拦掉后 precision 1.0 / recall 0.30。这两条教训当时只在 eval driver 侧生效，判定语义未进产品。
- 产品侧 on-write cross_check（lingtai-dream，`audit_on_write` 缺省开）已有 `supersede` 裁决（归档旧条 + `memories.approved` 事件 + 来源不对称门 + `on_write_superseded` 计数），但判定面是泛化「过时或有误」，且 neighbor payload 只有 `created_at`（**行写入时间**，非事实时间）——时间约束与槽位教义双缺。

## 2. 差距（一句话）

cross_check 的 supersede 判定没有「同主体**同槽位**」教义与「旧事实**早于**新事实」约束——StaleBench 实证的两条保守判据未落地。

## 3. 形态

### T1 事件时间入 payload（cross_check.rs）

- 新增私有 `event_date_of(lt, m) -> Option<String>`：sources 首个 `lt:t:` 指针经 `lingtai_types::pointer`（`owner_of_scope` / `resolve_pointer`〔lingtai-store::tpointer_store〕 / `rfc3339_date_face`）回溯 transcript 行 `at` 的日期面——与 search engine `event_date_of` 同款语义（search 侧是私有方法，types 三件套 pub，dream 直用**零新依赖**）。
- 降级口径沿 rerank 日期源：无指针 / team scope 反解不出 owner / Missing（含残形指针）/ 回溯失败 → `None` **不回落行时间**（语义诚实；回溯失败 warn 留 grep，不阻断）。
- payload：`new_memory.event_date` + `neighbors[].event_date`（缺省 null）。

### T2a prompt v2——同槽教义（判定面收紧，零增量成本）

`CROSS_CHECK_SYSTEM_PROMPT` 的 supersede 段重写为**同槽取代**教义：仅当（a）同一主体**同一槽位**（同一实体的同一属性）且旧条陈述被新值替换的旧值；（b）时间先后成立（`event_date` 面上旧早于新；任一侧缺失时不得以时间断定取代）。同主体**不同槽位** → coexist（视角差异，不是取代）。JSON 输出契约逐字节不动（verdict/reason/old）。

### T2b 硬时间守卫（代码级 belt-and-suspenders）

`parse_verdict` 产出 `SupersedeOld` 后、动作前：`old_date > new_date`（双在场，YYYY-MM-DD 字典序即时间序）→ **降级 NewSuspect**（沿不对称门降级同款：act_new_suspect + evidence 带降级理由），旧条不动。单方向硬拦（只有可证明倒挂才拦）——precision 上抬不付 recall 断崖（双缺失/旧早/同时 = 放行，沿既有判定）。

### T3 测试

- 纯函数 `supersede_time_blocked(old, new) -> bool` 单测三分支（倒挂拦 / 早于放 / 缺失放）。
- 集成（tests/cross_check.rs，wiremock 夹具）：①时间倒挂 → 降级面（旧条仍 Active + 新条 Conflict + conflicts 行 evidence 带降级标注）；②时间正序 → supersede 照旧归档；③双缺失 → 照旧（存量行为零漂移锚）；④payload 断言 user JSON 带 `event_date`。
- **存量用例零漂移**论证：现有夹具记忆均无 `lt:t:` 指针 → event_date 恒 None → 守卫恒放行、prompt 教义只影响 LLM 判定面（mock 断言的 user JSON 加字段属 additive，逐字断言用例同步补字段）。

### T4 docs 滚动

architecture.md 对账段（cross_check 判定面补两句）+ testing.md R6-A 落产记档 + 双语镜像；configuration.md 无新键（判定面强化骑 `audit_on_write` 既有调用，LLM 调用次数不变）。

## 4. 非目标

- ingest 时 supersession 触发器（eval driver 那套流内判定）不进仓库——cross_check 写入时面已覆盖同语义。
- recall 提升面（两阶段主体抽取 / 更强 judge）——testing.md 已记「pure follow-up headroom」，不属本批。

## 5. 风险与回滚

- 行为面**单调收紧**：只会减少 supersede 归档动作（FP 降），不新增动作类别；版本链可回滚 + events 审计兜底不变。
- prompt 是判定本体——LLM 侧行为变化由 T3 行为测试与上游真实语料回归（后续可选 LME/LoCoMo 臂）双保险。

## 6. 验收

test-all rc=0（PG 三库矩阵真跑）+ clippy -D warnings + fmt 零 diff + accept-m3 全臂绿；docs 双语滚动 + round6 backlog R6-A 回标 ✅。
