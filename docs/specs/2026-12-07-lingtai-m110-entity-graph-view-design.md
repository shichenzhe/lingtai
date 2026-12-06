# M110 设计 spec：图谱可视化——只读邻域子图（round7 R7-F，b33）

**日期**：2026-12-07　**分支**：m110-entity-graph-view（base = M109 合并后 main）　**裁定链**：round7 §二 R7-F

## 现状（侦察底稿）

- search.js:80-86：graph_hits 渲染为 tag 字符串平铺（对象直接 JSON.stringify），字段级消费为零。
- entities.js：「关系」表格（64-71，predicate/方向/对端 id/溯源记忆）——有边数据无图形态；对端实体名不解析。
- 后端能力现成：GraphService `entity_neighborhood(name, scope, hops)`（lingtai-graph service.rs:410，1..=2 跳）；REST `/api/graph/entities`（api/graph.rs:151-179）响应 `{nodes:[{id,name,type,degree}], edges:[{src,dst,predicate,source_memory_id}]}`——**后端零改动**（hops=1 邻域即验收面）。
- vendored 静态资源**无先例**（static/ 全为一方手写）；`GET /static/{*path}` 白名单 .js 可直服务。

## 形态

- **vendored cytoscape.js**（业界自托管标准做法，MIT）：落 `static/vendor/cytoscape.min.js`（文件头加 SPDX `MIT License` + 版本 + 上游 URL 注记——本仓首例，格式即先例）；引入形态 = entities 页（与 search 页 graph_hits 卡可选）`<script>` 静态加载。零构建（min 文件直接服务）。
- **entities 页新增「邻域子图」卡**：实体详情展开区（既有 tr data-detail 行）内渲染只读一跳力导向图（cytoscape 内置 `cose` 布局，零额外依赖）：当前实体居中 + 邻居节点（node label = name，title = type/degree）+ 边（label = predicate）。节点点击 → 跳 `/app/entities/detail?id=`（或切换图心——实现取跳转，保持只读简单面）。
- **对端实体名解析**：`/api/graph/entities` 响应 nodes 已带 name——以 edges 对端 id 关联 nodes 取名（前端 join，一处 map）。
- **降级铁则**：查无邻居（nodes 仅自身/接口 404/图引擎未配置）→ 保持现有「关系」表格形态，图卡隐藏（不报错不占位）；cytoscape 加载失败（vendored 文件缺失）→ 同降级（`window.cytoscape` 探测）。
- search 页 graph_hits：本批只做 tag 渲染的结构化（type/degree 字段化展示，不再 JSON.stringify 平铺）——图可视化收敛在 entities 页（scope 控制，round7 验收只要求实体详情有图）。

## 验收（对照 round7 表）

实体详情可见一跳邻居关系图；节点可点击跳对应实体；无邻居降级为现有列表形态。

## 验收门

test-all rc=0 + clippy + fmt + accept-m3（vendored 文件不进编译面——rust 源零改）；i18n 双语键；docs：integrations.md 或 architecture.md vendored 先例一句 + round7 账本回标。
