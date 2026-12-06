//! serve_toml 生成面（形态表驱动 / EXTRA 注入矩阵 / env 壳 / 守卫 panic 语义）。
use super::*;

// inner 只被测试消费——不入 mod.rs 生产 use 列表（避免非测试构建 unused import）。
use super::serve_infra::serve_toml_inner;

/// serve_toml 形态表驱动（批 14 T5 表驱动化：旧双测断言并集逐行迁移）。
/// 四形态：裸 sqlite / 带嵌入 / PG（--pg-dsn：storage 段切 postgres、
/// dsn 原样透传、max_pool=2=守卫 1+业务 1、bm25_backend 不写=缺省
/// pg_search 主路径）/ PG 后互斥参照的 sqlite 缺省位（互斥由 clap
/// conflicts_with 保证，此处校验 sqlite 缺省位未受染）。
#[test]
fn serve_toml_shapes_table_driven() {
    use std::path::Path;
    /// 行参数：present/absent = TOML 产物必含/不得含子串。
    struct ShapeCase {
        port: u16,
        embedding: Option<(&'static str, &'static str)>,
        pg_dsn: Option<&'static str>,
        present: &'static [&'static str],
        absent: &'static [&'static str],
        label: &'static str,
    }
    let cases = [
        ShapeCase {
            port: 18420,
            embedding: None,
            pg_dsn: None,
            present: &["bind = \"127.0.0.1:18420\"", "backend = \"sqlite\""],
            absent: &["[llm.embedding]"],
            label: "缺省纯 BM25 态",
        },
        ShapeCase {
            port: 1,
            embedding: Some(("http://127.0.0.1:9999/v1", "bge-m3")),
            pg_dsn: None,
            present: &[
                "[llm.embedding]",
                "base_url = \"http://127.0.0.1:9999/v1\"",
                "model = \"bge-m3\"",
            ],
            absent: &[],
            label: "带嵌入段",
        },
        ShapeCase {
            port: 2,
            embedding: None,
            pg_dsn: Some("postgres://lingtai:lingtai@127.0.0.1:15436/lingtai_eval"),
            present: &[
                "backend = \"postgres\"",
                "dsn = \"postgres://lingtai:lingtai@127.0.0.1:15436/lingtai_eval\"",
                "max_pool = 2",
            ],
            absent: &["bm25_backend"],
            label: "PG 后端（不写 = 缺省 pg_search 主路径）",
        },
        ShapeCase {
            port: 3,
            embedding: None,
            pg_dsn: None,
            present: &["backend = \"sqlite\""],
            absent: &["[storage.postgres]"],
            label: "sqlite 缺省位未受染",
        },
    ];
    for case in &cases {
        // R-M102-18：走纯函数内核（extra=""）——裸调 env 壳会与下方
        // env 壳用例的写窗并行重叠（libtest 同进程共享 env），假红先例。
        let s = serve_toml_inner(
            "",
            Path::new("/tmp/d"),
            case.port,
            case.embedding,
            case.pg_dsn,
        );
        for p in case.present {
            assert!(s.contains(p), "{}：应含 {p:?}：{s}", case.label);
        }
        for a in case.absent {
            assert!(!s.contains(a), "{}：不得含 {a:?}：{s}", case.label);
        }
    }
}

