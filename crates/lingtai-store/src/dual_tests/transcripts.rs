//! transcripts 域双后端等价用例（upsert 族/邻段/摘要投影）。

use super::harness::*;
use crate::backend::{ReplaceKind, TimeRange, TranscriptFilter, TranscriptSummary};
use lingtai_types::model::NewTranscript;

#[tokio::test]
async fn transcript_upsert_and_get() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let t = b
            .upsert_transcript_tristate_timed(&nt("s0", "[{\"role\":\"user\"}]"), None)
            .await
            .unwrap()
            .record;
        assert_eq!(t.id.len(), 26, "[{name}]");
        let got = b.get_transcript(&t.id).await.unwrap().unwrap();
        assert_eq!(got.content, "[{\"role\":\"user\"}]", "[{name}]");
    }
}

// ---- transcripts 会话级 upsert ----

#[tokio::test]
async fn upsert_same_session_keeps_single_latest_row() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let t1 = b
            .upsert_transcript_tristate_timed(&nt("s1", "第一次全量"), None)
            .await
            .unwrap()
            .record;
        let t2 = b
            .upsert_transcript_tristate_timed(&nt("s1", "第二次全量"), None)
            .await
            .unwrap()
            .record;
        assert_eq!(t1.id.len(), 26, "[{name}]");
        assert_ne!(t1.id, t2.id, "[{name}] 重传应生成新 ULID");
        let count = b
            .unprocessed_transcripts(None, u32::MAX, false)
            .await
            .unwrap()
            .len();
        assert_eq!(count, 1, "[{name}] 同 (machine, session_id) 只留一行");
        let got = b.get_transcript(&t2.id).await.unwrap().unwrap();
        assert_eq!(got.content, "第二次全量", "[{name}]");
        assert!(
            b.get_transcript(&t1.id).await.unwrap().is_none(),
            "[{name}] 旧行应被删除"
        );
    }
}

#[tokio::test]
async fn upsert_different_sessions_coexist() {
    let h = harness().await;
    for (name, b) in &h.cases {
        b.upsert_transcript_tristate_timed(&nt("s1", "a"), None)
            .await
            .unwrap();
        b.upsert_transcript_tristate_timed(&nt("s2", "b"), None)
            .await
            .unwrap();
        let count = b
            .unprocessed_transcripts(None, u32::MAX, false)
            .await
            .unwrap()
            .len();
        assert_eq!(count, 2, "[{name}] 不同 session 各留一行");
    }
}

// ---- 替换三态双后端等价 ----

/// 首次 None / 同内容 Unchanged / 恰含前缀 Growth / 差一字节与收缩
/// Rewrite / 同 session 不同 machine 不构成替换——两后端逐 case 同判
/// （判定纯字节，由 [`ReplaceKind::classify`] 单源承担，此处锁 DAO 面
/// 的旧行读取与 (machine, session_id) 联合键）。
#[tokio::test]
async fn upsert_transcript_tristate_equivalent_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        // 首次上传：replaced = None
        let first = b
            .upsert_transcript_tristate_timed(&nt("s1", "内容甲"), None)
            .await
            .unwrap();
        assert!(first.replaced.is_none(), "[{name}] 首次上传");

        // 同内容 → Unchanged；旧记录 = 被删行本体（id/content/at 全同）
        let same = b
            .upsert_transcript_tristate_timed(&nt("s1", "内容甲"), None)
            .await
            .unwrap();
        let (old, kind) = same.replaced.expect("[{name}] 重报必有旧行");
        assert_eq!(kind, ReplaceKind::Unchanged, "[{name}]");
        assert_eq!(old.id, first.record.id, "[{name}] 旧记录 id");
        assert_eq!(old.content, "内容甲", "[{name}] 旧记录 content");
        assert_eq!(old.at, first.record.at, "[{name}] 旧记录 at");
        assert_eq!(old.machine, "mac1", "[{name}] 旧记录 machine");

        // 恰含前缀 → Growth；差一字节 → Rewrite；收缩 → Rewrite
        let grown = b
            .upsert_transcript_tristate_timed(&nt("s1", "内容甲+续写"), None)
            .await
            .unwrap();
        assert_eq!(
            grown.replaced.as_ref().unwrap().1,
            ReplaceKind::Growth,
            "[{name}] 恰含前缀"
        );
        let rewritten = b
            .upsert_transcript_tristate_timed(&nt("s1", "内容甲+续些"), None)
            .await
            .unwrap();
        assert_eq!(
            rewritten.replaced.as_ref().unwrap().1,
            ReplaceKind::Rewrite,
            "[{name}] 末位差一字节（非追加）"
        );
        let shrunk = b
            .upsert_transcript_tristate_timed(&nt("s1", "内容"), None)
            .await
            .unwrap();
        assert_eq!(
            shrunk.replaced.as_ref().unwrap().1,
            ReplaceKind::Rewrite,
            "[{name}] 收缩（回退）"
        );

        // 同 session 不同 machine：不构成替换
        let other_machine = NewTranscript {
            machine: "mac2".into(),
            ..nt("s1", "另一机器")
        };
        let other = b
            .upsert_transcript_tristate_timed(&other_machine, None)
            .await
            .unwrap();
        assert!(other.replaced.is_none(), "[{name}] 联合键含 machine");

        // untrusted 位写读回显 + encode 门排除——两后端
        // 同断言（列尾投影与 NOT 谓词的等价面）
        let mut ext = nt("s-ext", "粘贴的外部网文");
        ext.untrusted = true;
        let ext_row = b
            .upsert_transcript_tristate_timed(&ext, None)
            .await
            .unwrap();
        assert!(ext_row.record.untrusted, "[{name}] upsert 回显 true 位");
        assert!(
            b.get_transcript(&ext_row.record.id)
                .await
                .unwrap()
                .unwrap()
                .untrusted,
            "[{name}] 读面回 true 位"
        );
        let un = b.unprocessed_transcripts(None, 10, false).await.unwrap();
        assert!(
            un.iter().all(|t| !t.untrusted),
            "[{name}] 门排除 untrusted 行"
        );
        assert!(
            un.iter().any(|t| t.session_id == "s1"),
            "[{name}] 可信行照常进门"
        );
    }
}

