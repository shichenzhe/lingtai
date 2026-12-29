//! 临时 serve 编排（TOML 构造、随机端口、子进程就绪等待/关闭、
//! 日志尾取、测试用浅层后端）。

use std::time::Duration;

use anyhow::{Context, Result, bail};
use lingtai_mcp::RestBackend;

/// 空闲端口取号（bind :0 → 取号 → 释放）。取号与子进程绑定之间端口可能被
/// 别的连接占走，所以只经 [`spawn_serve`] 使用——它会在被占时换号重试。
pub(super) fn free_port() -> Result<u16> {
    let l = std::net::TcpListener::bind(("127.0.0.1", 0))?;
    Ok(l.local_addr()?.port())
}

/// TOML 字符串字面量转义（路径含反斜杠/引号时保形）。
fn toml_str(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// 临时 serve 配置（缺省 sqlite 态；`--embedding-*` 成对给出时注入
/// `[llm.embedding]`——dims 缺省 1024（bge-m3 口径）；dream 无 chat
/// 天然不跑，备份/调度间隔放大到不干扰评测）。**调优逃生舱**：环境变量
/// `LINGTAI_EVAL_EXTRA_TOML` 非空时原样追加进临时配置（如注入改写过的
/// `[search]` 加权段做开/关 A/B——CLI flag 面按 plan 冻结，配置实验走
/// env；坏 TOML 由 serve 启动失败暴露，就绪超时错误带日志尾部）。
/// recency 段的 A/B 需配 `--adopt N`（gold 采纳注入访问历史）方有差异
/// 可读。
///
/// **PG 形态（`--pg-dsn`，2026-11-25）**：`pg_dsn` 给出时 storage 段换
/// postgres（dsn 原样透传、`max_pool = 2`——守卫连接恒占 1 条，
/// 业务可用 = max_pool − 1 = 1，评测串行打分足够；`bm25_backend` 不写 =
/// 缺省 pg_search 主路径——逃生舱臂可经 `LINGTAI_EVAL_EXTRA_TOML` 注入
/// `[storage.postgres]` 覆盖？**否**——TOML 后写覆盖表级键，但 dsn 是
/// 本函数先写，extra 的同表键会整表替换导致 dsn 丢失——故 extra 里不
/// 要放 `[storage.postgres]` 段，逃生舱臂暂不经 extra 配置）。data_dir
/// 仍写（postgres 后端不消费，仅供 serve 内部日志/快照路径落临时态）。
pub(super) fn serve_toml(
    data_dir: &std::path::Path,
    port: u16,
    embedding: Option<(&str, &str)>,
    pg_dsn: Option<&str>,
) -> String {
    let extra = std::env::var("LINGTAI_EVAL_EXTRA_TOML").unwrap_or_default();
    serve_toml_inner(&extra, data_dir, port, embedding, pg_dsn)
}

/// 纯函数内核（extra 显式入参）——测试矩阵零 env 依赖（R-M102-18：
/// table_driven 裸读进程 env 与 escape_hatch 写窗并行重叠即假红；
/// qa.rs「纯函数注入不写 env」先例同款根修）。
pub(super) fn serve_toml_inner(
    extra: &str,
    data_dir: &std::path::Path,
    port: u16,
    embedding: Option<(&str, &str)>,
    pg_dsn: Option<&str>,
) -> String {
    let storage = match pg_dsn {
        None => format!(
            "[storage]\nbackend = \"sqlite\"\ndata_dir = {}\n",
            toml_str(&data_dir.display().to_string())
        ),
        Some(dsn) => format!(
            "[storage]\nbackend = \"postgres\"\ndata_dir = {}\n\n\
             [storage.postgres]\ndsn = {}\nmax_pool = 2\n",
            toml_str(&data_dir.display().to_string()),
            toml_str(dsn)
        ),
    };
    let mut s = format!(
        "[server]\nbind = \"127.0.0.1:{port}\"\n\n{storage}\n\
         [backup]\nstrategy = \"snapshot\"\ninterval_secs = 86400\nkeep = 2\n"
    );
    // EXTRA 里的 [llm.embedding] 段全量接管时参数段让位（GAP-9 二轮修）：
    // 文本拼接下重复表头是 TOML 非法（duplicate key），而 EXTRA 面可携带
    // dims/query_prefix 等参数面没有的键——两源并给时以 EXTRA 为准。
    let extra_owns_embedding = extra.contains("[llm.embedding]");
    if let Some((url, model)) = embedding
        && !extra_owns_embedding
    {
        s.push_str(&format!(
            "\n[llm.embedding]\nbase_url = {}\nmodel = {}\n",
            toml_str(url),
            toml_str(model)
        ));
    }
    if !extra.trim().is_empty() {
        s.push_str(&format!("\n{extra}\n"));
    }
    s
}

/// 优雅关停子进程：SIGTERM → 限时等待（serve 优雅退出码 0）；超时兜底
/// SIGKILL + reap（`kill_on_drop` 已设，panic/早退路径同样零残留）。
pub(super) async fn shutdown_child(child: &mut tokio::process::Child) {
    if let Some(pid) = child.id() {
        let _ = std::process::Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .status();
    }
    if tokio::time::timeout(Duration::from_secs(10), child.wait())
        .await
        .is_err()
    {
        let _ = child.start_kill();
        let _ = child.wait().await;
    }
}

/// serve.log 尾部（失败诊断用）。
pub(super) fn log_tail(path: &std::path::Path) -> String {
    let raw = std::fs::read_to_string(path).unwrap_or_default();
    let lines: Vec<&str> = raw.lines().collect();
    let start = lines.len().saturating_sub(8);
    lines[start..].join("\n")
}

/// 端口被占的日志信号：strerror 文案 + 两种系统错误码形态（macOS 48 /
/// Linux 98）——与 locale 无关。
fn port_taken(tail: &str) -> bool {
    tail.contains("Address already in use")
        || tail.contains("os error 48")
        || tail.contains("os error 98")
}

/// 一次尝试的失败：拉起子进程用的端口（被占时拼进历史行）与失败原因。
/// 没走到拉起的（取号、落配置、拉起本身失败）端口是 None——没有子进程，
/// 日志尾还是上一回的，不按「被占」重试。
pub(super) struct AttemptFailure {
    pub port: Option<u16>,
    pub error: anyhow::Error,
}

impl From<anyhow::Error> for AttemptFailure {
    fn from(error: anyhow::Error) -> Self {
        Self { port: None, error }
    }
}

impl From<std::io::Error> for AttemptFailure {
    fn from(error: std::io::Error) -> Self {
        Self {
            port: None,
            error: error.into(),
        }
    }
}

/// 端口被占就换号重试的骨架：试一次、失败后取日志尾；被占且还有次数就记
/// 一笔历史再来，否则带着历史报错。`try_once` 收第几次（从 1 起）、返回
/// 这回的 Future；`log_tail` 在每次失败之后取。各次日志尾进最终报错。
pub(super) async fn retry_on_port_taken<T, Fut>(
    attempts: u8,
    mut try_once: impl FnMut(u8) -> Fut,
    mut log_tail: impl FnMut() -> String,
) -> Result<T>
where
    Fut: std::future::Future<Output = std::result::Result<T, AttemptFailure>>,
{
    let mut attempt = 0u8;
    let mut tails: Vec<String> = Vec::new();
    loop {
        attempt += 1;
        let AttemptFailure { port, error: e } = match try_once(attempt).await {
            Ok(v) => return Ok(v),
            Err(f) => f,
        };
        let tail = log_tail();
        if let Some(port) = port
            && port_taken(&tail)
            && attempt < attempts
        {
            tails.push(format!(
                "--- 第 {attempt} 次（端口 {port} 被占，换号重试）---\n{tail}"
            ));
            continue;
        }
        let history = if tails.is_empty() {
            String::new()
        } else {
            format!("\n此前各次的日志尾部：\n{}", tails.join("\n"))
        };
        bail!("临时 serve 未就绪（已试 {attempt} 次）：{e:#}\nserve.log 尾部：\n{tail}{history}");
    }
}

/// 起临时 serve 并等就绪：取号 → 落配置 → 拉起子进程 → 探测就绪。子进程
/// 提前退出即判（不等满探测上限）；端口被占换号重试（最多三次，各次日志尾
/// 保留进最终报错，见 [`retry_on_port_taken`]），其它失败带日志尾上抛。
/// `write_cfg` 按端口写配置。
pub(super) async fn spawn_serve(
    bin: &std::path::Path,
    cfg_path: &std::path::Path,
    log_path: &std::path::Path,
    write_cfg: impl FnMut(u16) -> Result<()>,
) -> Result<(tokio::process::Child, RestBackend)> {
    const ATTEMPTS: u8 = 3;
    // 闭包每回返回一个新的 Future：Future 不能借用闭包攥着的东西，各回用的
    // 句柄按值克隆进去——`write_cfg` 包进共享锁
    let write_cfg = std::sync::Arc::new(std::sync::Mutex::new(write_cfg));
    let (bin, cfg_path, log_path) = (
        bin.to_path_buf(),
        cfg_path.to_path_buf(),
        log_path.to_path_buf(),
    );
    let tail_path = log_path.clone();
    retry_on_port_taken(
        ATTEMPTS,
        move |_: u8| {
            let (bin, cfg_path, log_path) = (bin.clone(), cfg_path.clone(), log_path.clone());
            let write_cfg = std::sync::Arc::clone(&write_cfg);
            async move {
                // 拉起之前的失败（取号、落配置、拉起本身）没有子进程、没有
                // 本回的日志尾：端口记 None，骨架不按被占重试
                let port = free_port()?;
                {
                    let mut write = write_cfg.lock().unwrap();
                    write(port)?;
                }
                let mut child = tokio::process::Command::new(&bin)
                    .args(["serve", "--config"])
                    .arg(&cfg_path)
                    .stderr(std::fs::File::create(&log_path)?)
                    .kill_on_drop(true)
                    .spawn()
                    .with_context(|| {
                        format!("spawn 临时 serve（{} serve --config …）", bin.display())
                    })?;
                let backend = RestBackend {
                    base: reqwest::Url::parse(&format!("http://127.0.0.1:{port}"))
                        .context("拼临时 serve 基地址")?,
                    auth_token: None,
                    timeout: None,
                };
                if let Err(e) = wait_ready(&mut child, &backend).await {
                    shutdown_child(&mut child).await;
                    return Err(AttemptFailure {
                        port: Some(port),
                        error: e,
                    });
                }
                Ok((child, backend))
            }
        },
        move || log_tail(&tail_path),
    )
    .await
}

/// 就绪探测：`/api/index` 200（60s 上限）；子进程提前退出即判。
pub(super) async fn wait_ready(
    child: &mut tokio::process::Child,
    backend: &RestBackend,
) -> Result<()> {
    for _ in 0..120 {
        if backend.index_view(None, 1).await.is_ok() {
            return Ok(());
        }
        if let Some(status) = child.try_wait()? {
            let how = match status.code() {
                Some(c) => format!("exit {c}"),
                None => format!("{status:?}"),
            };
            bail!("临时 serve 提前退出（{how}）");
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    bail!("临时 serve 60s 内未就绪")
}

// ---- 评测本体（serve 已就绪） ----

/// RestBackend 的浅拷贝（spawn 任务需 'static；base/token 均廉价克隆）。
pub(super) fn shallow_backend(b: &RestBackend) -> RestBackend {
    RestBackend {
        base: b.base.clone(),
        auth_token: b.auth_token.clone(),

        timeout: None,
    }
}
