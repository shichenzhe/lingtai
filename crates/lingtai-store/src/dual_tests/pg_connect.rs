//! PG 连接/守卫/快照/DSN 卫生用例。

use super::harness::*;
use crate::pg::{
    Bm25Backend, GuardProbeFail, PG_GUARD, PgStore, SERVE_GUARD_ADVISORY_KEY, dsn_password,
    redact_dsn, strip_dsn_password,
};
use sqlx::postgres::PgPoolOptions;
use std::sync::Arc;

/// 快照/恢复工具可用性（缺省 PATH，可经 PG_DUMP_BIN/PG_RESTORE_BIN 覆盖）。
fn dump_bin() -> String {
    std::env::var("PG_DUMP_BIN").unwrap_or_else(|_| "pg_dump".into())
}

fn tool_runs(bin: &str) -> bool {
    std::process::Command::new(bin)
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

// ---- 基础读写（断言集移植自 sqlite.rs 单测，经 trait 面） ----

#[tokio::test]
async fn snapshot_file_exists_nonempty() {
    let h = harness().await;
    let dir = tempfile::tempdir().unwrap();
    let dst = dir.path().join("snap.out");
    for (name, b) in &h.cases {
        if *name == "pg" && !tool_runs(&dump_bin()) {
            eprintln!(
                "skip-warn [pg]: pg_dump（{}）不可用，快照断言跳过；\
                 可 brew install libpq 并把 bin 加入 PATH 或设 PG_DUMP_BIN",
                dump_bin()
            );
            continue;
        }
        b.add_memory(&nm("快照非空断言正文")).await.unwrap();
        b.snapshot_to(&dst).await.unwrap();
        let meta = std::fs::metadata(&dst).unwrap();
        assert!(meta.is_file() && meta.len() > 0, "[{name}] 快照应落盘非空");
    }
}

// ---- PG 独有：迁移双轨 / 维度 / pg_dump 恢复 ----

/// serve 单写者守卫——connect 成功即持有 session 级
/// advisory lock（专用守卫连接长存 PgStore，drop 即释放）。四断言：
/// ①同 DSN 第二个 connect → 明确报错（含 key 十六进制与「多实例
/// 各自独立库」指引，fail-fast 不静默）；②守卫持有期间
/// 业务查询照常（池可借还——守卫只占一连接）；③Clone
/// 共享守卫（preflight ①：Arc 守卫唯一，drop 原件后锁仍在，克隆
/// 不二次加锁不破坏唯一性）；④drop 最后句柄 → session 锁随连接
/// 释放 → 重连成功（bounded 轮询吸收池异步归还的毫秒级窗口——
/// 生产路径无重试；轮询仅测试侧确定性）。
#[tokio::test]
async fn pg_serve_guard_advisory_lock_single_writer() {
    let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，守卫用例跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    let s = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
        .await
        .unwrap();
    s.truncate_for_test().await.unwrap();

    // 前置实证：connect 成功 = 守卫 session 真持锁（pg_locks 可见，
    // i64 单参形态 classid:objid = key 高 32 位:低 32 位、objsubid = 1）。
    // 库过滤：pg_locks 为实例级视图——单容器两库矩阵（AGE 库退出矩阵后）
    // 下它库（pgsearch 夹具，独立互斥锁）同键守卫行同样可见，
    // 不过滤则并行跑用例时计数虚高（held=2 假红）；advisory 行的
    // database 列 = 取锁会话所在库 OID，按当前库收口。
    let held: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' \
         AND objsubid = 1 AND (classid::bigint << 32 | objid::bigint) = $1 \
         AND database = (SELECT oid FROM pg_database \
                         WHERE datname = current_database())",
    )
    .bind(SERVE_GUARD_ADVISORY_KEY)
    .fetch_one(&s.pool)
    .await
    .unwrap();
    assert_eq!(held, 1, "connect 成功即应持有 session advisory lock");

    // ② 守卫在持（max_pool=2 中 1 条为守卫）：两路并发业务查询仍可
    // 借还完成（余 1 条连接串行化，不死锁不失败）
    let anchor = nm("守卫持有期间的并发写锚点");
    let (w, r) = tokio::join!(
        s.add_memory(&anchor),
        s.list_memories(None, None, None, None, None, 10, 0),
    );
    w.unwrap();
    assert_eq!(r.unwrap().len(), 1, "守卫持有期间池照常借还");

    // ① 同 DSN 第二实例：try-lock false → 明确报错
    let err = match PgStore::connect(&dsn, 2, Bm25Backend::Tantivy).await {
        Ok(_) => panic!("第二实例必须被 advisory lock 拒绝（单写者）"),
        Err(e) => e,
    };
    let msg = format!("{err:#}");
    assert!(msg.contains("advisory lock"), "应点名 advisory lock：{msg}");
    assert!(
        msg.contains(&format!("{SERVE_GUARD_ADVISORY_KEY:#x}")),
        "应含守卫 key 十六进制 {SERVE_GUARD_ADVISORY_KEY:#x}：{msg}"
    );
    assert!(
        msg.contains("另一调度器持有者"),
        "应说明锁被另一调度器持有者持有（降位语义）：{msg}"
    );
    assert!(
        msg.contains("api 副本"),
        "应说明 api 副本不持锁可并存：{msg}"
    );
    assert!(msg.contains("独立"), "应给多实例独立库指引：{msg}");
    // 持锁诊断回归锁：诊断在场时 pid 必为真实非 0 值（pg_locks.pid 列
    // 为 int4，以 i64 解码必失败被 unwrap_or 吞成 0——本测试环境的库
    // owner 可见 pg_stat_activity，holders 应在场；极端权限下诊断行
    // 整体缺席时不误伤）
    if let Some(i) = msg.find("持锁会话 pid ") {
        let digits: String = msg[i + "持锁会话 pid ".len()..]
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        let pid: i32 = digits.parse().unwrap_or(0);
        assert!(pid > 0, "持锁会话 pid 不得解码失真为 0：{msg}");
    }

    // ③ Clone 共享守卫：drop 原件后锁仍在（连接唯一，克隆不二次加锁）
    let s2 = s.clone();
    drop(s);
    match PgStore::connect(&dsn, 2, Bm25Backend::Tantivy).await {
        Ok(_) => panic!("Clone 语义不得破坏守卫唯一性（drop 原件后锁应仍在）"),
        Err(e) => assert!(
            format!("{e:#}").contains("advisory lock"),
            "仍应报 advisory lock：{e:#}"
        ),
    }

    // ④ drop 最后句柄 → session 锁释放 → 重连成功（≤10s 轮询）
    drop(s2);
    let mut s3 = None;
    let mut last_err = String::new();
    for _ in 0..100 {
        match PgStore::connect(&dsn, 2, Bm25Backend::Tantivy).await {
            Ok(store) => {
                s3 = Some(store);
                break;
            }
            Err(e) => {
                last_err = format!("{e:#}");
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        }
    }
    let s3 = s3.unwrap_or_else(|| {
        panic!("drop 最后句柄后 10s 内应可重获守卫（session 锁应已释放）；last: {last_err}")
    });
    // 重获后守卫语义完整：新实例又持有——第五次 connect 仍被拒
    assert!(
        PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
            .await
            .is_err(),
        "重获守卫后单写者互斥应再次生效"
    );
    drop(s3);
}

/// unguarded 连接不取守卫——同库可并存多个 unguarded
/// 句柄，且不阻碍后续 guarded 连接取锁；guarded 第二实例照旧 fail-fast
/// （语义为「一库一调度器持有者」而非「一库一 serve」）。
#[tokio::test]
async fn pg_unguarded_connect_skips_advisory_lock() {
    let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，unguarded 用例跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    let a = PgStore::connect_with_pool_unguarded(&dsn, 2, 2, Bm25Backend::Tantivy)
        .await
        .unwrap();
    let b = PgStore::connect_with_pool_unguarded(&dsn, 2, 2, Bm25Backend::Tantivy)
        .await
        .unwrap();
    // 两路 unguarded 并存后 guarded 仍可取锁（unguarded 不持锁
    // 不占守卫连接——「不阻碍」实证）
    let g = PgStore::connect_with_pool(&dsn, 2, 2, Bm25Backend::Tantivy)
        .await
        .unwrap();
    // guarded 仍互斥：第二个 guarded 失败（既有行为不回归）
    let g2 = PgStore::connect_with_pool(&dsn, 2, 2, Bm25Backend::Tantivy).await;
    assert!(g2.is_err(), "第二 guarded 必须 fail-fast（不回归）");
    drop((a, b, g));
}

// ---- 守卫连接 split-brain 探活 ----

/// 探活失败回调的测试收集形态（生产闭包 error! + exit(1)
/// 由 serve 注入——测试绑 channel 发送，锁定判定逻辑而非 exit 本身）。
fn probe_rx() -> (GuardProbeFail, tokio::sync::mpsc::UnboundedReceiver<String>) {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    (
        Arc::new(move |msg: &str| {
            let _ = tx.send(msg.to_string());
        }),
        rx,
    )
}

/// 守卫会话 pid（经池连接查 pg_locks×pg_stat_activity——持锁
/// 诊断 SQL 同款谓词 + 库过滤；pid 列 int4）。
async fn guard_pid(s: &PgStore) -> i32 {
    sqlx::query_scalar(
        "SELECT a.pid FROM pg_locks l JOIN pg_stat_activity a ON a.pid = l.pid \
         WHERE l.locktype = 'advisory' AND l.objsubid = 1 \
         AND (l.classid::bigint << 32 | l.objid::bigint) = $1 \
         AND a.datname = current_database()",
    )
    .bind(SERVE_GUARD_ADVISORY_KEY)
    .fetch_one(&s.pool)
    .await
    .unwrap()
}

/// 守卫会话最近查询文本（pg_stat_activity.query：空闲会话显示最后
/// 一条——「探针查询确经守卫连接自身发生」的观测面）。
async fn guard_last_query(s: &PgStore, pid: i32) -> String {
    sqlx::query_scalar("SELECT query FROM pg_stat_activity WHERE pid = $1")
        .bind(pid)
        .fetch_optional(&s.pool)
        .await
        .unwrap()
        .unwrap_or_default()
}

/// 守卫获取短窗口重试——半开连接残留（测试进程被杀
/// 后 colima 代理断开延迟，守卫锁滞留秒级自灭型）在容忍窗口内被
/// 吸收；真双调度器冲突仍得明确报错（不无限等不自旋
/// 保留——窗口缺省 2000ms，env `LINGTAI_TEST_GUARD_RETRY_WINDOW_MS`
/// 注入仅供测试快跑）。瞬态臂：独立连接持锁 800ms 后释放，connect
/// 应在窗口内成功（红态 = 既有实现立即 bail）。
#[tokio::test]
async fn pg_guard_retry_window_absorbs_transient_holder() {
    let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，守卫重试瞬态臂跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    let holder = PgPoolOptions::new()
        .max_connections(1)
        .connect(&dsn)
        .await
        .unwrap();
    // 阻塞式 session 锁（连接绑定），800ms 后显式释放 + 池关闭
    sqlx::query("SELECT pg_advisory_lock($1)")
        .bind(SERVE_GUARD_ADVISORY_KEY)
        .execute(&holder)
        .await
        .unwrap();
    let h2 = holder.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(800)).await;
        let _ = sqlx::query("SELECT pg_advisory_unlock($1)")
            .bind(SERVE_GUARD_ADVISORY_KEY)
            .execute(&h2)
            .await;
        h2.close().await;
    });
    let s = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy).await;
    assert!(
        s.is_ok(),
        "瞬态持锁（800ms 自灭型）应在重试窗口内被吸收，实际：{:?}",
        s.err()
    );
}

