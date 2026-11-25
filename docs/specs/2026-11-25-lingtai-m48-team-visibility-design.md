# LingTai M48:团队成员实体与 scope 可见性档位(team_members + scope_meta)

**状态**:已批准实施(用户 2026-11-25 会话逐节确认 §0-§6 并终审通过 spec)
**日期**:2026-11-25
**适用范围**:lingtai(跨 crate:core / serve / dream;cli 与 mcp 零改动)
**前置阅读**:../architecture.md §3(数据模型)/ §4(scope/ACL)/ §5(认证)、../api.md、../frozen-contracts.md
**来源**:2026-11-25 隔离机制审查会话——用户三问(非成员可读团队内容吗 → 项目同样吗 → 业界成熟方案与灵台怎么做)后立项 R1

---

## 0. 定位、范围与裁定

**要解决的问题**:现行模型只有一档共享语义——`team:*` / `project:*` 及其余非 personal scope 对全部已认证用户默认 reader(architecture.md §4.1 "authenticated-reader by default")。两个后果:

1. **团队/项目库无法私有**:无成员实体(team 只是 scope 字符串前缀,无成员表),无拒读机制(`Role::None` 不可入库,`ensure_acl_input` 只收 reader|writer|admin);
2. **子树授权靠超管逐行精确授**:scope_acl 精确匹配不继承(fail-closed,R-M9-6 行>默认),每开一个子 scope 要超管手动一行——运营不可持续。

**业界参照系**(会话对照,收敛结论):GitLab(group 与 project 各持 visibility 属性 + 单调天花板"project 不得比所属 group 更开放",设置时校验拒绝)、GitHub(repo 级 visibility + team 成员授予访问,team 只授访问不设天花板)、Notion(teamspace openness open/closed/private + 页面级例外)。四家收敛形态 = **成员实体 + 库级档位(private/internal)+ 例外行**三件套。灵台已具备例外行(scope_acl,fail-closed 精确)与行级谓词双表达(M10),缺前两件——本里程碑补齐。

**裁定记录**:

- **R-M48-1(用户裁定)**:M48 = R1(成员实体 + 档位)单独成里程碑;委派管理(R2:子树 admin 管成员/ACL)与 OIDC 组同步(R3)不入,留后续——一个里程碑一个心智负担。
- **R-M48-2(用户裁定)**:档位载体 = 统一 `scope_meta` 表(覆盖一切两段共享 scope 根)+ GitLab 式单调天花板;否决"project 跟随所属 team"继承式(表达力弱、语义隐式、业界无先例、后续补档位迁移成本高)。
- **R-M48-3(用户裁定)**:实现方案 = **判定时展开**(方案 A):`ScopeView` 载荷扩展 + 双谓词表达升级;否决"成员物化进 scope_acl"(写放大、删成员不可追溯、动态子树回填)与外置授权服务(OpenFGA/SpiceDB 规模不配)。
- **R-M48-4(设计裁定,用户确认)**:天花板**两侧写入都校验**、不级联、不静默改写——只拦 project 侧则"先 project internal 后 team private"的时序照样造出倒挂态;不变式必须在每个可能破坏它的写入点收口。
- **R-M48-5(设计裁定,会话修正)**:tantivy 组合下推(请求时从快照组合布尔过滤推进索引查询)是**可行路径而非反模式**——归属列是天然分区,授权谓词是每请求派生集,请求时组合零物化;否定的只是"写时物化 allowed_users"。记入 deferred(见 §3);M48 用扩窗缓解。

**零漂移铁则全程有效**:两张新表**空表态 = 现状行为**,全部既有测试不改断言照绿是每批门槛。

## 1. 数据模型(v15,两表,两后端同号)

```sql
team_members (                    -- v15:团队成员(成员实体)
  team TEXT NOT NULL,             -- 全形两段根 `team:<name>`(与 project_team.team 同形,backend.rs:76-83 先例)
  "user" TEXT NOT NULL,           -- users 表用户名
  role TEXT NOT NULL CHECK (role IN ('reader','writer','admin')),
  created_at TEXT NOT NULL, modified_at TEXT NOT NULL,
  PRIMARY KEY (team, "user")
);                                -- + idx_team_members_user("user")(取本人成员快照)
scope_meta (                      -- v15:共享 scope 根档位(库开放度)
  scope TEXT PRIMARY KEY,         -- 两段根:team:<name> / project:<slug>(personal:* 拒绝)
  visibility TEXT NOT NULL CHECK (visibility IN ('private','internal')),
  created_at TEXT NOT NULL, modified_at TEXT NOT NULL
);
```