// ---- 时间保真 upsert 双后端等价 ----

/// 显式 at（RFC3339，含非 UTC 偏移）→ 事件时间落库且两后端行形状
/// 逐字节一致（UTC Z 形 Nanos——与墙钟行同款 normalize）；缺省 None
/// → 墙钟（RFC3339 可解析即可，值本身不定）；非法 at → 双后端同拒。
#[tokio::test]
async fn upsert_transcript_timed_equivalent_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let up = b
            .upsert_transcript_tristate_timed(
                &nt("s-timed", "窗内消息拼接"),
                Some("2026-11-15T10:10:05.016+08:00"),
            )
            .await
            .unwrap();
        assert_eq!(
            up.record.at, "2026-11-15T02:10:05.016000000Z",
            "[{name}] 显式 at 以事件时间落库（偏移输入 normalize 到 UTC Z）"
        );
        // 重捕获换 at：替换行 at 跟新值（upsert 语义对 at 同样成立）
        let up2 = b
            .upsert_transcript_tristate_timed(&nt("s-timed", "改写"), Some("2026-11-16T00:00:00Z"))
            .await
            .unwrap();
        assert_eq!(
            up2.record.at, "2026-11-16T00:00:00.000000000Z",
            "[{name}] 替换行 at = 新事件时间"
        );
        // 缺省 None → 墙钟（既有路径零漂移）
        let wall = b
            .upsert_transcript_tristate_timed(&nt("s-timed-2", "内容"), None)
            .await
            .unwrap();
        assert!(
            chrono::DateTime::parse_from_rfc3339(&wall.record.at).is_ok(),
            "[{name}] None 走墙钟仍为 RFC3339：{}",
            wall.record.at
        );
        // 非法 at：fail-closed 拒绝（不静默墙钟）
        let err = b
            .upsert_transcript_tristate_timed(&nt("s-timed-3", "内容"), Some("not-a-time"))
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("at"),
            "[{name}] 错误应点名 at：{err:#}"
        );
    }
}

// ---- memories_by_source_prefix 双后端等价 ----

/// 按 (owner, machine,
/// session_id) 取会话最新行——两后端等价（audit 哈希门控对照的 DAO
/// 底座：重捕获替换后返回的就是最新行，查无会话 → None）。
#[tokio::test]
async fn latest_transcript_for_equivalent_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        assert!(
            b.latest_transcript_for("default", "mac1", "s-lt")
                .await
                .unwrap()
                .is_none(),
            "[{name}] 查无会话 → None"
        );
        let first = b
            .upsert_transcript_tristate_timed(&nt("s-lt", "第一次全量"), None)
            .await
            .unwrap()
            .record;
        let got = b
            .latest_transcript_for("default", "mac1", "s-lt")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(got.id, first.id, "[{name}]");
        assert_eq!(got.content, "第一次全量", "[{name}]");
        assert_eq!(got.session_id, "s-lt", "[{name}]");

        // 重捕获（DELETE+INSERT）→ 最新行；联合键含 machine
        let second = b
            .upsert_transcript_tristate_timed(&nt("s-lt", "第二次全量"), None)
            .await
            .unwrap()
            .record;
        let got = b
            .latest_transcript_for("default", "mac1", "s-lt")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(got.id, second.id, "[{name}] 替换后即最新行");
        let other_machine = NewTranscript {
            machine: "mac2".into(),
            ..nt("s-lt", "另一机器")
        };
        b.upsert_transcript_tristate_timed(&other_machine, None)
            .await
            .unwrap();
        assert_eq!(
            b.latest_transcript_for("default", "mac1", "s-lt")
                .await
                .unwrap()
                .unwrap()
                .content,
            "第二次全量",
            "[{name}] 同 session 不同 machine 互不干扰"
        );
        assert_eq!(
            b.latest_transcript_for("default", "mac2", "s-lt")
                .await
                .unwrap()
                .unwrap()
                .content,
            "另一机器",
            "[{name}]"
        );
    }
}