/// 超窗臂：窗口注入 400ms、持锁 1.5s（真冲突形态）→
/// connect 仍 fail-fast 明确报错，文案含持锁诊断与重试注记。
#[tokio::test]
async fn pg_guard_retry_window_exhausted_still_fails_fast() {
    let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，守卫重试超窗臂跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    // edition 2024 起 set_var/remove_var 为 unsafe：set/remove 都在
    // PG_GUARD 临界区内（瞬态臂缺省窗口读不受泄漏——并行臂取锁时
    // env 已清理），无并发 env 竞态。
    unsafe { std::env::set_var("LINGTAI_TEST_GUARD_RETRY_WINDOW_MS", "400") };
    let holder = PgPoolOptions::new()
        .max_connections(1)
        .connect(&dsn)
        .await
        .unwrap();
    sqlx::query("SELECT pg_advisory_lock($1)")
        .bind(SERVE_GUARD_ADVISORY_KEY)
        .execute(&holder)
        .await
        .unwrap();
    let h2 = holder.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        let _ = sqlx::query("SELECT pg_advisory_unlock($1)")
            .bind(SERVE_GUARD_ADVISORY_KEY)
            .execute(&h2)
            .await;
        h2.close().await;
    });
    let err = match PgStore::connect(&dsn, 2, Bm25Backend::Tantivy).await {
        Err(e) => e,
        Ok(_) => panic!("超窗持锁应仍 fail-fast 报错"),
    };
    let msg = err.to_string();
    assert!(msg.contains("被占"), "文案含既有明确诊断：{msg}");
    assert!(msg.contains("已重试"), "文案含窗口耗尽重试注记：{msg}");
    unsafe { std::env::remove_var("LINGTAI_TEST_GUARD_RETRY_WINDOW_MS") };
}