- **列形状对齐既有先例**:`team` 全形对齐 `project_team.team`;精确匹配语义与 scope_acl 全形一致;**不建 teams 主表**(YAGNI——团队无独立属性,存在性由成员行与档位行隐式承载;R3 OIDC 组同步落地时再议)。
- **白名单**:team 根名沿用 user 名白名单 `^[a-z0-9][a-z0-9_-]{0,31}$`(无冒号 = 保证两段根;无 `%` `_` = SQL LIKE 前缀匹配的安全前提,写入面校验)。scope_meta.scope 同口径 + 拒绝 `personal:` 前缀(400,personal 私有语义独立不可改档)。
- **自愈教义**:v15 探针——缺表则单事务幂等重建;成员行/档位行丢失不恢复数据(重授 / 回缺省 internal,语义安全)。档位行丢失回落 internal 是**向开放方向回退**,属可接受的自愈语义(与 v8 空表重建 bootstrap 账号同族)。
- **迁移编号**:两后端同 v15(v9 PG 专属特例后已同号,延续 v10 起惯例)。

## 2. 判定语义(方案 A:判定时展开)

### 2.1 role_for 新序(auth.rs:336,插入一层,其余不动)

```
1. 超管 → Admin                                   (不变)
2. 显式 ACL 行精确命中 → 行角色                     (不变,R-M9-6 行>默认保留)
3. 成员默认(新):scope 落在某 team 根子树内          ← scope == team:<name> 或以 team:<name>: 开头
   且 (根, 本人) ∈ team_members → 成员角色           (子树继承——继承语义从成员关系来)
4. personal 首段判主                               (不变,M32)
5. 其余共享 scope 兜底:private 根 → None;否则 Reader (internal 兜底 = 现状)
```

### 2.2 行级可见谓词(is_visible 判定树 + SQL 版同语义)

```
is_visible(scope):
  是 personal:* ?
    ├─ 是 → 首段 == 本人 或 显式行命中 → 可见;否则不可见        ← personal 通道(M32 不变)
    └─ 否 ↓
  显式 ACL 行精确命中 → 可见                                    ← 行 > 档位
  本人成员根集合 ∃ root: scope == root 或 scope 以 root: 开头 → 可见   ← 成员通道(新)
  scope 的两段根 ∈ private 根集合 → 不可见                      ← 档位收紧(新)
  否则 → 可见                                                   ← internal 兜底(= 现状)
```

SQL 版在现状形状上增量两条通道(personal 通道与显式行通道不变,M10/M32)。子树匹配用 **substr 字节序等值**(与 personal 通道 M10-B 同口径)而**不用 LIKE**——`_` 是 LIKE 单字符通配符且白名单合法(`a_b`),`LIKE 'team:foo_bar:%'` 会过匹配 `team:fooXbar` 子树(2026-11-25 SDD 裁定,审查实证);substr 等值逐字节,通配符语义不适用:

```sql
OR EXISTS (SELECT 1 FROM team_members t
           WHERE t."user" = :me
             AND (memories.scope = t.team
                  OR (substr(memories.scope, 1, length(t.team)) = t.team
                      AND substr(memories.scope, length(t.team) + 1, 1) = ':')))    -- 成员通道
OR NOT EXISTS (SELECT 1 FROM scope_meta m
               WHERE m.visibility = 'private'
                 AND (memories.scope = m.scope
                      OR (substr(memories.scope, 1, length(m.scope)) = m.scope
                          AND substr(memories.scope, length(m.scope) + 1, 1) = ':')))  -- 非 private 兜底
```

用 EXISTS 反连接做 private 收紧——**不需要 SQL 侧根提取表达式**(SQLite 无 split_part),两后端同写法。内存版以快照前缀比对同构判定。**四路等价**锁定:两表达(SQL/内存)× 两后端(sqlite/pg)参数化测试。

### 2.3 ScopeView 载荷扩展

`ScopeView { user, acl }` → `{ user, acl, member_roots: Vec<String>, private_roots: Vec<String> }`。`ScopeGuard` 构造时取**三份小快照**(ACL 行 + 本人成员行 + private 根集合),请求内复用(现状"一次取值"模式延续,auth.rs:404)。超管不构造视图(恒旁路,不变);无鉴权态不构造(零漂移,不变)。

