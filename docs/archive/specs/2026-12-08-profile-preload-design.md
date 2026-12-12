# 会话预取设计（画像正文预载，跨域池内项）

> 2026-12-08 批次 spec。C 桶「profile 预载预取——确定性收益，非投机
> 预取」（浏览器投机预取负面记录不适用：画像恒相关）。裁决链见
> `.superpowers/sdd/2026-12-08-profile-preload/`。

## 一、设计裁决

- **R-1（增量定界）**：既有 session-start hook 已预载索引目录/skills/
  due；缺席面 = **画像正文**（user 型记忆只以目录行出现，agent 需
  memory_get 深读）。业界对照（mem0/letta）：画像正文进启动上下文。
- **R-2（端点零新增）**：复用 `GET /api/memories?type=user&status=active
  &scope=&limit=`（list_memories_ranged type 过滤既有）——REST 面零改动。
- **R-3（CLI 形态）**：新子命令 `lingtai memory profile`（名词-动词树
  惯例；RestBackend 增 fetch 方法）——紧凑渲染 title + body（body 截
  ~300 字符控注入体积），缺省 limit 5；scope 缺省与 view 同口径。
- **R-4（hook 注入）**：session-start.sh 加画像段（非空才输出——due
  同款零噪音）；serve 不可达/token 缺失静默回退现状（|| true）。
- **R-5（范围）**：仅 user 型（feedback 型是检索燃料非预载面）。

## 二、测试与验收

rest fetch 请求形状 + 响应渲染单测（wiremock 房式）；CLI 参数解析；
hook 语法（bash -n）；clippy/fmt/test-all。

## 三、变更记档

- 2026-12-08：初版（自动推进模式首项；用户裁决拍板沿呈报推荐）。

## 四、落地记档（2026-12-09）

- 落点：RestBackend.profile_fetch（GET /api/memories type=user&status=
  active——serve 侧零改动）+ CLI `memory profile`（render_profiles 纯
  函数：title/date/body 紧凑行 + 300 字符截断指针）+ session-start.sh
  画像注入段（非空才出，CLI 失败静默回退）。
- 复核落定：/api/memories type 过滤既有（R-2 ✓）；index_view 渲染全
  类型但仅目录行——画像正文是真实缺席面（R-1 增量成立）。
- 门禁：profile 渲染 2 例 + cli 定点 / clippy 0 / fmt 净 / hook
  bash -n 过；全量 test-all ALL PASS rc=0（3135s）。
- 行为门：注入效果属部署侧真会话验收面（hook 是 bash 脚本无 LLM——
  「行为」= 注入文本可见性，serve 起后 `lingtai memory profile` 直读
  即验，无后补挂账）。