/// ①正常态：1s 周期跑三拍（tokio interval 首拍立即）零回调零
/// 日志；正控制——探针查询确经守卫会话自身发生（同连接
/// 探活），防「零任务假绿」。
#[tokio::test]
async fn pg_guard_probe_healthy_cycles_silent() {
    let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，探活用例跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    let s = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
        .await
        .unwrap();
    let (cb, mut rx) = probe_rx();
    let probe = s
        .spawn_guard_probe(1, cb)
        .expect("secs>0 应 spawn 探活任务");
    // 三拍观测窗（t=0 首拍立即 / ≈1s / ≈2s），2.4s 收尾落在末拍后
    tokio::time::sleep(std::time::Duration::from_millis(2400)).await;
    let q = guard_last_query(&s, guard_pid(&s).await).await;
    assert!(
        q.contains("pg_locks") && q.contains("advisory"),
        "探针查询应经守卫会话自身发生（pg_stat_activity 最近查询：{q:?}）"
    );
    assert!(
        rx.try_recv().is_err(),
        "健康守卫三拍内零回调（探活不得误报 split-brain）"
    );
    // 测试自理任务生命周期（生产语义：任务随进程存续）
    probe.abort();
}

/// ②掐断等价类：`pg_terminate_backend` 杀守卫会话
/// （模拟 idle_session_timeout/NAT 静默掐断）→ 下一拍回调触发，
/// 文案含 advisory/split-brain/失联与排查指引。
#[tokio::test]
async fn pg_guard_probe_terminated_backend_fires_fail_closed() {
    let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，探活用例跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    let s = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
        .await
        .unwrap();
    let (cb, mut rx) = probe_rx();
    let probe = s
        .spawn_guard_probe(1, cb)
        .expect("secs>0 应 spawn 探活任务");
    // 首拍健康通过（掐断前的阴性对照）
    tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
    assert!(rx.try_recv().is_err(), "掐断前健康拍不得误报");
    let pid = guard_pid(&s).await;
    let killed: bool = sqlx::query_scalar("SELECT pg_terminate_backend($1)")
        .bind(pid)
        .fetch_one(&s.pool)
        .await
        .unwrap();
    assert!(killed, "守卫会话（pid {pid}）应被掐断");
    let msg = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
        .await
        .expect("掐断后下一拍（≤1s 周期）应触发 fail-closed 回调")
        .unwrap();
    assert!(msg.contains("advisory"), "文案应点名 advisory：{msg}");
    assert!(
        msg.contains("split-brain"),
        "文案应说明 split-brain 风险：{msg}"
    );
    assert!(msg.contains("失联"), "Err 分支应点名守卫连接失联：{msg}");
    assert!(
        msg.contains("idle_session_timeout"),
        "文案应含 idle_session_timeout 排查指引：{msg}"
    );
    probe.abort();
}

/// ③锁丢失（连接活）独立路径：经守卫连接**自身会话**执行
/// `pg_advisory_unlock`（同会话解锁合法——跨会话不可解已证，
/// 故无需 mock SQL 层即可真构造「连接活但锁无」态）→ 下一拍查询
/// 成功但零行 → 回调触发。文案点名「锁不在」——与②的「失联」Err
/// 分支区分（Ok(None) 分支），两路判定各自有回归锁。
#[tokio::test]
async fn pg_guard_probe_lock_lost_with_live_connection_fires() {
    let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，探活用例跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    let s = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
        .await
        .unwrap();
    let (cb, mut rx) = probe_rx();
    let probe = s
        .spawn_guard_probe(1, cb)
        .expect("secs>0 应 spawn 探活任务");
    tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
    assert!(rx.try_recv().is_err(), "解锁前健康拍不得误报");
    {
        // 独占借用守卫连接（探活任务的同一把锁——interval 拍间空闲，
        // 借用零竞争）：同会话解锁，构造连接活/锁无
        let mut guard = s
            ._guard
            .as_ref()
            .expect("guarded connect 应持守卫（本用例前置）")
            .lock()
            .await;
        let unlocked: bool = sqlx::query_scalar("SELECT pg_advisory_unlock($1)")
            .bind(SERVE_GUARD_ADVISORY_KEY)
            .fetch_one(&mut **guard)
            .await
            .unwrap();
        assert!(unlocked, "同会话 pg_advisory_unlock 应成功");
    }
    let msg = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
        .await
        .expect("锁丢失后下一拍应触发 fail-closed 回调")
        .unwrap();
    assert!(
        msg.contains("锁不在"),
        "Ok(None) 分支应点名锁不在（与②失联分支区分）：{msg}"
    );
    assert!(msg.contains("advisory"), "文案应点名 advisory：{msg}");
    assert!(
        msg.contains("split-brain"),
        "文案应说明 split-brain 风险：{msg}"
    );
    probe.abort();
}

/// ④secs=0 逃生舱：结构断言（不 spawn——None）+ 行为断言
/// （守卫会话零探针查询：pg_stat_activity 最近查询保持取锁语句）。
#[tokio::test]
async fn pg_guard_probe_disabled_spawns_nothing() {
    let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，探活用例跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    let s = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
        .await
        .unwrap();
    let (cb, mut rx) = probe_rx();
    assert!(
        s.spawn_guard_probe(0, cb).is_none(),
        "secs=0 不得 spawn 探活任务（guard_probe_secs 逃生舱）"
    );
    tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
    let q = guard_last_query(&s, guard_pid(&s).await).await;
    assert!(
        q.contains("pg_try_advisory_lock"),
        "secs=0 守卫会话不得出现探针查询（最近查询应为取锁语句：{q:?}）"
    );
    assert!(rx.try_recv().is_err(), "零任务零回调");
}