### 2.4 零漂移论证

`scope_meta` 空表 → `NOT EXISTS` 恒真 → 全部共享 scope 保持现状全可见;`team_members` 空表 → 成员通道不命中、无新授权。两张表纯 additive,**缺省即现状**。

## 3. 检索面:双轨、扩窗与 deferred

**双轨现状(不变的部分)**:

- **SQL 下推轨**:列表端点 `list_memories_visible`、pg_search 模式 bm25 WHERE、pgvector knn WHERE——谓词进同一条 WHERE,不可见行根本不进候选;
- **内存后过滤轨**:tantivy BM25 / sqlite-vec knn 路候选 → 融合前逐行 is_visible → RRF 融合。过滤位置教义不变:必须在融合前(RRF 只吃 rank,融合后过滤会污染融合序);over-fetch CAP = min(200, max(recall, 3×limit)) 不变。

**扩窗缓解(新)**:private 根集合非空时,把可见性谓词视同"过滤在飞",两路窗口按既有扩窗规则加宽补偿(与 scope/时间过滤同款处理)——可见子集占比越小窗口越宽,补到 limit 满为准。这是对既有"过滤在飞时两路扩窗"教义的直接延伸,不加新机制。

**读面语义钉死**:隔离表达为**不可见(空集)而非 403**——与 personal 现状一致(403 只在写 face 与管理面);`scope=` 参数与行级谓词正交(参数是显式收窄,谓词是权限);graph 两道门保留,第二道 `apply_graph_row_visibility` 吃升级后 ScopeView;L0/transcripts 是 owner 维度,不走档位,零变化。

**deferred:tantivy 组合下推(R-M48-5)**:每请求从快照组合布尔过滤推进 tantivy 查询(`(本人前缀 ∪ 授权精确项 ∪ 成员根前缀) ∪ NOT(私有根前缀)`,tantivy prefix/term/排除查询表达力足够,零物化)——与 pg_search SQL 下推架构对称,消除内存轨后过滤与稀释。**M48 不做**:现状谓词两份表达已锁四路等价,加 tantivy 组合 = 第五路,同一里程碑再加一份等价面验收矩阵翻倍;收益只在 private 收紧覆盖语料比例大的部署兑现,扩窗已缓解。**触发条件**:private 部署占比高到扩窗不够用时立项。

## 4. 天花板约束(GitLab 式单调)

**不变式**:经 `project_team` 映射的 project 档位 **≤** 所属 team 档位(开放度偏序 internal > private,即 project 不得比团队更开放)。

**四个收口点**(全部 serve 写入面收口,校验是 HTTP 写入面的口径——与 valid_project 同惯例,backend.rs:77;违规 **409** + 响应体列违例明细,**不级联、不静默改写**):

| # | 写入 | 校验 |
|---|---|---|
| 1 | `PUT /api/scope-meta/project:x` 调档 | 查 `project_team:x` 映射的 team;目标档位比 team 更开放 → 409(点名映射) |
| 2 | `PUT /api/scope-meta/team:eng` 收紧 private | 反查映射到 `team:eng` 的 project;存在更开放(internal)行 → 409(列须先收紧清单) |
| 3 | `PUT /api/project-team/{project}` 挂新映射(api.rs:2630) | 目标 team private 且该 project 档位更开放 → 409 |
| 4 | `DELETE /api/scope-meta/project:x`(回缺省 internal) | 视同调档 internal 校验——删除使库面回落缺省,同为可能破坏不变式的写入点(2026-11-25 控制器裁定补立,R-M48-4 收口完整性) |

**边界**:无映射 project 无天花板自由设档;personal:* 拒设(400);显式 ACL 行 > 档位(有意授权保留开缝,fail-closed 例外语义不变);**信息流单调性**:promote 链上 internal → private 是收紧方向恒合法,倒挂态从根上不可出现。成本:两张小表 PK/索引直达,单请求内完成,无新缓存。

## 5. 管理面(全 additive,全超管,与 /api/acl、/api/users 同口径)