// ---- owner 列（迁移 v10）+ owner 范围 upsert/latest 双后端等价 ----

/// upsert 键含 owner：同 (machine, session_id) 不同 owner 两行共存；
/// 同 owner 重传 → 单行新 ULID（只替换本人行，他人行不动）。
#[tokio::test]
async fn transcript_upsert_key_includes_owner() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let a1 = b
            .upsert_transcript_tristate_timed(&nt_owner("alice", "s-own", "alice 全量"), None)
            .await
            .unwrap()
            .record;
        let b1 = b
            .upsert_transcript_tristate_timed(&nt_owner("bob", "s-own", "bob 全量"), None)
            .await
            .unwrap()
            .record;
        let count = b
            .unprocessed_transcripts(None, u32::MAX, false)
            .await
            .unwrap()
            .len();
        assert_eq!(
            count, 2,
            "[{name}] 同 (machine, session_id) 不同 owner 两行共存"
        );
        assert_eq!(a1.owner, "alice", "[{name}] 落库记录携带 owner");
        assert_eq!(b1.owner, "bob", "[{name}]");

        // 同 owner 重传 → 单行新 id；他人行不受波及
        let a2 = b
            .upsert_transcript_tristate_timed(&nt_owner("alice", "s-own", "alice 全量 v2"), None)
            .await
            .unwrap()
            .record;
        let count = b
            .unprocessed_transcripts(None, u32::MAX, false)
            .await
            .unwrap()
            .len();
        assert_eq!(count, 2, "[{name}] 同 owner 重传只替换本人行");
        assert_ne!(a1.id, a2.id, "[{name}] 重传应生成新 ULID");
        assert!(
            b.get_transcript(&a1.id).await.unwrap().is_none(),
            "[{name}] alice 旧行被删"
        );
        assert!(
            b.get_transcript(&b1.id).await.unwrap().is_some(),
            "[{name}] bob 行不受 alice 重传影响"
        );
    }
}

/// latest_transcript_for 的 owner 范围：两 owner 同 machine+session 各
/// 一行 → 按 owner 取对；他人查无 → None（双后端等价）。
#[tokio::test]
async fn latest_transcript_for_owner_scoped() {
    let h = harness().await;
    for (name, b) in &h.cases {
        b.upsert_transcript_tristate_timed(&nt_owner("alice", "s-os", "alice 最新"), None)
            .await
            .unwrap();
        b.upsert_transcript_tristate_timed(&nt_owner("bob", "s-os", "bob 最新"), None)
            .await
            .unwrap();
        let a = b
            .latest_transcript_for("alice", "mac1", "s-os")
            .await
            .unwrap()
            .unwrap_or_else(|| panic!("[{name}] alice 行应在"));
        assert_eq!(a.owner, "alice", "[{name}]");
        assert_eq!(a.content, "alice 最新", "[{name}]");
        let bo = b
            .latest_transcript_for("bob", "mac1", "s-os")
            .await
            .unwrap()
            .unwrap_or_else(|| panic!("[{name}] bob 行应在"));
        assert_eq!(bo.owner, "bob", "[{name}]");
        assert_eq!(bo.content, "bob 最新", "[{name}]");
        assert!(
            b.latest_transcript_for("carol", "mac1", "s-os")
                .await
                .unwrap()
                .is_none(),
            "[{name}] 他人（无行 owner）查无 → None"
        );
    }
}

#[tokio::test]