/// 无 vector 扩展的库 connect → 明确报错（不静默降级）。
/// 容器 lingtai_noext scratch 库 + 无权角色 lingtai_ro 实测
/// （pgvector/pgvector 镜像内扩展文件常在，`lingtai` 超管能自行
/// CREATE EXTENSION——真"不可用"场景须以无 CREATE 权限角色复现：
/// `CREATE EXTENSION` → permission denied → connect 的扩展缺失报错）。
#[tokio::test]
async fn pg_connect_fails_without_vector_extension() {
    let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，扩展缺失用例跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    // 库名段 → lingtai_noext；凭据 → lingtai_ro（测试环境预备：
    // 仅 CONNECT 权限角色，CREATE EXTENSION 必被服务端拒绝）
    let (base, creds_ok) = match dsn.rfind('/') {
        Some(i) => (
            format!("{}/lingtai_noext", &dsn[..i]),
            dsn.contains("lingtai:lingtai@"),
        ),
        None => panic!("LINGTAI_TEST_PG_DSN 非预期 URL 形：{dsn}"),
    };
    if !creds_ok {
        eprintln!(
            "skip-warn: LINGTAI_TEST_PG_DSN 凭据非 lingtai:lingtai，\
                   无权角色派生不出，扩展缺失用例跳过"
        );
        return;
    }
    let noext = base.replacen("lingtai:lingtai@", "lingtai_ro:lingtai_ro@", 1);
    let err = match PgStore::connect(&noext, 2, Bm25Backend::Tantivy).await {
        Ok(_) => panic!("无 vector 扩展（无权角色）的库必须 connect 报错"),
        Err(e) => e,
    };
    let msg = format!("{err:#}");
    assert!(
        msg.contains("vector 扩展不可用") && msg.contains("pgvector"),
        "扩展缺失应明确报错：{msg}"
    );
}

/// pg_search 扩展缺失分支的容器级锚定——
/// 原 15436（pgvector 镜像：vector 在、pg_search 控制文件不存在）+
/// 缺省 `Bm25Backend::PgSearch` connect → 三形态部署指引文案报错
/// （不静默回退）。镜像 vector 缺失用例；错误发生在 migrate 之前，
/// 不对共享库留任何副作用。
///
/// 2026-11-24 布局修订（单容器三库 @15436）：环境守卫**前置到 connect
/// 之前**——先经维护库（`postgres` 库）独立连接查 `pg_available_extensions`
/// 再决定跳过。原实现 connect 成功后才查，在 pg_search 全局可用的实例
/// （lingtai-pg17-all 三合一）上会以 PgSearch 模式完成整套迁移，把
/// `idx_memories_bm25` 留在 tantivy 逃生舱库（lingtai_tantivy）里，
/// 污染 `pgsearch_index_created_and_self_heals` 尾段的「逃生舱不建
/// 索引」对照断言（实测假红）。前置探测不触业务库，跳过即零副作用。
#[tokio::test]
async fn pg_connect_fails_without_pg_search_extension() {
    let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，pg_search 缺失用例跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    // 前置环境守卫：维护库连接探测 pg_search 可用性（不触业务库——
    // 单容器两库布局下 tantivy 库不容 PgSearch 模式 connect 副作用）。
    {
        let admin = match dsn.rfind('/') {
            Some(i) => format!("{}/postgres", &dsn[..i]),
            None => panic!("LINGTAI_TEST_PG_DSN 非预期 URL 形：{dsn}"),
        };
        if let Ok(pool) = sqlx::PgPool::connect(&admin).await {
            let has: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_available_extensions WHERE name = 'pg_search'",
            )
            .fetch_one(&pool)
            .await
            .unwrap_or(0);
            if has > 0 {
                eprintln!(
                    "skip-warn: 测试服务端自带 pg_search（pg17-all 三合一布局），\
                     缺失分支不可复现且不做污染性 connect"
                );
                return;
            }
        }
    }
    let err = match PgStore::connect(&dsn, 2, Bm25Backend::PgSearch).await {
        Err(e) => e,
        Ok(_) => panic!("无 pg_search 扩展的库在缺省模式下必须 connect 报错"),
    };
    let msg = format!("{err:#}");
    assert!(
        msg.contains("pg_search 扩展不可用")
            && msg.contains("部署三形态")
            && msg.contains("tantivy"),
        "pg_search 缺失应附三形态部署指引（含逃生舱）：{msg}"
    );
}

/// pg_dump -Fc 产物非空；pg_restore 进 lingtai_test_restore
/// 后读回快照前行（pg_dump/pg_restore 缺失 → skip-warn，两态皆合法）。
#[tokio::test]
async fn pg_snapshot_dump_and_restore() {
    let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，快照用例跳过");
        return;
    };
    let dump = dump_bin();
    let restore = std::env::var("PG_RESTORE_BIN").unwrap_or_else(|_| "pg_restore".into());
    if !tool_runs(&dump) || !tool_runs(&restore) {
        eprintln!(
            "skip-warn: {dump}/{restore} 不可用（本机未装 client 工具），\
             快照恢复用例跳过"
        );
        return;
    }
    let _g = PG_GUARD.lock().await;
    let store = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
        .await
        .unwrap();
    store.truncate_for_test().await.unwrap();
    store.add_memory(&nm("快照恢复记忆甲")).await.unwrap();
    store.add_memory(&nm("快照恢复记忆乙")).await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let dump_path = dir.path().join("lingtai-test.dump");
    store.snapshot_to(&dump_path).await.unwrap();
    assert!(
        dump_path.is_file() && std::fs::metadata(&dump_path).unwrap().len() > 0,
        "dump 产物应落盘非空"
    );

    // scratch 库清零（重建 public + vector 扩展）后 pg_restore 读回
    let restore_dsn = std::env::var("LINGTAI_TEST_PG_RESTORE_DSN").unwrap_or_else(|_| {
        dsn.rsplit_once('/')
            .map(|(prefix, _)| format!("{prefix}/lingtai_test_restore"))
            .unwrap_or_else(|| dsn.clone())
    });
    {
        let pool = sqlx::PgPool::connect(&restore_dsn)
            .await
            .expect("lingtai_test_restore 库应已预建");
        sqlx::query("DROP SCHEMA public CASCADE")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("CREATE SCHEMA public")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("CREATE EXTENSION IF NOT EXISTS vector")
            .execute(&pool)
            .await
            .unwrap();
        pool.close().await;
    }
    // 不用 --exit-on-error：client/server 版本错配时会话 SET 可被忽略
    // （如 PG18 客户端对 PG16 服务端的 transaction_timeout），是否真
    // 恢复成功以读回断言为准；非"ignored"类失败硬拒。
    // argv 口径对齐生产 snapshot_to——不传完整 DSN（密码走
    // PGPASSWORD env），测试子进程的 argv 同样不得对 ps 泄露凭据。
    let mut cmd = tokio::process::Command::new(&restore);
    cmd.arg("--dbname")
        .arg(strip_dsn_password(&restore_dsn))
        .arg("--no-owner")
        .arg("--no-privileges")
        .arg(&dump_path);
    if let Some(password) = dsn_password(&restore_dsn) {
        cmd.env("PGPASSWORD", password);
    }
    let out = cmd.output().await.unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    if !out.status.success() && !stderr.contains("errors ignored on restore") {
        panic!("pg_restore 失败：{stderr}");
    }
    let s2 = PgStore::connect(&restore_dsn, 2, Bm25Backend::Tantivy)
        .await
        .unwrap();
    let mems = s2
        .list_memories(None, None, None, None, None, 10, 0)
        .await
        .unwrap();
    assert_eq!(mems.len(), 2, "恢复库应读回快照前的两条记忆");
    assert!(
        mems.iter().any(|m| m.body == "快照恢复记忆甲"),
        "恢复内容应原样：{mems:?}"
    );
}