| 端点 | 语义 |
|---|---|
| `GET /api/teams` | 团队清单(distinct 根:team_members ∪ scope_meta 的 team: 前缀),含成员数与档位 |
| `GET /api/teams/{team}/members` | 成员列表 |
| `PUT /api/teams/{team}/members/{user}` body `{role}` | UPSERT 成员(首个成员隐式建团);`DELETE` 同路径移除 |
| `GET /api/scope-meta` | 全量档位行 |
| `PUT /api/scope-meta/{scope}` body `{visibility}` | 设档;`DELETE` 同路径 = 回缺省 internal |
| `PUT /api/project-team/{project}`(既有) | 挂天花板校验(§4 收口点 3) |

- 权限门:`management_denied(auth, face)` 底座复用(auth.rs:380),face 取 `"teams"` / `"scope-meta"`,403 形状同源。
- **UI(零 JS 惯例)**:`/teams` 页——成员表(增删改 form)+ 档位设置表单 + 天花板 409 明细展示;form 模式照 `AclSetForm`/`AclDeleteForm`(ui.rs:1441-1475),非超管 403 同 `acl_forbidden_response` 模式。
- **审计事件族**:`team.member_added` / `team.member_removed` / `team.member_role_changed` / `scope_meta.visibility_changed`——actor 走 `ScopeGuard::actor()`(身份模式 `human:<user>`,无鉴权态回退既有来源),payload 最小化(只带 target team/user/visibility,M15 user.* 同口径)。
- `/api/stats` 冻结五键零触碰(新 kind 不进 stats 读面,R-M21-4 教义)。
- 配置:零新配置键。

## 6. promote 资格门扩展(唯一语义变化,单列)

`is_member(acl, scope, user)`(promote.rs:260)→ `is_member(acl, memberships, scope, user)`:显式 ACL 行 ≥Writer **或** 成员默认 ≥Writer(前缀命中)。

**L2 现状修正(2026-11-25 SDD 裁定,实现期核实)**:M44 的 L2 相(project→team)**从设计起无资格门**——授权载体 = `project_team` 映射管理面(R-M44-5,仅超管可挂),全 workspace 仅 promote.rs:535(L1)一处 `is_member` 调用;Memory 在 L2 循环无 owner 字段可判。故成员默认通道的当前生产消费方为**零**,由纯函数测试锁定,属 R2(委派管理)/L4 接线的前瞻基建;为 L2 现加门 = 新语义面且必翻红既有零 ACL 集成用例(`l2_generalizes`),超出 M48 范围,不做。

- **L1**(personal→project)目标 `project:<slug>` 不在 team 子树内 → 成员默认不命中,行为零变化;
- 实现:promote 逐 owner 循环内多取一份本人成员行传入纯函数;测试自 promote.rs:943 扩。

## 7. 零变化清单

MCP wire 五件套签名/参数形状、dream 全管道(服务端全量扫描,M18 逐 owner 语义)、L0/transcripts owner 维度、handoffs、users 面、scope_acl 全语义、personal 全语义、`config.example.toml`(零生效键冻结)、全部 accept 脚本与 scripts/lib.sh、`/api/stats`、cli、mem_source owner 维度。本里程碑**纯 additive,无冻结条款修订,无房冻申请**。

## 8. 测试矩阵

- **core 四路等价扩**:谓词 SQL/内存两表达 × sqlite/pg 两后端,新增成员通道、private 收紧、前缀子树语义用例;v15 迁移 roundtrip + 两表自愈探针用例;
- **acl_matrix.rs 扩三块**:成员继承矩阵(角色 × 子树深度 × 档位)、private 收紧矩阵(非成员 None / 成员按角色 / 显式行开缝 / 超管旁路)、天花板 409 矩阵(三个收口点);
- **serve**:六端点 CRUD + 403 门 + 审计事件 + UI 页 + `PUT /api/project-team` 挂校验回归;
- **扩窗用例**:private 根在飞 → 两路窗口加宽(private 覆盖率 × 窗宽关系锁定);
- **零漂移门槛**:空表态下全部既有测试不改断言照绿。

## 9. 文档滚动

architecture.md(§3.2 加 v15 行、§4.1 档位小节、§4.2 谓词形状更新、§4.4 管理面、§5 认证表不动)、api.md 六端点、specs/README.md 存档清单加行——双语同步(英文主档 + .zh-CN,2026-11-25 双语化惯例)。

## 10. 验收口径

`scripts/test-all.sh` 四段全绿(workspace 测试 / examples / clippy / fmt)+ 既有 accept-m3 不动照绿;零漂移以"既有测试零改动"为硬口径,新行为全部由新增测试锁定。
