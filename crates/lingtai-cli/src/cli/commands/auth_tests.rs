//! M8-T2 客户端全链 token 注入 e2e（测试专用模块）：真 listener serve
//! （`[server] auth_token` 开启）+ 客户端配置文件（`[client] auth_token`），
//! CLI 全命令带 token 通过 / 不带 token → 401。
//!
//! 分工：env 优先链在 settings.rs 单测（避免测试改全局 env）；doctor 三态在
//! doctor.rs；local 反代在 local.rs；watch 在 watch.rs；RestBackend 双头在
//! lingtai-mcp/tests/rest.rs。此处收敛「全命令」面：memory add / search / get / view、due /
//! generate / embed（export 本地直连不涉 REST；watch/local/doctor 见上）。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_memory::Lingtai;
use lingtai_server::{AppState, build_router_with_auth};

use crate::cli::args::{
    AddArgs, DueArgs, EmbedArgs, GenerateArgs, GenerateTarget, GetArgs, SearchArgs, ViewArgs,
};
use crate::cli::commands::generate;
use crate::cli::commands::{due, embed, memories};

/// e2e 共用 token（serve 与客户端配置两侧同值）。
const TOK: &str = "tok-e2e-m8";

/// 写客户端配置文件：server_url 指向测试 serve，token 可选。
fn config_at(path: &Path, url: &str, token: Option<&str>) -> PathBuf {
    let mut s = crate::config::settings::Settings::skeleton();
    s.set("client", "server_url", url).unwrap();
    if let Some(t) = token {
        s.set("client", "auth_token", t).unwrap();
    }
    s.save_to(path).unwrap();
    path.to_path_buf()
}

/// 起鉴权开启的真 serve（127.0.0.1:0），返回根地址。
fn spawn_authed_serve(rt: &tokio::runtime::Runtime, data: &Path) -> String {
    rt.block_on(async {
        let lt = Arc::new(Lingtai::open(data).unwrap());
        let backend = Arc::new(DirectBackend::with_defaults(Arc::clone(&lt)));
        let app = build_router_with_auth(
            AppState {
                lt,
                governance: lingtai_server::governance::GovernanceGate::default(),
                session_summary: lingtai_server::session_summary::GenState::default(),
                mcp: MemServer {
                    backend,
                    default_scope: "personal:default".into(),
                    skills_supply: true,
                },
                ldap: None,
                ldap_verifier: None,
                rate_limiter: None,
                oauth: None,
            },
            Some(TOK.into()),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        format!("http://{addr}")
    })
}

/// 带 token（[client] auth_token 配置链）全命令通过。
#[test]
fn all_client_commands_pass_with_token_config() {
    let data = tempfile::tempdir().unwrap();
    let cfg_dir = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let base = spawn_authed_serve(&rt, data.path());
    let with_tok = config_at(&cfg_dir.path().join("with.toml"), &base, Some(TOK));

    // add（stdout 末行 ULID；此处只断言成功）
    memories::add::execute(AddArgs {
        text: "鉴权端到端：客户端全链 token 注入冒烟正文".into(),
        r#type: Some("episodic".into()),
        title: Some("鉴权e2e".into()),
        scope: Some("personal:e2e".into()),
        tags: vec![],
        config: Some(with_tok.clone()),
    })
    .unwrap();

    // search / view：走同一 backend 链，输出 stdout
    memories::search::execute(SearchArgs {
        q: "鉴权 端到端".into(),
        r#type: None,
        scope: None,
        limit: 20,
        csv: false,
        json: false,
        config: Some(with_tok.clone()),
    })
    .unwrap();
    memories::view::execute(ViewArgs {
        scope: Some("personal:e2e".into()),
        max_lines: 10,
        config: Some(with_tok.clone()),
    })
    .unwrap();

    // get：经同链 backend 取一条命中 id（add 已入库）
    let be = memories::backend(Some(&with_tok)).unwrap();
    let hits = rt
        .block_on(be.search_with_limit("鉴权", None, None, 5))
        .unwrap();
    assert!(!hits.is_empty(), "add 后 search 应命中");
    memories::get::execute(GetArgs {
        id: hits[0].id.clone(),
        config: Some(with_tok.clone()),
    })
    .unwrap();

    // generate：agents-md 产物落盘
    generate::execute(GenerateArgs {
        target: GenerateTarget::AgentsMd,
        out: Some(work.path().join("AGENTS.md")),
        scope: None,
        project: None,
        machine: None,
        agent: None,
        per_memory: None,
        negatives: None,
        limit: None,
        config: Some(with_tok.clone()),
    })
    .unwrap();
    assert!(work.path().join("AGENTS.md").exists());

    // embed：未配 embedder → 200 embedded=0（鉴权面只看不再 401）
    embed::execute(EmbedArgs {
        batch: 4,
        config: Some(with_tok.clone()),
    })
    .unwrap();
}

/// 不带 token：全命令被 401 拒（错误消息透出 401，退出码 1）。
#[test]
fn all_client_commands_rejected_401_without_token() {
    let data = tempfile::tempdir().unwrap();
    let cfg_dir = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let base = spawn_authed_serve(&rt, data.path());
    let no_tok = config_at(&cfg_dir.path().join("without.toml"), &base, None);

    let e = memories::add::execute(AddArgs {
        text: "无凭证写入应被拒".into(),
        r#type: Some("episodic".into()),
        title: None,
        scope: None,
        tags: vec![],
        config: Some(no_tok.clone()),
    })
    .unwrap_err();
    assert!(e.to_string().contains("401"), "add: {e}");

    let e = memories::search::execute(SearchArgs {
        q: "任何词".into(),
        r#type: None,
        scope: None,
        limit: 20,
        csv: false,
        json: false,
        config: Some(no_tok.clone()),
    })
    .unwrap_err();
    assert!(e.to_string().contains("401"), "search: {e}");

    let e = memories::get::execute(GetArgs {
        id: "01ANYTHING".into(),
        config: Some(no_tok.clone()),
    })
    .unwrap_err();
    assert!(e.to_string().contains("401"), "get: {e}");

    // due 命令同链鉴权（缺省窗口 24h——401 面与窗口值无关）
    let e = memories::view::execute(ViewArgs {
        scope: None,
        max_lines: 10,
        config: Some(no_tok.clone()),
    })
    .unwrap_err();
    assert!(e.to_string().contains("401"), "view: {e}");
    let e = due::execute(DueArgs {
        scope: None,
        due_window_secs: 86_400,
        config: Some(no_tok.clone()),
    })
    .unwrap_err();
    assert!(e.to_string().contains("401"), "due: {e}");

    let e = generate::execute(GenerateArgs {
        target: GenerateTarget::AgentsMd,
        out: Some(work.path().join("AGENTS.md")),
        scope: None,
        project: None,
        machine: None,
        agent: None,
        per_memory: None,
        negatives: None,
        limit: None,
        config: Some(no_tok.clone()),
    })
    .unwrap_err();
    assert!(e.to_string().contains("401"), "generate: {e}");

    let e = embed::execute(EmbedArgs {
        batch: 4,
        config: Some(no_tok.clone()),
    })
    .unwrap_err();
    assert!(e.to_string().contains("401"), "embed: {e}");
}