// ---- 评审修复轮 1：DSN 凭据不泄漏 ----

/// Important-1：pg_dump 子进程 argv 不得含密码字面量（ps 全员可见渠道，
/// 评审已实证抓取）——密码只经 PGPASSWORD env 传递。PG_DUMP_BIN 指向
/// 捕获脚本实采子进程 argv+env 后断言（不真跑 pg_dump）。
#[tokio::test]
async fn pg_snapshot_dump_argv_hides_password() {
    let Some(case) = pg_only().await else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，快照 argv 用例跳过");
        return;
    };
    let s = &case.store;
    // 合成带独特密码假值的 DSN（仅用于 snapshot_to 的 argv 拼装；
    // pool 字段复用已连句柄，DSN 本身不发起连接；guard 同样共享——
    // fake 不 connect，守卫语义不参与本用例）
    let fake = PgStore {
        pool: s.pool.clone(),
        _guard: s._guard.clone(),
        dsn: "postgres://lingtai:hunter2-secret@127.0.0.1:15436/lingtai_test".to_string(),
        dims: 2,
        bm25: Bm25Backend::Tantivy,
        event_write_lock: s.event_write_lock.clone(),
    };
    let dir = tempfile::tempdir().unwrap();
    let argv_path = dir.path().join("capture.argv");
    let env_path = dir.path().join("capture.env");
    let script = dir.path().join("pg-dump-capture.sh");
    std::fs::write(
        &script,
        format!(
            // 捕获 argv/env 后按第 3 参（--file 临时名）落一个非空产物，
            // 供原子写的 rename 步骤消费
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nenv > '{}'\n\
             printf 'PGDUMP' > \"$3\"\nexit 0\n",
            argv_path.display(),
            env_path.display()
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

    // env 改动（unsafe：edition 2024 set_var/remove_var 需 unsafe）先还原
    // 再断言，panic 也不污染后续用例；PG_GUARD 已保证期间无并行读家
    let prev = std::env::var("PG_DUMP_BIN").ok();
    unsafe { std::env::set_var("PG_DUMP_BIN", &script) };
    let dst = dir.path().join("snap.dump");
    let result = fake.snapshot_to(&dst).await;
    match prev {
        Some(v) => unsafe { std::env::set_var("PG_DUMP_BIN", v) },
        None => unsafe { std::env::remove_var("PG_DUMP_BIN") },
    }
    result.unwrap();

    let argv = std::fs::read_to_string(&argv_path).unwrap();
    let envs = std::fs::read_to_string(&env_path).unwrap();
    assert!(
        !argv.contains("hunter2-secret"),
        "argv（ps 可见）不得含密码字面量：{argv}"
    );
    assert!(
        !argv.contains("postgres://lingtai:"),
        "argv 不得回退为完整 DSN：{argv}"
    );
    assert!(
        argv.contains("127.0.0.1") && argv.contains("lingtai_test"),
        "argv 应保留非敏感连接定位（host/库名）：{argv}"
    );
    let pgpassword = envs
        .lines()
        .find(|l| l.starts_with("PGPASSWORD="))
        .unwrap_or_else(|| panic!("密码应经 PGPASSWORD env 传递给 pg_dump：\n{envs}"));
    assert!(
        pgpassword.contains("hunter2-secret"),
        "PGPASSWORD 应承载原密码"
    );
}

/// pg_dump 失败（PG_DUMP_BIN 指向恒败脚本）→ 正式名
/// **不存在**——半成品只可能以 `<正式名>.tmp` 形态残留（下一轮快照
/// 覆盖 + 启动清扫），恢复侧只认正式名即天然安全。
#[tokio::test]
async fn pg_snapshot_failure_leaves_no_official_file() {
    let Some(case) = pg_only().await else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，pg 快照失败原子性用例跳过");
        return;
    };
    let s = &case.store;
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("pg-dump-fail.sh");
    std::fs::write(&script, "#!/bin/sh\nexit 1\n").unwrap();
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

    let prev = std::env::var("PG_DUMP_BIN").ok();
    unsafe { std::env::set_var("PG_DUMP_BIN", &script) };
    let dst = dir.path().join("snap.dump");
    let result = s.snapshot_to(&dst).await;
    match prev {
        Some(v) => unsafe { std::env::set_var("PG_DUMP_BIN", v) },
        None => unsafe { std::env::remove_var("PG_DUMP_BIN") },
    }
    assert!(result.is_err(), "恒败 pg_dump 应报错");
    assert!(
        !dst.exists(),
        "失败时正式名不得存在（原子性：半成品只在 .tmp）"
    );
}

/// Important-2：connect 失败的错误链不含 DSN 密码（redact 脱敏，保留
/// host/port/db 定位信息）。对 RFC 2606 保留域（DNS 快速 NXDOMAIN，
/// 不依赖测试库与网络端口）实测。
#[tokio::test]
async fn pg_connect_error_redacts_password() {
    let err = match PgStore::connect(
        "postgres://lingtai:hunter2-secret@lingtai-nx.invalid:5432/lingtai_test",
        2,
        Bm25Backend::Tantivy,
    )
    .await
    {
        Ok(_) => panic!(".invalid 域应解析失败"),
        Err(e) => e,
    };
    let msg = format!("{err:#}");
    assert!(
        !msg.contains("hunter2-secret"),
        "错误链不得含密码字面量：{msg}"
    );
    assert!(msg.contains("***"), "脱敏占位应保留：{msg}");
    assert!(
        msg.contains("lingtai-nx.invalid") && msg.contains("lingtai_test"),
        "应保留 host/库名等定位信息：{msg}"
    );
}

