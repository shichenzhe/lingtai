# 曝光信号与反馈溯源键设计（信号采集与去偏 v1）

> 2026-12-08 批次 spec。来源：跨域借鉴待办第 3 项（docs/archive/specs/2026-12-07-cross-domain-borrowing-backlog.md §三；#1+#12 合并工作包的采集半边）。
> 裁决链与实现进度见 `.superpowers/sdd/2026-12-08-exposure-signals/`。

## 一、背景与目标

FSRS 双强度模型（backlog 池项）的去偏前提：**带 rank 的曝光分母**——现行
`last_accessed_at` touch 只有总量无位置，位置偏差（引用被排名位置污染）无法
校正。本批攒干净燃料：曝光分母（客观、求全）+ 显式分子（adopted/rejected，
已有面）的**溯源键**。零消费接线（§8.1 铁则：零存量接线无意义）。

## 二、事实基线（落笔前已核码）

| 断言 | 证据 |
|---|---|
| 用户面检索恰两入口：REST `/api/search`（api/search.rs:128）与 MCP `memory_search`（direct.rs search_as）；均过行级可见门后产 hits | api/search.rs / direct.rs |
| dream cross_check 用纯 knn 不走 hybrid（机器消费零污染） | cross_check.rs:10 注释（原 hybrid 路已废） |
| 配置注入 Lingtai 的 AtomicBool 先例（serve 启动 set，缺省 true） | facade.rs `invalidate_on_rewrite` + run.rs:406 |
| feedback 链：REST body {memory_id, signal, query?} → `Lingtai::feedback` → service 校验枚举 + `memory.feedback` 事件（query 键常驻 null 形态） | server feedback.rs / service.rs:337-368 |
| MCP `MemoryBackend::feedback/feedback_as` trait 零缺省实现（双形态编译期强制） | lib.rs trait 定义 |
| events 表 append-only 可回放；`memories.invalidated` 的 ids 截断 100 + overflow 先例 | events.rs INVALIDATE_EVENT_IDS_MAX |

## 三、设计

### 侦察反转（R-1，对已批设计的收缩）

呈批设计为「REST 曝光面 + hook 脚本 + CLI 子命令」；实现侦察发现**服务端
采集严格更优**：两用户面检索入口都是可见性过滤后的终点（所见即曝光），
rank 精确、全客户端自动覆盖（REST/MCP 直连/MCP 网关）、零客户端发版。
交付面收缩：无新路由、无 hook、无 CLI 子命令、settings 不动。两个已批
拍板点不变（曝光落 events ✓、自动面只到曝光为止 ✓）。

### 组件

1. **`memory.exposed` 事件**（新 kind，lingtai-memory events 常量单点）：
   `Lingtai::record_exposure(query, hit_ids, actor)`——每次用户面检索落
   **一条**，payload `{query, hits: [{memory_id, rank}…]（截 20 + overflow）}`；
   actor = 调用面身份。曝光 = 可见性过滤后的返回集（无 per-hit 权限复查
   ——过滤已由检索面完成）。
2. **两采集点**：REST search 响应组装处（guard.actor()）与 MCP direct
   search_as 尾部（owner 或 `"mcp"`）。rest 网关形态经 serve REST 自然覆盖。
3. **开关**：`[search] exposure_log`（缺省 **true**）→ `Lingtai` 持
   `exposure_log: AtomicBool`（沿 invalidate_on_rewrite 先例；record_exposure
   内自查，false = no-op）——events 增速的运维逃生舱。
4. **feedback 溯源键**（加性，缺省零漂移）：`rank: Option<u32>`（该 memory
   在本次检索结果的 1 起序位；≥1 校验）与 `source:
   "manual"|"agent"|"hook"`（枚举校验；缺省 manual）——REST body、
   `Lingtai::feedback` 签名、MCP `memory_feedback` 工具 schema（schemars
   单源，direct/rest 编译期随动）三面同扩；事件 payload 沿 query 键先例
   （键常驻、缺省 null）。

### 自动面边界（B 桶裁决执行）

hook/自动面**只到曝光为止**；采纳不自动猜（引用 ≠ 使用）——分子走
agent/人显式报（CLAUDE-memory.md 规范面引导），`source` 键为后续去偏
（manual/agent 分权）预留。

## 四、非目标（本批不做）

消费接线（feedback_net/FSRS——等存量读数）；曝光聚合/分析面（summary
不动）；per-user 曝光归因（v1 actor = 调用面身份，记档）；`memory.exposed`
进 webhook 白名单评估（kind 容忍未知，listen 面消费方自行裁决）。

## 五、测试与验收

memory：record_exposure 落事件/payload 形态/截 20+overflow/开关关 = no-op；
feedback rank/source 入 payload + 枚举校验。server：/api/feedback 加性键
解析与 400 面；/api/search → memory.exposed 落库（含 explain 分支）。
mcp：direct search_as 曝光落库；feedback 工具双形态加性键转发。门禁：
`cargo test -p lingtai-memory -p lingtai-server -p lingtai-mcp` + clippy +
fmt + test-all。

## 六、变更记档

- 2026-12-08：初版（呈批后用户「继续」＝按推荐裁决开工：曝光落 events、
  自动面只记曝光；R-1 侦察反转收缩交付面）。
- 2026-12-08：落地终态（裁决链 R-1..R-5 与门禁读数见
  `.superpowers/sdd/2026-12-08-exposure-signals/progress.md`；memory 143 +
  mcp 137 + server 569 全绿 + clippy/fmt 干净）。
