# M46：跨用户会话交接通道（handoff）设计

**状态**：已落地（2026-11-25 合并 main 0283fc7；实施期修正：迁移号 v12→v13）
**日期**：2026-11-24
**适用范围**：lingtai（跨 crate：core/serve/cli）
**前置阅读**：../architecture.md §3（数据模型）、§4（scope/ACL）、../api.md（服务接口）、../frozen-contracts.md（冻结契约）——design.md 已于 2026-11-25 拆分为 docs/ 板块

---

## 0. 定位与场景

**要解决的问题**：已认证用户 alice 的会话/工作做到一半，交接给另一已认证用户 bob 接力继续。交接物 = 结构化交接说明 + spec/plan 产出文档 + 选定记忆快照 + 可下钻的会话原文。

**适用场景（三类，同一机制统一覆盖）**：
1. **跨用户**（不同 username）：alice → bob 团队接力——单播授权 + 收权语义完整。
2. **同人跨机器**（同账号同库、machine 不同）：A 机器 → B 机器接续任务——L0 滚动摘要 ≠ 任务起点快照；交接单提供显式 bundle + **定向注入**（to_machine 路由）。
3. **同人同机器不同 agent**（machine 同、agent 不同）：claude-code → codex 交接——同款定向注入（to_agent 路由）。

场景 2/3 无跨人授权，放行与权限矩阵零增量（owner==me 恒放行）；功能收敛为**起点快照 + 定向注入**两点。machine/agent 标识与 transcripts 表同源（既有列），非新概念。

**不适用场景（裁定，防误用）**：
- **跨库/跨服务器孤岛**——handoff 是库内实体，跨不了库；属 export 逃生舱/库间同步的独立命题，本 spec 不涉。

## 1. 核心裁定（五条，结构级）

| # | 裁定 | 理由 |
|---|---|---|
| C1 | **独立交接通道**：新表 + 新端点 + 单播语义，与记忆体系（promote/审核/检索/ACL）**完全解耦**，唯一交点是建单时读 from 的记忆/会话 | 交接是一次性上下文转移，不是持续授权（ACL）也不是知识治理（promote）。三个正交关注点解耦 |
| C1a | **交接端点是复合工作位**：`user × machine × agent`（machine/agent 可空 = 不限定）；to 侧 machine/agent 是**注入路由键** | 场景 2/3（同人跨机/跨 agent）与场景 1 统一同表同端点；标识与 transcripts 既有列同源，零新概念 |
| C2 | **自包含 bundle**：docs 与 memory_snapshots 均为**定稿快照**，不存引用 | 交接锚定交接时刻是正确语义（业界 handoff bundle 共识）；spec/plan 不依赖 git 在库内也可交接 |
| C3 | **放行不变式 `owner == from_user`**：交接通道只能搬运 from 自己的 transcripts | 无此不变式则交接单是越权泄露管道（alice 引 carol 的行泄给 bob） |
| C4 | **快照内联提交、服务端禁代取**：`POST` 收内容本体，不提供"塞 memory_ids 服务端代取 body"的便捷径 | 代取是超管视角，绕过 from 的行级可见性 |
| C5 | **链式指针衰减**：二次交接（forward）靠快照复制传递，原文指针不随链传递 | 保持放行不变式单条简单；指针下钻是增强不是依赖（业界共识） |

**与业界对照**（决策依据记录）：对齐 handoff prompt 自包含共识与工单式状态机；超出业界的部分 = tpointer 原文下钻 + 权限模型 + 审计链；有意差异 = 不可变定稿（vs spec-kit 可勾选 tasks——进度载体是接手方自己的会话/记忆，交接单只做起点快照）。

## 2. 数据模型（迁移账 v13）

*M46 实施期修正：迁移账 v12 号位已被 M44 project_team 占用，handoffs 落 v13（2026-11-24）。*