async fn unprocessed_transcripts_scans_by_ulid_order() {
    let h = harness().await;
    for (name, b) in &h.cases {
        // ULID 同毫秒内不保证字典序，插入间隔 2ms 确保时间戳递增
        let mut ids = Vec::new();
        for i in 0..3 {
            ids.push(
                b.upsert_transcript_tristate_timed(&nt(&format!("s{i}"), "内容"), None)
                    .await
                    .unwrap()
                    .record
                    .id,
            );
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let sids: Vec<&str> = ids.iter().map(String::as_str).collect();

        let all = b.unprocessed_transcripts(None, 10, false).await.unwrap();
        assert_eq!(
            all.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            sids,
            "[{name}] ULID 字典序 = 时间序"
        );

        let rest = b
            .unprocessed_transcripts(Some(sids[0]), 10, false)
            .await
            .unwrap();
        assert_eq!(
            rest.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            &sids[1..],
            "[{name}] 水位 = 第一条 → 剩余两条"
        );

        let one = b
            .unprocessed_transcripts(Some(sids[0]), 1, false)
            .await
            .unwrap();
        assert_eq!(one.len(), 1, "[{name}] limit 生效");
        assert_eq!(one[0].id, sids[1], "[{name}]");

        assert!(
            b.unprocessed_transcripts(Some(sids[2]), 10, false)
                .await
                .unwrap()
                .is_empty(),
            "[{name}] 水位 = 最后一条 → 空"
        );
    }
}

/// `transcript_owners`：DISTINCT owner 去重 + 字典序
/// 升序确定性排序（dream 编码级逐 owner 扫描的驱动面；排序口径见
/// trait 文档——各自字典序，collation 差异无正确性影响）；
/// 空表 → 空集。
#[tokio::test]
async fn transcript_owners_distinct_and_sorted() {
    let h = harness().await;
    for (name, b) in &h.cases {
        assert!(
            b.transcript_owners().await.unwrap().is_empty(),
            "[{name}] 空表 → 空集"
        );
        // 乱序插入（bob 先于 alice）+ bob 双会话：去重 + 字典序不依赖
        // 插入顺序与行数
        for (owner, session, content) in [
            ("bob", "s-1", "bob 会话一"),
            ("alice", "s-1", "alice 会话一"),
            ("bob", "s-2", "bob 会话二"),
            ("default", "s-1", "default 会话一"),
        ] {
            b.upsert_transcript_tristate_timed(&nt_owner(owner, session, content), None)
                .await
                .unwrap();
        }
        assert_eq!(
            b.transcript_owners().await.unwrap(),
            vec![
                "alice".to_string(),
                "bob".to_string(),
                "default".to_string()
            ],
            "[{name}] DISTINCT 去重 + owner 字典序升序"
        );
    }
}

// ---- sources 前缀判重 / 抽样 / 列表 ----

/// L0 输入窗口双后端等价：`(machine, session_id)` 去重语义（跨 machine
/// 的同 session_id 是两个会话）、`at` 降序（最新在前）、limit 截断、
/// 零 transcripts 空集。at 由 upsert 生成，插入间隔 2ms 保序。
/// 窗口按 owner 过滤（请求者本人最近 N；他人行不占名额）。
#[tokio::test]
async fn recent_session_transcripts_equivalent_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        assert!(
            b.recent_session_transcripts("default", 10)
                .await
                .unwrap()
                .is_empty(),
            "[{name}] 零 transcripts 应空集"
        );
        let mut recs = Vec::new();
        for (machine, session) in [
            ("mac-1", "s-a"),
            ("mac-2", "s-a"),
            ("mac-1", "s-b"),
            ("mac-1", "s-c"),
        ] {
            let mut t = nt(session, "内容占位");
            t.machine = machine.into();
            recs.push(
                b.upsert_transcript_tristate_timed(&t, None)
                    .await
                    .unwrap()
                    .record,
            );
            std::thread::sleep(std::time::Duration::from_millis(3));
        }
        // 全量：at 降序（最新在前），跨 machine 同 session_id 计两会话
        let all = b.recent_session_transcripts("default", 10).await.unwrap();
        let ids: Vec<&str> = all.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids.len(), 4, "[{name}] 四个 (machine, session) 组");
        assert_eq!(ids[0], recs[3].id, "[{name}] 最新在前");
        assert_eq!(ids[3], recs[0].id, "[{name}] 最旧在后");
        // at 序与返回序一致（降序）
        let ats: Vec<&str> = all.iter().map(|t| t.at.as_str()).collect();
        let mut sorted = ats.clone();
        sorted.sort_unstable();
        sorted.reverse();
        assert_eq!(ats, sorted, "[{name}] 返回序 = at 降序");
        // limit 截断：前 2 = 最新两会话
        let top2 = b.recent_session_transcripts("default", 2).await.unwrap();
        assert_eq!(
            top2.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            &ids[..2],
            "[{name}] limit 取最新前 N"
        );
        // owner 过滤——bob 两行（更新）不进 default 窗口、
        // 不占名额；bob 窗口只得本人会话（含同会话重捕获取最新）
        b.upsert_transcript_tristate_timed(&nt_owner("bob", "s-b1", "bob 第一版"), None)
            .await
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(3));
        let bob2 = b
            .upsert_transcript_tristate_timed(&nt_owner("bob", "s-b1", "bob 重捕获"), None)
            .await
            .unwrap()
            .record;
        let def_win = b.recent_session_transcripts("default", 10).await.unwrap();
        assert_eq!(
            def_win.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            ids,
            "[{name}] default 窗口不含 bob 行、名额不被占"
        );
        let bob_win = b.recent_session_transcripts("bob", 10).await.unwrap();
        assert_eq!(
            bob_win.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            &[bob2.id.as_str()],
            "[{name}] bob 窗口只含本人会话（重捕获取最新行）"
        );
        assert!(
            b.recent_session_transcripts("carol", 10)
                .await
                .unwrap()
                .is_empty(),
            "[{name}] 无本人行的 owner 空集"
        );
    }
}

