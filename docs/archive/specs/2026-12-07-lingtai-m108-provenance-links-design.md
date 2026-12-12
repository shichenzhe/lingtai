# M108 设计 spec：溯源互链包——指针可导航 + 底账↔记忆双向（round7 R7-B，b31）

**日期**：2026-12-07　**分支**：m108-provenance-links（base = M107 合并后 main）　**裁定链**：round7 §二 R7-B

## 现状（侦察底稿）

- memory-detail.js:73：sources 指针渲染为纯 `<code>` 文本，不可点击。
- transcript-detail.js：裸 `<pre>` 全文，「这场会话沉淀了哪些记忆」零呈现；且该页消费的 `excerpt`/`untrusted`/`content_len` 三键**在详情 DTO 上不存在**（列表行才有，rows.rs:326-353）——详情页恒走回退/恒 falsy，属真 UI 错位，随本批修。
- 后端契约已冻结：`GET /api/transcripts/:id` 双语义（frozen-contracts）——后端有、前端断链。
- `GET /api/memories` ListQuery（memories.rs:673-688）无 source 过滤参数。

## 形态

### T1 指针渲染为链接（memory-detail.js）

按 `<kind>:` 前缀解析：
- `lt:t:` → `/app/transcripts/detail?id=<指针全文>`（transcript 详情页已支持指针径——transcripts.rs:385 起 `?owner=` 必带：**本页追加 `&owner=<行 owner>`**，行 owner 在记忆体上）；
- `lt:e:` / `lt:promote:` / `lt:generalize:` / `lt:edit:` / `lt:deprecate:` → `/app/memories/detail?id=<指针后缀>`（指向记忆的族）；
- 其余（`lt:profile:` / `lt:file:` 等无落地页的族）保持纯 code 文本（诚实降级，不造 404 链接）。

### T2 transcript 详情页「提炼产出」卡（transcript-detail.js）

- 页面新增卡片：反查列出 sources 含指向本行的 `lt:t:` 指针的记忆（逐条链接进记忆详情）。
- 数据源：`GET /api/memories?source=<指针>`（T3 新参数）；页面用**行指针形态**（`lt:t:<machine>:<session>:<hash16>` 当代指针）与**行 id 形态**两查取并集？——不，单查：用本行实际指针键。落库指针形态 = capture 时注入的 content-addressed 形态（当代）或 legacy；页面持 detail DTO 的 id/machine/session/at——用**两形态各查一次并集**（source 参数做前缀精确匹配）实现跨代覆盖；零命中显示空态文案（无提炼产出）。
- **同时修三键错位**：详情页对 excerpt/untrusted/content_len 的消费改为 content 截断自算/untrusted 恒缺省/移除 content_len 消费（DTO 不动——列表行三键语义不动）。

### T3 后端 `GET /api/memories?source=` 过滤（业界标准 query filter 预答）

- ListQuery 加可选 `source: Option<String>`（精确匹配 sources 数组任一元素）；store 面走既有 list_memories_ranged 扩参（**契约红线：store 契约新增方法无缺省实现——此处为既有方法加参，双后端实现随动**）。
- 简化决策：新参数走 `list_memories_ranged` 追加可选位参过多（11 参已封顶）——**新增窄方法 `list_memories_by_source(source, status_filter, limit, offset)`**（无缺省实现，sqlite/pg 双实现 + 参数化矩阵等价测试随动）。
- docs/api.md §1.1 参数表随动。

## 验收（对照 round7 表）

- 任一 dream 产出记忆的 sources 一键跳到底账原文；
- 任一 transcript 详情页可见提炼产出清单并逐条可跳；
- 指针渲染不再出现裸 code 文本（无落地页的族除外——记档）。

## 验收门

test-all rc=0 + clippy + fmt + accept-m3；双后端等价测试随动（by_source 矩阵）；i18n 双语键；docs：api.md §1.1/§1.4 + round7 账本回标。