```sql
handoffs (
  id TEXT PRIMARY KEY,                 -- ULID
  from_user TEXT NOT NULL,             -- users 白名单形态
  from_machine TEXT,                   -- 发出工作位标注（可空；建单缺省自填当前 machine，可显式覆盖）
  from_agent TEXT,                     -- 同上（"claude-code" 等）
  to_user TEXT NOT NULL,
  to_machine TEXT,                     -- 注入路由键（NULL = 该用户全部机器）
  to_agent TEXT,                       -- 注入路由键（NULL = 不限定 agent）
  note TEXT NOT NULL,                  -- JSON {state, decisions, next_steps, pitfalls}（建单校验四键，值可空串）
  docs TEXT NOT NULL DEFAULT '[]',     -- JSON [{name, path?, content}]（name 防空；path 可选标注来源；content 本体）
  memory_snapshots TEXT NOT NULL DEFAULT '[]',  -- JSON [{id, type, title, body, src_scope}]（内联内容；id/src_scope 仅溯源标注）
  session_refs TEXT NOT NULL DEFAULT '[]',      -- JSON [{machine, session_id}]（owner 恒=from_user 不存——C3 使其冗余）
  parent_handoff_id TEXT REFERENCES handoffs(id),  -- forward 链（可空）
  status TEXT NOT NULL,                -- pending | accepted | done | cancelled
  created_at TEXT NOT NULL,            -- RFC3339 纳秒定宽 Z
  accepted_at TEXT, closed_at TEXT
);
CREATE INDEX idx_handoffs_inbox  ON handoffs(to_user, status);
CREATE INDEX idx_handoffs_outbox ON handoffs(from_user, status);
```

- **自愈教义沿先例**（v6/v7/v8/v11）：connect/open 时表探针，`handoffs` 缺失即单事务补建空表（建表+两索引同事务）；数据不恢复。
- `note` 四字段为业界 handoff 模板对齐字段；建单方可为空但键必须齐（模板即校验）。
- **建单唯一性校验**：`from_user == to_user` 且 `from_machine == to_machine`（或其一为空）且 `from_agent == to_agent`（或其一为空）——即完全相同工作位交给自己——400；同人单要求 machine/agent **至少一项不同**，否则退化单不可建（无鉴权模式身份恒 default 且 machine/agent 缺省 → 建单恒 400，天然满足零漂移）。

## 3. REST API 与权限矩阵（新增 2 个路径族 8 个方法组合，全 additive；design.md §11.1 "23 路由"计数口径不变动）

| 路由 | 方法 | 权限 | 语义要点 |
|---|---|---|---|
| `/api/handoffs` | POST | 已认证（from=请求者） | 快照内联提交（C4）；工作位校验（同人须 machine/agent 至少一项差异，否则 400）；session_refs 防空校验 machine/session_id 形态；审计 `handoff.created` |
| `/api/handoffs` | GET | 已认证 | `?direction=in\|out\|all`（缺省 all=己方双向）+ `?status=`（缺省仅 `pending,accepted` 活跃单；显式传参可查历史 done/cancelled）；超管全量；响应不回 `memory_snapshots.body/docs.content` 全文（列表瘦身，详情读） |
| `/api/handoffs/{id}` | GET | from / to / 超管 | 全量 bundle；越权 404（存在性不泄露）；附 additive 键 `declined: {reason, at} \| null`（自 events 回查最近一次 `handoff.declined`，无则键值 null——decline 可见性归 from 处置的配套） |
| `/api/handoffs/{id}/accept` | POST | 仅 to | 非 pending 409；审计 `handoff.accepted` |
| `/api/handoffs/{id}/done` | POST | to + from + 超管 | 非 accepted 409；from 关单=收回读权的正当场景；审计 `handoff.done`（记 actor） |
| `/api/handoffs/{id}/cancel` | POST | from + 超管 | 任意态；幂等语义：cancelled 再 cancel 204；审计 `handoff.cancelled` |
| `/api/handoffs/{id}/redirect` | POST | pending 态：from+超管；accepted 态：**仅超管** | body `{to_user}`；改 `to_user` 单据不换 id；to 方不可原地改道（想脱手走 decline/forward）；审计 `handoff.redirected`（old_to/new_to） |
| `/api/handoffs/{id}/decline` | POST | 仅 to | 仅 pending 态；body 附 `{reason}`；单保持 pending 归 from 处置（不自动 cancel）；审计 `handoff.declined` |