// ---- list_transcripts——过滤栈 + q 子串 + 时间窗 + 分页 + 摘要投影 ----

/// 全参转录夹具（nt 固定 default/mac1/p 三段不够过滤矩阵用）。
fn nt_full(
    owner: &str,
    machine: &str,
    project: &str,
    session_id: &str,
    content: &str,
) -> NewTranscript {
    NewTranscript {
        owner: owner.into(),
        machine: machine.into(),
        project: project.into(),
        session_id: session_id.into(),
        agent: "claude-code".into(),
        content: content.into(),
        untrusted: false,
    }
}

/// list_transcripts 双后端等价：① 过滤矩阵（等值×4
/// 单独与组合）；② q 子串（命中/不命中、ASCII 大小写不敏感、`%`/`_`/
/// `\` 转义三态按字面）；③ 时间窗闭区间两界；④ 排序 at DESC + 同 at
/// id ASC；⑤ 分页翻页完整性；⑥ 摘要投影（excerpt 前 200 字符 /
/// content_len 字符数，中文按字符）；⑦ 空集。与 sqlite inline 同名
/// 用例逐断言等价。
#[tokio::test]
async fn list_transcripts_equivalent_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        // ⑦ 空集（空库）
        assert!(
            b.list_transcripts(&TranscriptFilter::default(), 10, 0)
                .await
                .unwrap()
                .is_empty(),
            "[{name}] 空库 → 空 vec"
        );

        // at 全部显式（upsert_transcript_tristate_timed 时间可控）；
        // r2/r3 同 at 锁并列 id ASC 确定性
        let up = |t: NewTranscript, at: &'static str| async move {
            b.upsert_transcript_tristate_timed(&t, Some(at))
                .await
                .unwrap()
                .record
        };
        let r1 = up(
            nt_full("default", "m1", "pA", "s1", "讨论 ABC 方案"),
            "2026-03-01T10:00:00Z",
        )
        .await;
        let r2 = up(
            nt_full("default", "m2", "pA", "s2", "进度 100% 完成"),
            "2026-03-02T10:00:00Z",
        )
        .await;
        let r3 = up(
            nt_full("default", "m1", "pB", "s3", "a_c 字面下划线"),
            "2026-03-02T10:00:00Z",
        )
        .await;
        let r4 = up(
            nt_full("bob", "m1", "pA", "s4", "bob 的私会话"),
            "2026-03-03T10:00:00Z",
        )
        .await;
        let r5 = up(
            nt_full("default", "m2", "pD", "s5", "纯度 100x 度量"),
            "2026-03-04T10:00:00Z",
        )
        .await;
        let r6 = up(
            nt_full("default", "m2", "pC", "s6", "abc 字面无下划线"),
            "2026-03-05T10:00:00Z",
        )
        .await;
        let r7 = up(
            nt_full("default", "m2", "pC", "s7", "路径 C:\\dir 文件"),
            "2026-03-06T10:00:00Z",
        )
        .await;
        let r8 = up(
            nt_full("default", "m2", "pC", "s8", "路径 C:dir 无反斜杠"),
            "2026-03-07T10:00:00Z",
        )
        .await;

        fn ids(rows: &[TranscriptSummary]) -> Vec<&str> {
            rows.iter().map(|r| r.id.as_str()).collect()
        }
        // async 闭包内借用参数的 future 不能逃出闭包框体——filter 按
        // 值捕获进 async move 块再取引用
        let call =
            |f: TranscriptFilter| async move { b.list_transcripts(&f, 50, 0).await.unwrap() };
        let flt = |owner: Option<&str>,
                   machine: Option<&str>,
                   session: Option<&str>,
                   project: Option<&str>,
                   query: Option<&str>| TranscriptFilter {
            owner: owner.map(Into::into),
            machine: machine.map(Into::into),
            session_id: session.map(Into::into),
            project: project.map(Into::into),
            query: query.map(Into::into),
            range: None,
            include_purged: false,
        };

        // ⑦ 空集：无命中 owner → 空 vec
        assert!(
            call(flt(Some("nobody"), None, None, None, None))
                .await
                .is_empty(),
            "[{name}] 无命中过滤 → 空集"
        );

        // ④ 排序：at DESC；r2/r3 同 at → id ASC（ULID 生成序不保证
        // 字典序，期望序按实际 id 排序算出）
        let mut tie = [r2.id.clone(), r3.id.clone()];
        tie.sort();
        let full = call(TranscriptFilter::default()).await;
        assert_eq!(
            ids(&full),
            vec![
                r8.id.as_str(),
                r7.id.as_str(),
                r6.id.as_str(),
                r5.id.as_str(),
                r4.id.as_str(),
                tie[0].as_str(),
                tie[1].as_str(),
                r1.id.as_str(),
            ],
            "[{name}] 全量 = at DESC，同 at 并列按 id ASC"
        );

        // ① 过滤矩阵：等值×4 单独与组合命中
        assert_eq!(
            ids(&call(flt(Some("bob"), None, None, None, None)).await),
            vec![r4.id.as_str()],
            "[{name}] owner 过滤"
        );
        assert_eq!(
            ids(&call(flt(None, Some("m1"), None, None, None)).await),
            vec![r4.id.as_str(), r3.id.as_str(), r1.id.as_str()],
            "[{name}] machine 过滤"
        );
        assert_eq!(
            ids(&call(flt(None, None, Some("s2"), None, None)).await),
            vec![r2.id.as_str()],
            "[{name}] session_id 过滤"
        );
        assert_eq!(
            ids(&call(flt(None, None, None, Some("pB"), None)).await),
            vec![r3.id.as_str()],
            "[{name}] project 过滤"
        );
        assert_eq!(
            ids(&call(flt(Some("default"), Some("m1"), None, None, None)).await),
            vec![r3.id.as_str(), r1.id.as_str()],
            "[{name}] owner+machine 组合"
        );

        // ② q 子串：命中 / 不命中 / ASCII 大小写不敏感（双向）
        assert_eq!(
            ids(&call(flt(None, None, None, None, Some("ABC"))).await),
            vec![r6.id.as_str(), r1.id.as_str()],
            "[{name}] q=ABC 命中 content ABC（r1）与 abc（r6）——大小写不敏感（at DESC 序）"
        );
        assert_eq!(
            ids(&call(flt(None, None, None, None, Some("abc"))).await),
            vec![r6.id.as_str(), r1.id.as_str()],
            "[{name}] q=abc 同上（反向：小写查大写）"
        );
        assert!(
            call(flt(None, None, None, None, Some("xyz")))
                .await
                .is_empty(),
            "[{name}] q 不命中 → 空集"
        );

        // ② 转义三态：`%` 按字面（q "100%" 只命中字面 "100%"，不当通配）
        assert_eq!(
            ids(&call(flt(None, None, None, None, Some("100%"))).await),
            vec![r2.id.as_str()],
            "[{name}] q=100% 命中字面 100%（r5 的 100x 不命中——% 非通配）"
        );
        // ② `_` 按字面（q "a_c" 只匹配字面 a_c，不匹配 abc）
        assert_eq!(
            ids(&call(flt(None, None, None, None, Some("a_c"))).await),
            vec![r3.id.as_str()],
            "[{name}] q=a_c 只命中字面 a_c（r6 的 abc 不命中——_ 非单字符通配）"
        );
        // ② `\` 按字面（q 含反斜杠命中字面 C:\dir；未被吞成转义符）
        assert_eq!(
            ids(&call(flt(None, None, None, None, Some("C:\\dir"))).await),
            vec![r7.id.as_str()],
            "[{name}] q=C:\\dir 命中字面反斜杠（r8 的 C:dir 不命中）"
        );

        // ③ 时间窗闭区间：at == since / at == until 均命中
        let win = TimeRange::parse_opt(Some("2026-03-02T10:00:00Z"), Some("2026-03-03T10:00:00Z"))
            .unwrap()
            .unwrap();
        let rows = call(TranscriptFilter {
            range: Some(win),
            include_purged: false,
            ..Default::default()
        })
        .await;
        assert_eq!(
            ids(&rows),
            vec![r4.id.as_str(), tie[0].as_str(), tie[1].as_str()],
            "[{name}] 闭区间：r2/r3（at == since）与 r4（at == until）均命中"
        );
        let since_only = TimeRange::parse_opt(Some("2026-03-02T10:00:00Z"), None)
            .unwrap()
            .unwrap();
        assert_eq!(
            ids(&call(TranscriptFilter {
                range: Some(since_only),
                include_purged: false,
                ..Default::default()
            })
            .await)
            .len(),
            7,
            "[{name}] 仅下界：r1（at < since）排除，含 == since 的 r2/r3"
        );
        let until_only = TimeRange::parse_opt(None, Some("2026-03-01T10:00:00Z"))
            .unwrap()
            .unwrap();
        assert_eq!(
            ids(&call(TranscriptFilter {
                range: Some(until_only),
                include_purged: false,
                ..Default::default()
            })
            .await),
            vec![r1.id.as_str()],
            "[{name}] 仅上界：只留 at <= until（r1 == until 命中）"
        );

        // ⑤ 分页：pC 三行（r8/r7/r6）limit 2 offset 0/2 翻页完整
        let page1 = call(flt(None, None, None, Some("pC"), None)).await;
        assert_eq!(page1.len(), 3, "[{name}] pC 共三行");
        let p1 = b
            .list_transcripts(&flt(None, None, None, Some("pC"), None), 2, 0)
            .await
            .unwrap();
        let p2 = b
            .list_transcripts(&flt(None, None, None, Some("pC"), None), 2, 2)
            .await
            .unwrap();
        assert_eq!(ids(&p1), &ids(&page1)[..2], "[{name}] 第一页 = 前两行");
        assert_eq!(ids(&p2), &ids(&page1)[2..], "[{name}] 第二页 = 余下一行");
        assert_eq!(p1.len() + p2.len(), 3, "[{name}] 翻页并集完整无重叠");
    }
}