/// EXTRA 注入矩阵（R-M102-18 根修自 escape_hatch：原用例在同一函数体
/// 内多形态 set_var LINGTAI_EVAL_EXTRA_TOML，写窗与 table_driven 的裸
/// env 读并行重叠即假红——qa.rs「纯函数注入不写 env」先例同款）。
/// 矩阵全走 serve_toml_inner，env 路径由 serve_toml_env_appends_extra
/// 独占守卫。
#[test]
fn serve_toml_extra_injection_matrix() {
    use std::path::Path;
    // search 段 → 原样追加
    let s = serve_toml_inner(
        "[search]\nrecency_weight = 0\n",
        Path::new("/tmp/d"),
        2,
        None,
        None,
    );
    assert!(
        s.contains("[search]\nrecency_weight = 0"),
        "extra 段原样追加：{s}"
    );
    // 空串 → 不追加
    let bare = serve_toml_inner("", Path::new("/tmp/d"), 3, None, None);
    assert_eq!(bare.matches("[search]").count(), 0);
    // 纯空白 → 不追加
    let blank = serve_toml_inner("   ", Path::new("/tmp/d"), 4, None, None);
    assert_eq!(blank.matches("[search]").count(), 0, "纯空白不追加");
    // GAP-9 二轮（M74 段）：EXTRA 含 [llm.embedding] 时参数段让位——
    // 文本拼接下重复表头是 TOML 非法（duplicate key），EXTRA 面携带
    // dims/query_prefix 等参数面没有的键，须由 EXTRA 全量接管。
    let extra_wins = serve_toml_inner(
        "[llm.embedding]\nbase_url = \"http://127.0.0.1:8002/v1\"\nmodel = \"q8b\"\ndims = 4096\nquery_prefix = \"Instruct: x\\nQuery: \"\n",
        Path::new("/tmp/d"),
        5,
        Some(("http://127.0.0.1:9999/v1", "bge-m3")),
        None,
    );
    assert_eq!(
        extra_wins.matches("[llm.embedding]").count(),
        1,
        "EXTRA 已给 embedding 段时参数段不重复生成"
    );
    assert!(
        !extra_wins.contains("base_url = \"http://127.0.0.1:9999/v1\""),
        "参数段（url 形态）让位"
    );
    assert!(extra_wins.contains("dims = 4096"), "EXTRA 段完整保留");
}

/// env 壳路径（唯一 env 写者 + 守卫）：LINGTAI_EVAL_EXTRA_TOML 真被
/// serve_toml 读取并追加——矩阵用例全走 inner 不碰此键，无并行重叠面。
#[test]
fn serve_toml_env_appends_extra() {
    use std::path::Path;
    // env 卫生（M12 文档批）：守卫捕获进入时的值，Drop 兜底还原——
    // 断言失败（panic 展开）同样不污染进程 env。
    let _guard = EnvRestore::new("LINGTAI_EVAL_EXTRA_TOML");
    unsafe { std::env::set_var("LINGTAI_EVAL_EXTRA_TOML", "[search]\nrecency_weight = 0\n") };
    let s = serve_toml(Path::new("/tmp/d"), 2, None, None);
    assert!(
        s.contains("[search]\nrecency_weight = 0"),
        "env 段原样追加：{s}"
    );
}

/// 守卫的 panic 语义（M12）：用例中途断言炸掉（catch_unwind 模拟），
/// Drop 仍把 env 还原到进入时的值——此前手工 restore 在 panic 路径
/// 会丢先前值，污染同进程后续用例。**键无关**（测的是 EnvRestore
/// 守卫本身，非 escape_hatch 语义）——R2 起：用独立探针键，不碰
/// LINGTAI_EVAL_EXTRA_TOML（libtest 默认并行下同键双写竞态，
/// 复审实测并行 20/20 败、串行 2/2 过）。
#[test]
fn env_restore_guard_survives_panic() {
    const KEY: &str = "LINGTAI_TEST_ENV_RESTORE_PROBE";
    let prev = std::env::var(KEY).ok();
    unsafe { std::env::set_var(KEY, "outside-value") };
    let boomed = std::panic::catch_unwind(|| {
        let _g = EnvRestore::new(KEY);
        unsafe { std::env::set_var(KEY, "in-test") };
        panic!("模拟断言失败");
    });
    assert!(boomed.is_err(), "内部应已 panic");
    assert_eq!(
        std::env::var(KEY).ok().as_deref(),
        Some("outside-value"),
        "panic 展开后 env 应还原到守卫捕获值"
    );
    // 还原进程进入本用例前的原值
    match prev {
        Some(s) => unsafe { std::env::set_var(KEY, s) },
        None => unsafe { std::env::remove_var(KEY) },
    }
}

/// env 键的 panic 安全还原守卫：`new` 捕获当前值，Drop 时恢复。
/// （edition 2024 的 set_var/remove_var 需 unsafe——测试进程内独占键
/// 上使用，见各用例注释。）
struct EnvRestore {
    key: &'static str,
    prev: Option<String>,
}

impl EnvRestore {
    fn new(key: &'static str) -> Self {
        Self {
            key,
            prev: std::env::var(key).ok(),
        }
    }
}

impl Drop for EnvRestore {
    fn drop(&mut self) {
        match self.prev.clone() {
            Some(s) => unsafe { std::env::set_var(self.key, s) },
            None => unsafe { std::env::remove_var(self.key) },
        }
    }
}
