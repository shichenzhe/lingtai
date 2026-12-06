# M111 设计 spec：版本链 diff（round7 R7-G，b34）

**日期**：2026-12-07　**分支**：m111-version-diff（base = M110 合并后 main）　**裁定链**：round7 §二 R7-G

## 现状（侦察底稿）

- memory-detail.js 版本表（86-98）只消费 version_no/at/actor/reason 四字段；回滚按钮（95）危险操作无 diff 支撑。
- 后端 `versions()`（memories.rs:596-631）`VersionDto{version_no,actor,reason,at}` 无内容——但 **`memory_versions.snapshot` 列存整行 JSON**（sqlite/migrations.rs:29-37、pg 同列），数据在库、DTO 未透出。
- 回滚 `POST /api/memories/{id}/rollback/{version_no}`（636-660，Admin 门）。

## 形态

### T1 后端 versions 响应扩快照（业界标准：版本 API 必带内容）

- `VersionDto` 加 `title`/`body` 两个 additive 可空键 = handler 侧解析 snapshot JSON 提取（快照含完整记忆行 JSON——title/body 直取）；解析失败（畸形快照）→ null（降级不报错）。双后端同形（handler 一处改，方言无涉）。
- docs/api.md §1.1 versions 响应随动。

### T2 前端相邻版本 diff（前端手写词级 LCS，不引库）

- 版本表加「对比上一版」展开（沿 expandable 范式）：行内并排/行内 diff 高亮——v(n) vs v(n-1) 的 title+body 做**词级 LCS diff**（中文按字符粒度、英文按词粒度切分；增量删红/增绿——`<ins>/<del>` + CSS 变量色，dark/light 双主题可读）。
- 首版（无上一版）显示「初版全文」。
- 回滚确认弹窗（confirmAction）引用目标版本 diff 摘要（改动行数/首句——用户决策面）。

## 验收（对照 round7 表）

任一 ≥2 版本记忆可见相邻版本 diff（增删高亮）；回滚确认弹窗引用目标版本 diff 摘要。

## 验收门

test-all rc=0 + clippy + fmt + accept-m3；versions 扩键 handler 测试（快照解析/畸形降级）；i18n 双语键；docs：api.md §1.1 + round7 账本回标。