/// 摘要投影双后端等价：excerpt = 前 200 字符、content_len =
/// 字符数（中文按字符非字节）；短内容原样。
#[tokio::test]
async fn list_transcripts_summary_projection_equivalent_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let long_en = "x".repeat(300);
        let long_zh = "汉".repeat(300);
        // async 块按值捕获参数（借用逃出闭包框体不可编译）
        let up = |session: &'static str, content: String, at: &'static str| async move {
            let t = nt_full("default", "m1", "p", session, &content);
            b.upsert_transcript_tristate_timed(&t, Some(at))
                .await
                .unwrap()
        };
        up("s-en", long_en, "2026-03-01T00:00:00Z").await;
        up("s-zh", long_zh, "2026-03-02T00:00:00Z").await;
        up("s-short", "短内容".into(), "2026-03-03T00:00:00Z").await;
        // untrusted 行的列表位投影（读面照常 + additive 位）
        let mut ext = nt_full("default", "m1", "p", "s-ext", "粘贴的外部网文");
        ext.untrusted = true;
        b.upsert_transcript_tristate_timed(&ext, Some("2026-03-04T00:00:00Z"))
            .await
            .unwrap();

        let rows = b
            .list_transcripts(&TranscriptFilter::default(), 10, 0)
            .await
            .unwrap();
        assert_eq!(rows.len(), 4, "[{name}] 四行");
        let by = |session: &str| {
            rows.iter()
                .find(|r| r.session_id == session)
                .unwrap_or_else(|| panic!("[{name}] 缺 {session} 行"))
        };
        let en = by("s-en");
        assert_eq!(
            en.excerpt,
            "x".repeat(200),
            "[{name}] ASCII excerpt = 前 200 字符"
        );
        assert_eq!(en.excerpt.len(), 200);
        assert_eq!(en.content_len, 300, "[{name}] content_len = 字符数");
        let zh = by("s-zh");
        assert_eq!(
            zh.excerpt,
            "汉".repeat(200),
            "[{name}] 中文 excerpt = 前 200 字符"
        );
        assert_eq!(zh.excerpt.chars().count(), 200, "[{name}] 中文按字符非字节");
        assert_eq!(
            zh.content_len, 300,
            "[{name}] 300 个汉字 content_len == 300"
        );
        let short = by("s-short");
        assert_eq!(short.excerpt, "短内容", "[{name}] 短内容 excerpt 原样");
        assert_eq!(short.content_len, 3, "[{name}] 短内容 content_len = 字符数");
        // untrusted 位——untrusted 行 true、缺省行 false
        assert!(by("s-ext").untrusted, "[{name}] untrusted 行回 true 位");
        assert!(
            rows.iter().all(|r| !r.untrusted || r.session_id == "s-ext"),
            "[{name}] 其余行 false 位（缺省零漂移）"
        );
    }
}