/// DSN 凭据三函数的纯函数矩阵（URL/keyword/无密码/编码各形态）。
#[test]
fn dsn_credential_helpers_matrix() {
    // URL 形：密码 percent-decode，剥后 argv 形保 user@ 与 query 尾
    let dsn = "postgres://lingtai:p%40ss@h.example:5432/lingtai_test?sslmode=require";
    assert_eq!(dsn_password(dsn).as_deref(), Some("p@ss"));
    assert_eq!(
        strip_dsn_password(dsn),
        "postgres://lingtai@h.example:5432/lingtai_test?sslmode=require"
    );
    assert_eq!(
        redact_dsn(dsn),
        "postgres://lingtai:***@h.example:5432/lingtai_test?sslmode=require"
    );
    // URL 形无密码 / 无 userinfo：三函数均恒等（无物可泄）
    for dsn in [
        "postgres://lingtai@h.example:5432/lingtai_test",
        "postgres://h.example:5432/lingtai_test",
        "postgres://lingtai:@h.example/lingtai_test",
    ] {
        assert_eq!(dsn_password(dsn), None);
        assert_eq!(strip_dsn_password(dsn), dsn);
        assert_eq!(redact_dsn(dsn), dsn);
    }
    // keyword 形：取 token、剥 token、redact 截断（含空格引号值不留残片）
    let kw = "host=h.example port=5432 dbname=lingtai_test password=sekrit application_name=x";
    assert_eq!(dsn_password(kw).as_deref(), Some("sekrit"));
    assert_eq!(
        strip_dsn_password(kw),
        "host=h.example port=5432 dbname=lingtai_test application_name=x"
    );
    assert_eq!(
        redact_dsn("host=h password='a b c' dbname=d"),
        "host=h password=***"
    );
    // keyword 形引号含空格密码——token 按引号
    // 整体切分：strip 不在 argv 留残片、dsn_password 取到全值
    let kwq = "host=h.example port=5432 dbname=lingtai_test password='a b c' application_name=x";
    assert_eq!(dsn_password(kwq).as_deref(), Some("a b c"));
    assert_eq!(
        strip_dsn_password(kwq),
        "host=h.example port=5432 dbname=lingtai_test application_name=x"
    );
    assert_eq!(
        redact_dsn(kwq),
        "host=h.example port=5432 dbname=lingtai_test password=***"
    );
    // （双引号边界）：libpq 双引号包裹值与单引号同权——整体切分
    // （strip 零残片）、取值去双引号包裹；外层单引号内的双引号是字面量
    let kwq2 = "host=h.example port=5432 dbname=lingtai_test password=\"a b c\" application_name=x";
    assert_eq!(dsn_password(kwq2).as_deref(), Some("a b c"));
    assert_eq!(
        strip_dsn_password(kwq2),
        "host=h.example port=5432 dbname=lingtai_test application_name=x",
        "双引号值不得按空白切碎留 argv 残片"
    );
    assert_eq!(
        redact_dsn(kwq2),
        "host=h.example port=5432 dbname=lingtai_test password=***"
    );
    let nested = "host=h.example password='a \"b\" c' dbname=lingtai_test";
    assert_eq!(
        dsn_password(nested).as_deref(),
        Some("a \"b\" c"),
        "外层单引号包裹期间双引号是字面量（不切换状态）"
    );
    assert_eq!(
        strip_dsn_password(nested),
        "host=h.example dbname=lingtai_test"
    );
    // 非 DSN 形（如纯 dbname）：恒等透传
    assert_eq!(dsn_password("lingtai_test"), None);
    assert_eq!(strip_dsn_password("lingtai_test"), "lingtai_test");
    assert_eq!(redact_dsn("lingtai_test"), "lingtai_test");
}

// ---- pg_search 主路径（单容器两库矩阵下 =
//      lingtai-pg17-all @15436 /lingtai_test，LINGTAI_TEST_PGSEARCH_DSN
//      skip-if-missing 门） ----

// ---- dims 漂移启动 warn（批 15b C2，与 sqlite resolve_vec_dims 对称）----

