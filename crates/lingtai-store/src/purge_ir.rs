//! purge 级联 IR：`purge_user_data` 显式 DELETE 的表序与语句文本单源
//! （双后端等价铁则的级联面）。两后端依 [`PURGE_TABLES_ORDER`] 循环生成
//! 各自 DELETE——方言占位差异经 [`Dialect`] 消解；绑定/计数/执行留在
//! 各后端（SQLite 的 mem_vec 逐 id 形态见 sqlite 侧循环内注记）。

use crate::query_ir::Dialect;

/// purge 级联显式 DELETE 的表序（FK 依赖序，引用方先行——清单内存在
/// FK 的父子对〔memory_versions/memory_vectors → memories、
/// entity_aliases → entities、handoffs 自引〕两后端均为 NO ACTION，无
/// CASCADE 兜底，序错即整事务被拒）。三段语义由段界常量切分：
/// `[..PURGE_FULL_START]` 记忆子树（两档恒删，行数计入
/// counts）/ `[PURGE_FULL_START..PURGE_OWNER_START]` Full 档增量
/// （Memories 档整段跳过）/ `[PURGE_OWNER_START..]` owner 键缓存族
/// （两档恒删，行数不计 counts）。`memory_vectors` 为规范名：PG 实表；
/// SQLite 同槽位以 mem_vec 虚拟表逐 id 等值删实现（引擎局部形态）。
/// 未列管的连带表靠 FK CASCADE 自动清（PG 的 transcript_vectors 对
/// transcripts ON DELETE CASCADE）——无需显式 DELETE，故不入清单。
pub(crate) const PURGE_TABLES_ORDER: &[&str] = &[
    "memory_versions",
    "memory_vectors",
    "memory_edges",
    "memories",
    "entity_aliases",
    "entity_relations",
    "entities",
    "transcripts",
    "handoffs",
    "gen_cache",
    "dream_state",
];

/// Full 档增量段界（transcripts/handoffs 起；Memories 档整段跳过）。
pub(crate) const PURGE_FULL_START: usize = 7;

/// owner 键缓存族段界（gen_cache/dream_state 起；行数不计 counts）。
pub(crate) const PURGE_OWNER_START: usize = 9;

/// 按表生成 purge DELETE 语句文本。`pred` = 调用方后端的判主谓词片段
/// （PERSONAL_PRED，自带占位符；仅记忆子树段消费）；其余各表占位符经
/// [`Dialect::text_cast`] 消解（SQLite `?n` / PG `$n::text`）。文本与
/// 迁移前两后端语句逐字同源——唯一归一：子查询内行缩进统一 15 空格
/// （SQLite 旧形态 23 空格为纯空白差异，语义不变）。
pub(crate) fn purge_delete_sql(table: &str, pred: &str, d: &dyn Dialect) -> String {
    let p1 = d.text_cast(&d.placeholder(1));
    match table {
        // FK 子行先行（NO ACTION 外键：先删 memories 会被拒）
        "memory_versions" => format!(
            "DELETE FROM memory_versions WHERE memory_id IN (
               SELECT id FROM memories WHERE {pred})"
        ),
        // PG 普通表 IN 子查询；SQLite 形态（mem_vec 逐 id）引擎局部，
        // 不经本函数
        "memory_vectors" => format!(
            "DELETE FROM memory_vectors WHERE memory_id IN (
               SELECT id FROM memories WHERE {pred})"
        ),
        // 触达即删：src/dst 任一端命中判主集（两集内互连边只删一次）
        "memory_edges" => format!(
            "DELETE FROM memory_edges WHERE src_id IN (
               SELECT id FROM memories WHERE {pred})
               OR dst_id IN (
               SELECT id FROM memories WHERE {pred})"
        ),
        // 判主直删（全 status 无过滤；entity_* 段：别名→关系→实体，
        // 引用方先行——entity_aliases 对 entities(id) 有 FK 无 CASCADE）
        "memories" | "entity_aliases" | "entity_relations" | "entities" => {
            format!("DELETE FROM {table} WHERE {pred}")
        }
        // Full 档：owner 等值 / from_user·to_user 双向归属
        "transcripts" => format!("DELETE FROM transcripts WHERE owner = {p1}"),
        "handoffs" => format!("DELETE FROM handoffs WHERE from_user = {p1} OR to_user = {p1}"),
        // owner 键缓存族（行数不计 counts）：l0 摘要 `l0:o=<u>:` 前缀族；
        // dream_state = enc 前缀 ∪ pf/lk/ent 精确键
        "gen_cache" => format!(
            "DELETE FROM gen_cache
             WHERE substr(cache_key, 1, length({p1})) = {p1}
               AND substr(cache_key, length({p1}) + 1, 1) = ':'"
        ),
        "dream_state" => {
            let p2 = d.text_cast(&d.placeholder(2));
            let p3 = d.text_cast(&d.placeholder(3));
            let p4 = d.text_cast(&d.placeholder(4));
            format!(
                "DELETE FROM dream_state
             WHERE key = {p1}
                OR (substr(key, 1, length({p1})) = {p1}
                    AND substr(key, length({p1}) + 1, 1) = ':')
                OR key = {p2} OR key = {p3} OR key = {p4}"
            )
        }
        _ => unreachable!("purge_delete_sql 未覆盖 PURGE_TABLES_ORDER 表：{table}"),
    }
}
