//! 游标枚举的查询计划守卫：按 id 游标分页的三条 SQL（`memory_ids_after` /
//! `transcripts_without_vector` / `unprocessed_transcripts`）绑空串游标时必须
//! 走索引 seek——`(?) IS NULL OR id > ?` 形态在 SQLite 上是 `SCAN … USING INDEX`
//! （顺着索引从头扫，游标分步每页都从头），恒 `id > ?1` 才是 `SEARCH … USING INDEX
//! (id>?)`（只读索引的查询写作 `USING COVERING INDEX`）。表名与索引名不写死。vec0 虚表的点查 EXPLAIN 也写作
//! `SCAN tv VIRTUAL TABLE INDEX 1:…`（按约束取行、不是整表遍历；整表遍历是
//! `INDEX 0:`）——虚表行只要求索引号非 0，`SEARCH` 的硬要求落在 B-tree 表的行上。
use super::*;

/// `EXPLAIN QUERY PLAN` 的 detail 列，逐行返回。
fn plan(s: &SqliteStore, sql: &str, params: impl rusqlite::Params) -> Vec<String> {
    let conn = s.inner.conn.lock().unwrap();
    let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
    let rows = stmt.query_map(params, |r| r.get::<_, String>(3)).unwrap();
    rows.collect::<rusqlite::Result<Vec<_>>>().unwrap()
}

/// 断言整条计划没有全扫：B-tree 表的每一行都以 `SEARCH` 起头、走索引
/// （`USING INDEX` 或只读索引的 `USING COVERING INDEX`）；虚表行是约束驱动
/// （`VIRTUAL TABLE INDEX <非 0>`）。
fn assert_seek(label: &str, sql: &str, params: impl rusqlite::Params) {
    let s = tmp_store();
    let plan = plan(&s, sql, params);
    assert!(!plan.is_empty(), "{label}：计划为空");
    let mut btree_lines = 0;
    for line in &plan {
        match line.split("VIRTUAL TABLE INDEX ").nth(1) {
            Some(rest) => {
                let idx = rest.chars().next().unwrap_or_default();
                assert!(
                    idx.is_ascii_digit() && idx != '0',
                    "{label}：虚表整表遍历——{plan:?}"
                );
            }
            None => {
                btree_lines += 1;
                let uses_index =
                    line.contains("USING INDEX") || line.contains("USING COVERING INDEX");
                assert!(
                    line.starts_with("SEARCH") && uses_index && !line.contains("SCAN"),
                    "{label}：B-tree 表不是索引 seek——{plan:?}"
                );
            }
        }
    }
    assert!(
        btree_lines > 0,
        "{label}：计划里没有 B-tree 表的行——{plan:?}"
    );
}

/// `memory_ids_after`（强制重嵌的记忆分页）绑空串游标走索引 seek。
#[test]
fn memory_ids_after_seeks_by_id_cursor() {
    assert_seek(
        "memory_ids_after",
        super::super::retrieval::MEMORY_IDS_AFTER_SQL,
        params!["", 10i64],
    );
}

/// `transcripts_without_vector`（缺向量段回填的分页）绑空串游标走索引 seek。
#[test]
fn transcripts_without_vector_seeks_by_id_cursor() {
    assert_seek(
        "transcripts_without_vector",
        super::super::retrieval::TRANSCRIPTS_WITHOUT_VECTOR_SQL,
        params!["", 10i64],
    );
}

/// `unprocessed_transcripts`（encode 水位扫描 / 强制重嵌的段分页 / 导出）两种
/// untrusted 谓词形态下绑空串游标都走索引 seek。
#[test]
fn unprocessed_transcripts_seek_by_id_cursor_in_both_untrusted_modes() {
    use super::super::transcripts::UNPROCESSED_TRANSCRIPTS_SQL;
    for (mode, pred) in [("含不可信", ""), ("只可信", " AND untrusted = 0")] {
        assert_seek(
            &format!("unprocessed_transcripts（{mode}）"),
            &UNPROCESSED_TRANSCRIPTS_SQL.replace("{untrusted_pred}", pred),
            params!["", 10i64],
        );
    }
}