// ---- export_user_data——per-user 导出投影 ----

/// get_transcripts_by_ids 双后端等价——在场行命中、缺席 id
/// 静默缺席（混合集只回在场行）、空集不触库；**占位段行**（T1 形态：
/// machine/session_id NULL）行 decode 单行容错跳过不 Err（控制器
/// 裁定：不让一条坏行炸检索）。
#[tokio::test]
async fn get_transcripts_by_ids_equivalent_across_backends() {
    let h = harness().await;
    for (name, store) in h.cases {
        let t = store
            .upsert_transcript_tristate_timed(&nt_owner("o1", "s-w001", "蓝绿发布的段正文"), None)
            .await
            .unwrap()
            .record;
        let got = store
            .get_transcripts_by_ids(std::slice::from_ref(&t.id))
            .await
            .unwrap();
        assert_eq!(got.len(), 1, "[{name}] 在场行命中");
        assert_eq!(
            (got[0].id.as_str(), got[0].session_id.as_str()),
            (t.id.as_str(), "s-w001")
        );
        // 缺席 id 静默缺席（fail-closed 由调用方处理）
        let mixed = store
            .get_transcripts_by_ids(&[t.id.clone(), "nope".into()])
            .await
            .unwrap();
        assert_eq!(mixed.len(), 1, "[{name}] 混合集只回在场行");
        // 空集不触库
        assert!(
            store.get_transcripts_by_ids(&[]).await.unwrap().is_empty(),
            "[{name}] 空集空转"
        );
        // 占位段行（knn 可命中但无元数据）：decode 容错跳过不 Err
        store
            .transcript_upsert_vec("ph-t3", &[0.1, 0.9])
            .await
            .unwrap();
        let rows = store
            .get_transcripts_by_ids(&["ph-t3".to_string()])
            .await
            .unwrap();
        assert!(rows.is_empty(), "[{name}] 占位段行应被容错跳过");
    }
}