**响应错误语义**：401 未认证 / 403 已认证无权 / 404 不存在或越权不可见 / 409 状态机非法转移 / 400 参数非法——沿 §5 严格区分。

## 4. transcripts 窄放行（唯一既有安全面开孔）

`GET /api/transcripts/{id}` 行级守卫扩展（两径同款：行 id 直读 + `lt:t:` 指针）：

```sql
-- 既有：row.owner = :me
-- 新增放行（OR 叠加）：
EXISTS (SELECT 1 FROM handoffs h
        WHERE h.status IN ('pending','accepted')
          AND h.to_user = :me
          AND h.from_user = :row_owner            -- C3 不变式
          AND json_contains(h.session_refs, :machine, :session_id))
```

- **`lt:t:` 指针 wire 扩展（M31 语义 additive 例外）**：`?owner=` 参数放宽为 `owner != 请求者` 当且仅当上述放行成立；放行不成立的既有语义（缺/空 400、!= 请求者拒）逐字节不变。
- **同人单零增量注记**：场景 2/3 的单 `from_user == to_user == :me`，行级守卫 `owner = :me` 分支恒放行——EXISTS 分支对该单天然冗余无害；同人读自己的原文本就通达，无需任何放行扩展。
- 行 id 直读径同款叠加；行 owner 门原语义不变。
- 多张活跃单引用同会话：EXISTS 天然 OR，done/cancel 单据即刻收权。
- **会话键免疫 M14 Rewrite**：session_refs 存 `(machine, session_id)` 键而非行 id——同 owner 同会话重捕获 DELETE+INSERT 换行 id 后按键回查仍命中，无悬空。
- **原文未脱敏责任边界**：窄放行传递的仍是未脱敏原文，安全边界 = 交接双方信任 + 单据驱动精确引用；from 对所交接内容负全责（spec 明示）。

## 5. agents-md 注入（消费体验）

- gen agents-md 追加小节「发给我的活跃交接单」：命中条件 = `to_user=我 且 status IN (pending,accepted) 且 (to_machine IS NULL OR to_machine=:my_machine) 且 (to_agent IS NULL OR to_agent=:my_agent)`——**machine/agent 是注入路由键**（场景 2/3 的定向注入；NULL = 不限定，跨用户单恒匹配）。每单列 from（工作位标注）/note 四字段摘要/docs 名单/可下钻会话数/单据 id。
- **gen 请求携带标识**：REST/CLI gen 增加 additive `machine`/`agent` 参数（session-start.sh 会话起点同源上报——与 capture 的 machine/agent 列同值域）；缺省空 = 不限定路由（恒匹配全部）。
- **零漂移硬断言**：无活跃单时 agents-md 输出**逐字节不变**（M30 观测段同款测试法；冻结契约 #5 门槛）——gen 参数缺省空时既有行为亦逐字节不变。
- 无缓存失效问题：agents-md 实时生成，gen_cache 仅 L0（既有事实，非本批改动）。
- **已知边界（认账不修）**：通知被动性——接收方不开会话不知有单；主动推送（邮件/IM/webhook）是独立子系统，不属交接通道职责。团队接力场景（次日开工开会话）可接受。

## 6. 状态机与动作语义

```
pending ──accept(to)──> accepted ──done(to|from|超管)──> done
   │  │                     │
   │  └──decline(to)：保持 pending（reason 记审计，归 from 处置）
   ├──redirect(from/超管)：pending 态原地改 to_user，bundle 不动
   │       accepted 态 redirect 仅超管
   └──cancel(from/超管)：任意态 ──> cancelled
forward = 二次交接：任何已认证用户建新单，parent_handoff_id 指回原单；
          bundle 由新 from 重新生成（可复制原单内容）；原文指针不继承（C5）——
          新单 session_refs 只能引用新 from 自己的会话，原 from 的关键内容靠快照复制进新 bundle
```