/// tracing 缓冲 writer（同 crate sqlite tests 手法）。
#[derive(Clone)]
struct WarnBuf(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for WarnBuf {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl tracing_subscriber::fmt::MakeWriter<'_> for WarnBuf {
    type Writer = WarnBuf;
    fn make_writer(&self) -> Self::Writer {
        self.clone()
    }
}

/// 配置 dims ≠ 库内 embedding 列维度（pgvector typmod）→ connect 时
/// warn 一次不阻断；一致重连 silent。
#[tokio::test]
async fn pg_dims_mismatch_warns_on_connect() {
    let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，dims warn 用例跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    {
        let s = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
            .await
            .unwrap();
        s.truncate_for_test().await.unwrap();
        // truncate 不回滚 DDL——memory_vectors 按首次 dims=2 建
    }
    // 漂移重连：配置 4、库内 2 → warn
    let buf = WarnBuf(Default::default());
    let sub = tracing_subscriber::fmt()
        .with_writer(buf.clone())
        .with_ansi(false)
        .finish();
    let _guard = tracing::subscriber::set_default(sub);
    let s = PgStore::connect(&dsn, 4, Bm25Backend::Tantivy)
        .await
        .unwrap();
    drop(_guard);
    drop(s);
    let log = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
    assert!(
        log.contains("dims mismatch") && log.contains("store=2"),
        "漂移 connect 应 warn 且带库内维度：{log}"
    );
}

// ---- 首启引导锁：全新库上的并发首连 ----

/// `lingtai_test_boot_` 前缀的库名归龄：带创建时刻的取时刻（unix 秒），旧式名字
/// （只有进程号）没有时刻；不是这个前缀的回 `None`。
enum BootDbAge {
    Stamped(u64),
    Unstamped,
}

/// 残库判旧：时刻早于 1 小时——时刻不到 1 小时的不动（别的测试进程刚建、还没连上）。
const BOOT_DB_STALE_SECS: u64 = 3600;

/// 独立新库的名字：`lingtai_test_boot_<tag>_<pid>_<unix 秒>`——带进程号与创建时刻，
/// 用例体 panic 或进程在建库之后被杀留下的残库能按时刻判旧。
fn boot_db_name(tag: &str, pid: u32, created_at: u64) -> String {
    format!("lingtai_test_boot_{tag}_{pid}_{created_at}")
}

/// [`boot_db_name`] 的逆向：尾段是时刻、再往前一段是进程号 → 带时刻；只有一段数字
/// 是旧式名字（`lingtai_test_boot_<tag>_<pid>`）。
fn boot_db_age(datname: &str) -> Option<BootDbAge> {
    let rest = datname.strip_prefix("lingtai_test_boot_")?;
    let (head, last) = rest.rsplit_once('_')?;
    let Some((_, pid)) = head.rsplit_once('_') else {
        return Some(BootDbAge::Unstamped);
    };
    match (pid.parse::<u32>(), last.parse::<u64>()) {
        (Ok(_), Ok(secs)) => Some(BootDbAge::Stamped(secs)),
        _ => Some(BootDbAge::Unstamped),
    }
}

fn unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 残库的判旧：带时刻的按时刻判，旧式名字一律算旧；不是这个前缀的 `false`。
fn boot_db_is_stale(datname: &str, now: u64) -> bool {
    match boot_db_age(datname) {
        Some(BootDbAge::Unstamped) => true,
        Some(BootDbAge::Stamped(secs)) => now.saturating_sub(secs) > BOOT_DB_STALE_SECS,
        None => false,
    }
}

/// 顺手清残库（跨进程——残库是别的测试进程留下的）：`lingtai_test_boot_` 前缀里
/// [`boot_db_is_stale`] 的库逐个 `DROP DATABASE IF EXISTS`——**不带强制**：残库与在用库
/// 的区别是有没有连接，被活动连接挡住的那条落进 `skip-warn`、不碰（同一实例上另一条
/// 开发线用改动前的二进制跑测试，建的正是旧式名字、正连着跑用例）。LIKE 模式里的 `_`
/// 要转义（否则成单字符通配）。失败只告警、不挡本用例。
async fn sweep_stale_boot_databases(admin: &sqlx::PgPool) {
    let names: Vec<String> = sqlx::query_scalar(
        "SELECT datname FROM pg_database WHERE datname LIKE 'lingtai\\_test\\_boot\\_%'",
    )
    .fetch_all(admin)
    .await
    .unwrap();
    let now = unix_secs();
    for name in names.iter().filter(|n| boot_db_is_stale(n, now)) {
        let dropped = sqlx::query(&format!("DROP DATABASE IF EXISTS {name}"))
            .execute(admin)
            .await;
        if let Err(e) = dropped {
            eprintln!("skip-warn: 清残库 {name} 失败（不影响本用例）：{e}");
        }
    }
}

/// 把 DSN 的库名段换成 `db`（取最后一个 `/` 之前为前缀）。
fn dsn_for(base_dsn: &str, db: &str) -> String {
    base_dsn
        .rsplit_once('/')
        .map(|(prefix, _)| format!("{prefix}/{db}"))
        .expect("DSN 非 URL 形")
}

/// 新建一个空库（template0——不带任何预装对象），返回指向它的 DSN。库名带进程号与
/// 创建时刻（[`boot_db_name`]）；开头先顺手清残库（[`sweep_stale_boot_databases`]，
/// 不带强制）。对自己同名库的那一句带强制——名字带本进程号与时刻，不会撞别人。
/// 调用方负责收尾 DROP。
pub(super) async fn fresh_db(admin: &sqlx::PgPool, base_dsn: &str, tag: &str) -> (String, String) {
    sweep_stale_boot_databases(admin).await;
    let db = boot_db_name(tag, std::process::id(), unix_secs());
    sqlx::query(&format!("DROP DATABASE IF EXISTS {db} WITH (FORCE)"))
        .execute(admin)
        .await
        .unwrap();
    sqlx::query(&format!("CREATE DATABASE {db} TEMPLATE template0"))
        .execute(admin)
        .await
        .unwrap();
    (db.clone(), dsn_for(base_dsn, &db))
}

/// 集群首启形态：多个实例同时对一个全新库首连。引导 DDL（建扩展 /
/// 迁移 / 自愈）必须全部成功——任何一方撞并发 DDL 的唯一约束都是
/// 首启竞态的回归（症状是启动即退出、报「扩展不可用」）。两轮全新库
/// 提高竞态窗口的命中面。
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn pg_concurrent_first_connects_on_fresh_database_all_succeed() {
    let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，并发首连用例跳过");
        return;
    };
    let admin = sqlx::PgPool::connect(&dsn).await.unwrap();
    for round in ["a", "b"] {
        let (db, fresh) = fresh_db(&admin, &dsn, round).await;
        let mut handles = Vec::new();
        // 清一色不持守卫锁的形态：首启引导先于守卫段，与守卫锁无涉；
        // 守卫 key 按 database 互斥：同库的 8 路并发连接取锁仍会
        // 互斥造成假红，这里不取。
        for _ in 0..8usize {
            let fresh = fresh.clone();
            handles.push(tokio::spawn(async move {
                PgStore::connect_with_pool_unguarded(&fresh, 2, 4, Bm25Backend::PgSearch)
                    .await
                    .map(|_| ())
                    .map_err(|e| format!("{e:#}"))
            }));
        }
        let mut failures = Vec::new();
        for h in handles {
            if let Err(e) = h.await.unwrap() {
                failures.push(e);
            }
        }
        assert!(
            failures.is_empty(),
            "第 {round} 轮：并发首连全新库有 {n} 方失败：{failures:?}",
            n = failures.len()
        );
        // 引导恰完成一次：版本账单行、两扩展在场、bm25 索引在场
        let pool = sqlx::PgPool::connect(&fresh).await.unwrap();
        let versions: i64 =
            sqlx::query_scalar("SELECT count(*) FROM schema_migrations WHERE version > 0")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(versions, 1, "版本账恰一行（基线单行）");
        let exts: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_extension WHERE extname IN ('vector', 'pg_search')",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(exts, 2, "两扩展在场");
        let idx: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_indexes WHERE indexname IN \
             ('idx_memories_bm25', 'idx_transcripts_bm25')",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(idx, 2, "两 bm25 索引在场");
        pool.close().await;
        sqlx::query(&format!("DROP DATABASE {db} WITH (FORCE)"))
            .execute(&admin)
            .await
            .unwrap();
    }
}

/// `pg_database` 里有没有 `db`。
async fn db_exists(admin: &sqlx::PgPool, db: &str) -> bool {
    sqlx::query_scalar::<_, i64>("SELECT count(*) FROM pg_database WHERE datname = $1")
        .bind(db)
        .fetch_one(admin)
        .await
        .unwrap()
        > 0
}