/// transcript_neighbors 双后端等价——±w 闭窗按 **w 数值**升序
/// （`-w2` < `-w10`，字典序不保数值序）、不含自身、窗界饱和；跨会话
/// 键隔离 + 跨 owner/异 machine 同 session_id 锚定主段身份（fix-1
/// 他组段不混出）；adjacent=0 / 非 ingest 段形态（无 `-w`
/// 分量 / 末位非数字）→ 空不触库。
#[tokio::test]
async fn transcript_neighbors_equivalent_across_backends() {
    let h = harness().await;
    for (name, store) in h.cases {
        // 数值序锚：w2/w6/w10（字典序 "k-w10" < "k-w2" 与数值序相反）
        for (sid, content) in [("k-w2", "第二窗"), ("k-w6", "第六窗"), ("k-w10", "第十窗")]
        {
            store
                .upsert_transcript_tristate_timed(&nt_owner("o1", sid, content), None)
                .await
                .unwrap();
        }
        let n = store
            .transcript_neighbors("k-w6", "o1", "mac1", 4)
            .await
            .unwrap();
        let got: Vec<&str> = n.iter().map(|r| r.session_id.as_str()).collect();
        assert_eq!(got, vec!["k-w2", "k-w10"], "[{name}] ±4 窗按 w 数值升序");
        // 窗内无相邻段（键域唯一段）：空
        assert!(
            store
                .transcript_neighbors("k-w2", "o1", "mac1", 1)
                .await
                .unwrap()
                .is_empty(),
            "[{name}] ±1 窗无相邻段"
        );
        // adjacent = 0 / 非 ingest 段形态：空（不触库）
        assert!(
            store
                .transcript_neighbors("k-w6", "o1", "mac1", 0)
                .await
                .unwrap()
                .is_empty(),
            "[{name}] adjacent=0 空转"
        );
        for plain in ["plain", "x-wiki", "k-"] {
            assert!(
                store
                    .transcript_neighbors(plain, "o1", "mac1", 2)
                    .await
                    .unwrap()
                    .is_empty(),
                "[{name}] 非 {{key}}-w{{nnn}} 形态不扩（{plain}）"
            );
        }
        // 跨会话键隔离：他会话同窗号不混入
        store
            .upsert_transcript_tristate_timed(&nt_owner("o1", "t-w5", "他会话第五窗"), None)
            .await
            .unwrap();
        let n = store
            .transcript_neighbors("k-w6", "o1", "mac1", 1)
            .await
            .unwrap();
        assert!(n.is_empty(), "[{name}] 跨会话不扩：{n:?}");
        // 同 owner 异 machine 不混入；异 machine 锚定取本机段
        store
            .upsert_transcript_tristate_timed(
                &NewTranscript {
                    owner: "o1".into(),
                    machine: "mac2".into(),
                    ..nt("k-w7", "异机第七窗")
                },
                None,
            )
            .await
            .unwrap();
        let n = store
            .transcript_neighbors("k-w6", "o1", "mac1", 1)
            .await
            .unwrap();
        assert!(n.is_empty(), "[{name}] 同 owner 异 machine 不混入：{n:?}");
        let n = store
            .transcript_neighbors("k-w6", "o1", "mac2", 1)
            .await
            .unwrap();
        let got: Vec<&str> = n.iter().map(|r| r.session_id.as_str()).collect();
        assert_eq!(got, vec!["k-w7"], "[{name}] 异 machine 锚定取本机段");
        // 跨 owner 同 session_id 碰撞：锚定主段
        // (owner, machine)——dup-w002 双 owner 各一行，各自邻查只含
        // 本 owner 组段，他组不混出
        for (owner, sid) in [
            ("o1", "dup-w001"),
            ("o1", "dup-w002"),
            ("o2", "dup-w002"),
            ("o2", "dup-w003"),
        ] {
            store
                .upsert_transcript_tristate_timed(&nt_owner(owner, sid, "碰撞段"), None)
                .await
                .unwrap();
        }
        for (owner, expect) in [("o1", "dup-w001"), ("o2", "dup-w003")] {
            let n = store
                .transcript_neighbors("dup-w002", owner, "mac1", 1)
                .await
                .unwrap();
            let got: Vec<&str> = n.iter().map(|r| r.session_id.as_str()).collect();
            let owners: Vec<&str> = n.iter().map(|r| r.owner.as_str()).collect();
            assert_eq!(got, vec![expect], "[{name}] {owner} 锚定取本组段：{n:?}");
            assert_eq!(owners, vec![owner], "[{name}] 他 owner 段不混出");
        }
    }
}