- **不可变定稿**：建单后 note/docs/memory_snapshots/session_refs 均不可编辑（无 PATCH 端点）；改内容 = cancel 重开。
- **影子库防线**：handoffs 无版本链、无检索面、不进 dream 管道、不进 hybrid 检索、不进 export——防演化成第二记忆库。

## 7. 边界裁定汇总

| 裁定 | 内容 |
|---|---|
| from==to 同工作位 | 建单 400（同人同机同 agent 无接续语义）；同人单（machine/agent 有差异）合法——场景 2/3 |
| 同人单动作语义 | from==to 时动作权限自然合并为同一人；redirect/decline 机制无害保留；收权语义退化（owner==me 恒可读），单据价值收敛为起点快照 + 定向注入 |
| 无鉴权/单 token 模式 | 端点照常工作（身份恒 default）；缺省参数（无 machine/agent 差异）建单恒 400；**显式传 machine/agent 差异的同人单合法**——单人自用跨机交接正是场景 2；既有测试零漂移 |
| 越权不可见 | 详情/列表对非 from/to/超管 404（存在性不泄露） |
| co-from / 多接收人 | v1 不做（carol 内容进交接的正道 = carol 自建单；一对多 = 多张单） |
| MCP / UI | v1 REST-only；`mem_handoff_list`（additive 工具，spec §A4-3 同授权面）与 `/handoffs` 零 JS 页（沿 `/review` 风格）留后手 |
| 记忆体系零触碰 | 不 promote、不开 scope_acl、不动 §4.2 谓词、不动 /review；建单是唯一交点且是读 |

## 8. 测试与验收

- **单测矩阵**：状态机全合法/非法转移（409 面）；权限面（403/404 正反对照）；放行不变式正反对照（owner==from 命中放行 / alice 引 carol 行拒）；工作位校验（同工作位 400 / 同人跨机合法 / 同人跨 agent 合法）；redirect 权限分态（pending from ✓ / accepted from 403 超管 ✓）；零漂移断言（无单 agents-md 逐字节比对）；注入路由矩阵（to_machine/to_agent 命中、NULL 通配、不匹配不注入）；M14 Rewrite 后会话键回查仍命中；lt:t: 指针 owner!=me 放行/拒绝两态；两后端（SQLite/PG）逐测试等价。
- **`accept-m46.sh` 端到端**（房冻规约同 accept-m30/m31/m44）：建号 alice/bob → alice 建单（docs 快照+记忆快照+session_refs）→ bob agents-md 注入可见 → accept → 原文指针下钻（owner!=me 放行径）→ done 收权（下钻即刻 404）→ redirect/decline/forward 链各一例 → 越权对照（carol 读单 404、carol 会话引用被拒）。**同人两例**：场景 2（A 机建单 to_machine=B 机标识——B 机 gen 注入可见、A 机 gen 不注入、下钻走 owner==me 径）+ 场景 3（claude-code → codex 同款定向注入，to_agent 路由）+ 同工作位建单 400 对照。
- SDD 流程照常：每 task 实现者→审查者→修复回合（≤5）→整分支 opus 终审；裁决链记 `.superpowers/sdd/m46-handoff/progress.md`。

## 9. 冻结契约对照（§17 逐条自查）

1. accept-m1..m9/m30/m31/m44 全不动（新端点/新表不触既有断言面）；accept-m46 新增。
2. config.example.toml 零生效键——本批无新配置键。
3. MCP wire 不动（v1 无新 MCP 工具）。
4. M1 行为契约不涉。
5. **零漂移铁则**：缺省配置既有行为零漂移——agents-md 空集逐字节断言 + gen `machine`/`agent` 参数缺省空时既有输出逐字节不变 + 既有全量测试照绿（session-start.sh 传参为 additive 集成面变化，不触 wire 冻结）。
6. /api/stats 恒五键——handoff 不进 stats。