/// 轮询到没有会话连着 `db`（断开经端口转发到服务端有毫秒级滞后）；到 `deadline` 还没
/// 等到回 `false`。
async fn no_session_on(admin: &sqlx::PgPool, db: &str, deadline: std::time::Instant) -> bool {
    while std::time::Instant::now() < deadline {
        let n: i64 = sqlx::query_scalar("SELECT count(*) FROM pg_stat_activity WHERE datname = $1")
            .bind(db)
            .fetch_one(admin)
            .await
            .unwrap();
        if n == 0 {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    false
}

/// `fresh_db` 顺手清残库：名字带 2 小时前时刻的库与旧式名字（只有进程号）的库被清掉，
/// 带当前时刻的库留着（别的测试进程刚建的）、新库建好且指向它的 DSN 能连。清理不带
/// 强制——持着连接的旧式名库不碰（另一条开发线用改动前的二进制正在用的形态），断开之后
/// 再调一次才清；形近但不是这个前缀的库（`lingtaixtestyboot_z`）不碰（钉 LIKE 里下划线
/// 的转义）。自己造的库收尾 DROP——读数先取走、再收尾、最后断言。
#[tokio::test]
async fn fresh_db_sweeps_stale_boot_databases_and_spares_fresh_ones() {
    use sqlx::Connection as _;
    let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，fresh_db 残库清理用例跳过");
        return;
    };
    let admin = sqlx::PgPool::connect(&dsn).await.unwrap();
    let pid = std::process::id();
    let now = unix_secs();
    let stale = boot_db_name("sweepstale", pid, now - 2 * BOOT_DB_STALE_SECS);
    let fresh = boot_db_name("sweepfresh", pid, now);
    let legacy = format!("lingtai_test_boot_sweplegacy_{pid}");
    let held = format!("lingtai_test_boot_swepheld_{pid}");
    let lookalike = "lingtaixtestyboot_z".to_string();
    let seeded = [&stale, &fresh, &legacy, &held, &lookalike];
    for db in &seeded {
        sqlx::query(&format!("CREATE DATABASE {db} TEMPLATE template0"))
            .execute(&admin)
            .await
            .unwrap();
    }
    // 持着一条连到旧式名库的连接
    let holder = sqlx::PgConnection::connect(&dsn_for(&dsn, &held))
        .await
        .unwrap();

    // 第一次：无连接的残库被清、持着连接的不碰、形近库不碰
    let (db, new_dsn) = fresh_db(&admin, &dsn, "sweep").await;
    let connected = async {
        let pool = sqlx::PgPool::connect(&new_dsn).await?;
        let one: i32 = sqlx::query_scalar("SELECT 1").fetch_one(&pool).await?;
        pool.close().await;
        Ok::<_, sqlx::Error>(one)
    }
    .await;
    let after_first = [
        db_exists(&admin, &stale).await,
        db_exists(&admin, &fresh).await,
        db_exists(&admin, &legacy).await,
        db_exists(&admin, &held).await,
        db_exists(&admin, &lookalike).await,
        db_exists(&admin, &db).await,
    ];

    // 断开；等服务端看到会话没了再清第二次
    let _ = tokio::time::timeout(std::time::Duration::from_secs(3), holder.close()).await;
    let gone = no_session_on(
        &admin,
        &held,
        std::time::Instant::now() + std::time::Duration::from_secs(10),
    )
    .await;
    let (db2, _) = fresh_db(&admin, &dsn, "sweep2").await;
    let held_after = db_exists(&admin, &held).await;
    let db2_here = db_exists(&admin, &db2).await;

    // 收尾：自己造的库都 DROP（带强制——holder 若还连着也要收掉）
    for db in seeded.iter().copied().chain([&db, &db2]) {
        let _ = sqlx::query(&format!("DROP DATABASE IF EXISTS {db} WITH (FORCE)"))
            .execute(&admin)
            .await;
    }
    admin.close().await;

    let [
        stale_left,
        fresh_left,
        legacy_left,
        held_left,
        lookalike_left,
        new_left,
    ] = after_first;
    assert!(!stale_left, "带 2 小时前时刻的残库应被顺手清掉");
    assert!(
        !legacy_left,
        "旧式名字（只有进程号、无连接）的残库应被顺手清掉"
    );
    assert!(
        held_left,
        "持着连接的旧式名库不被清——清理不带强制（实得：被清掉了）"
    );
    assert!(
        lookalike_left,
        "形近但不是这个前缀的库（{lookalike}）不被清——LIKE 里的下划线要转义"
    );
    assert!(fresh_left, "带当前时刻的库不该被清（别的测试进程刚建的）");
    assert!(new_left, "新库建好");
    assert!(
        matches!(boot_db_age(&db), Some(BootDbAge::Stamped(_))),
        "新库名带创建时刻：{db}"
    );
    assert!(
        db.starts_with("lingtai_test_boot_sweep_"),
        "新库名带 tag：{db}"
    );
    assert_eq!(
        new_dsn.rsplit_once('/').map(|(_, d)| d),
        Some(db.as_str()),
        "DSN 的库名段应是新库（实得 {:?}）",
        new_dsn.rsplit_once('/').map(|(_, d)| d)
    );
    assert_eq!(connected.unwrap(), 1, "指向新库的 DSN 能连");
    assert!(
        !held_after,
        "断开之后再调一次 fresh_db，持过连接的旧式名库应被清（服务端会话清空的等待成立：{gone}）"
    );
    assert!(db2_here, "第二次调用也建好新库");
}

/// 引导锁被占时的行为：等锁窗口耗尽 → 明确报错并点名持锁会话的 pid
/// （运维据此区分「别的实例正在初始化」与「持锁连接滞留」）；释放后
/// 同一把锁可再取。
#[tokio::test]
async fn pg_boot_lock_wait_times_out_naming_holder() {
    use crate::pg::{BootLock, boot_lock_key};
    use sqlx::Connection;
    let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，引导锁用例跳过");
        return;
    };
    let mut holder = sqlx::PgConnection::connect(&dsn).await.unwrap();
    let oid: i32 =
        sqlx::query_scalar("SELECT oid::int FROM pg_database WHERE datname = current_database()")
            .fetch_one(&mut holder)
            .await
            .unwrap();
    let key = boot_lock_key(oid);
    sqlx::query("SELECT pg_advisory_lock($1)")
        .bind(key)
        .execute(&mut holder)
        .await
        .unwrap();
    let holder_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut holder)
        .await
        .unwrap();

    let err = BootLock::acquire_with_wait(&dsn, 300)
        .await
        .err()
        .expect("锁被占时等锁窗口耗尽须报错，不得放行");
    let msg = format!("{err:#}");
    assert!(msg.contains("首启引导锁等待超时"), "{msg}");
    assert!(
        msg.contains(&format!("pid {holder_pid}@")),
        "报错须点名持锁会话：{msg}"
    );

    sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(key)
        .execute(&mut holder)
        .await
        .unwrap();
    drop(holder);
    let _lock = BootLock::acquire_with_wait(&dsn, 3_000)
        .await
        .expect("持锁会话释放后应可取锁");
}
