//! 模型接入设置（系统设置面）：`[llm.*]` 五个槽位（chat / chat_small /
//! embedding / reranker / vision）的库内覆盖——管理员在界面填写，存
//! `dream_state` kv（`settings:llm`），启动时叠加到文件配置之上（文件
//! 是基线，库内设置整槽覆盖；清空即回基线）。
//!
//! - 生效时机：**保存后即时生效**（`run()` 装配热刷新面——各消费槽
//!   共享句柄，保存成功后按新文档逐槽重建运行客户端；飞行中的调用持
//!   旧值自然跑完）。**跨进程传播**：热刷新只作用于处理请求的进程，
//!   其余副本（含跑 dream/采集的 worker）由各自的传播循环按
//!   [`PROPAGATE_INTERVAL_SECS`] 从库里重取拉平——进程内槽位即缓存，
//!   密文不变不解密不重建。设置面 GET 读前先拉平，读数恒为库内现行值。
//! - 机密：整份文档 AES-256-GCM 加密落库；主密钥 `[security] secrets_key`
//!   → 缺省 `<data_dir>/secrets.key`（首次保存时自动生成，0600）。读
//!   接口只回「已设置」布尔与尾 4 位。
//! - 向量维度：embedding 的 `dims` 锁定为开库维度（库内向量表维度在
//!   首次开库时定死；换维度需重建索引，不走本设置面）。

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use lingtai_llm::{ChatCfg, EmbedCfg, RerankFormat, RerankerCfg};
use lingtai_store::backend::StoreBackend;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::json;

use crate::AppState;
use crate::config::{LlmCfg, ServeConfig};

pub(crate) const SETTINGS_EVENT_UPDATED: &str = "settings.updated";

/// kv 键（`dream_state` 通用 kv，零契约扩形）。
pub const KV_KEY: &str = "settings:llm";

/// 探测调用的超时（秒）——管理面交互容忍度。
const PROBE_TIMEOUT_SECS: u64 = 15;

/// 五个槽位名（wire 键 = `[llm.*]` 段名；顺序即响应里的顺序）。
pub const SLOTS: [&str; 5] = ["chat", "chat_small", "embedding", "reranker", "vision"];

// ---- 库内文档 ----

/// 库内设置文档：每槽「整份生效配置」；None = 未覆盖（文件基线生效）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SavedLlm {
    #[serde(default)]
    pub chat: Option<ChatCfg>,
    #[serde(default)]
    pub chat_small: Option<ChatCfg>,
    #[serde(default)]
    pub embedding: Option<EmbedCfg>,
    #[serde(default)]
    pub reranker: Option<RerankerCfg>,
    #[serde(default)]
    pub vision: Option<ChatCfg>,
}

impl SavedLlm {
    /// 叠加到文件配置之上（启动单点）：在库的槽整槽覆盖；embedding 的
    /// `dims` 恒取 `store_dims`（开库维度）——声明值与之不符时以库为准，
    /// 避免设置面把嵌入模型配到与向量表相悖的维度。
    pub fn apply_to(&self, llm: &mut LlmCfg, store_dims: usize) {
        if let Some(c) = &self.chat {
            llm.chat = Some(c.clone());
        }
        if let Some(c) = &self.chat_small {
            llm.chat_small = Some(c.clone());
        }
        if let Some(e) = &self.embedding {
            let mut e = e.clone();
            e.dims = Some(store_dims);
            llm.embedding = Some(e);
        }
        if let Some(r) = &self.reranker {
            llm.reranker = Some(r.clone());
        }
        if let Some(c) = &self.vision {
            llm.vision = Some(c.clone());
        }
    }

    fn chat_slot(&self, slot: &str) -> Option<&ChatCfg> {
        match slot {
            "chat" => self.chat.as_ref(),
            "chat_small" => self.chat_small.as_ref(),
            "vision" => self.vision.as_ref(),
            _ => None,
        }
    }
}

// ---- 加密 ----

/// HKDF 输出长度标记（AES-256 密钥 = 32 字节）。
struct KeyLen32;

impl ring::hkdf::KeyType for KeyLen32 {
    fn len(&self) -> usize {
        32
    }
}

/// AES-256-GCM 密封盒：主密钥经 HKDF 派生出加密密钥（域分离，同一主
/// 密钥日后可服务其它机密面而不复用密钥流）。
pub struct SecretBox {
    key: ring::aead::LessSafeKey,
}

impl std::fmt::Debug for SecretBox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SecretBox(..)")
    }
}

impl SecretBox {
    /// 由 32 字节主密钥构造。
    pub fn new(master: &[u8; 32]) -> Result<Self, ring::error::Unspecified> {
        let salt = ring::hkdf::Salt::new(ring::hkdf::HKDF_SHA256, b"lingtai.settings.llm.v1");
        let prk = salt.extract(master);
        let okm = prk.expand(&[b"aead-key"], KeyLen32)?;
        let mut derived = [0u8; 32];
        okm.fill(&mut derived)?;
        let unbound = ring::aead::UnboundKey::new(&ring::aead::AES_256_GCM, &derived)?;
        Ok(Self {
            key: ring::aead::LessSafeKey::new(unbound),
        })
    }

    /// 密封：输出 base64(nonce ‖ ciphertext ‖ tag)；AAD 绑定 kv 键名
    /// （密文挪到别的键下即解不开）。
    pub fn seal(&self, plaintext: &[u8]) -> Result<String, ring::error::Unspecified> {
        use base64::Engine as _;
        use ring::rand::SecureRandom;
        let rng = ring::rand::SystemRandom::new();
        let mut nonce = [0u8; ring::aead::NONCE_LEN];
        rng.fill(&mut nonce)?;
        let mut sealed = plaintext.to_vec();
        self.key
            .seal_in_place_append_tag(
                ring::aead::Nonce::assume_unique_for_key(nonce),
                ring::aead::Aad::from(KV_KEY.as_bytes()),
                &mut sealed,
            )
            .map_err(|_| ring::error::Unspecified)?;
        let mut out = nonce.to_vec();
        out.extend_from_slice(&sealed);
        Ok(base64::engine::general_purpose::STANDARD.encode(out))
    }

    /// 开封（[`Self::seal`] 的逆）；密钥不符 / 密文损坏 → Err。
    pub fn open(&self, sealed: &str) -> Result<Vec<u8>, ring::error::Unspecified> {
        use base64::Engine as _;
        let in_out = base64::engine::general_purpose::STANDARD
            .decode(sealed)
            .map_err(|_| ring::error::Unspecified)?;
        if in_out.len() <= ring::aead::NONCE_LEN {
            return Err(ring::error::Unspecified);
        }
        let (nonce, body) = in_out.split_at(ring::aead::NONCE_LEN);
        let mut body = body.to_vec();
        self.key
            .open_in_place(
                ring::aead::Nonce::assume_unique_for_key(nonce.try_into().expect("12 字节 nonce")),
                ring::aead::Aad::from(KV_KEY.as_bytes()),
                &mut body,
            )
            .map(|plain| plain.to_vec())
    }
}

/// 主密钥来源（读接口回显给设置页：自动生成的密钥文件须随库备份）。
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum KeySource {
    /// `[security] secrets_key`。
    Config,
    /// `<data_dir>/secrets.key`（自动生成）。
    File,
    /// 密钥不可用（目录不可写 / 配置非法）——机密无法加解密。
    Unavailable,
}

// ---- 进程级运行态 ----

#[derive(Clone, Default)]
struct Runtime {
    secrets: Option<Arc<SecretBox>>,
    key_source: Option<KeySource>,
    key_path: Option<PathBuf>,
    /// 上次读到的库内文档密文（空串 = 无文档）——变更探测的单源：
    /// 保存接口与传播循环读回的密文与之相同即无事可做（不解密）。
    seen: String,
    /// 文件基线 `[llm.*]`（库内设置叠加**前**的值；热刷新重算生效
    /// 配置的起点）。
    base: LlmCfg,
    /// 开库向量维度（embedding 覆盖的 dims 锁定值）。
    dims: usize,
    /// 热刷新面（run() 装配；None = 未装配——仅未经 run() 的测试 app，
    /// 保存只落库不刷新；生产恒装配）。
    hot: Option<Arc<HotSlots>>,
}

// ---- 热刷新面（保存后即时生效） ----

/// 写入面双槽（`wire()` 穿段：DirectBackend 装配产物句柄 → serve_loop
/// 收集进热刷新面）。
pub(crate) type WriteSlots = (
    lingtai_mcp::direct::ExtractorSlot,
    lingtai_mcp::direct::JudgeSlot,
);

/// 热刷新装配参数（[`HotAttach::attach`] 入参——槽句柄全部为共享
/// Arc；run() 组合根构造）。
pub(crate) struct HotAttach {
    /// governance 开关快照（extract_on_add / judge_confidence——文件
    /// 配置，进程内不变；刷新时按开关 + 新 chat 重建写入面）。
    pub gov: crate::governance::GovernanceCfg,
    /// `[search] query_rewrite` 开关快照（同上）。
    pub query_rewrite: bool,
    /// 写入面 extractor/judge 双槽（DirectBackend 持有的同一条）。
    pub write: WriteSlots,
    /// dream 双客户端槽（调度器持有的同一条）。
    pub dream: crate::dream_sched::DreamChatsSlot,
    /// vision 客户端槽（采集调度器持有的同一条）。
    pub vision: crate::ingest_sched::VisionSlot,
    /// 门面句柄（库访问 + 检索三槽 setter——传播循环据此从库里重取并
    /// 重建）。
    pub lt: Arc<lingtai_memory::Lingtai>,
    /// 启动生效值（文件基线 + 启动时库内文档叠加后——GET running
    /// 视图的初值）。
    pub effective0: LlmCfg,
}

/// 热刷新面：共享槽句柄 + 基线/开关快照。[`HotAttach::attach`] 登记
/// 进进程级 Runtime；[`HotSlots::sync`] 从库里重取库内文档，变了才按
/// 「文件基线 + 新文档」重算生效配置并逐槽重建运行客户端。
pub struct HotSlots {
    base: LlmCfg,
    dims: usize,
    gov: crate::governance::GovernanceCfg,
    query_rewrite: bool,
    write: WriteSlots,
    dream: crate::dream_sched::DreamChatsSlot,
    vision: crate::ingest_sched::VisionSlot,
    lt: Arc<lingtai_memory::Lingtai>,
    /// 当前生效 LlmCfg（GET running 视图单源；启动初值 + 每次刷新更新）。
    effective: std::sync::RwLock<LlmCfg>,
    /// 本进程上次读到的库内文档密文（空串 = 无文档）；锁即「一次只做
    /// 一轮拉平」的串行位。
    seen: tokio::sync::Mutex<String>,
}

impl HotAttach {
    /// 登记进进程级 Runtime（后登记者持刷新权——生产单次；测试可
    /// 覆盖）。文件基线、维度与库内密文记录取自启动时 `init_and_apply`
    /// 存量（首轮传播不重复套用启动文档）。
    pub(crate) fn attach(self) {
        let (base, dims, seen) = {
            let rt = snapshot();
            (rt.base.clone(), rt.dims, rt.seen)
        };
        update(|r| {
            r.hot = Some(Arc::new(HotSlots {
                base,
                dims,
                gov: self.gov,
                query_rewrite: self.query_rewrite,
                write: self.write,
                dream: self.dream,
                vision: self.vision,
                lt: self.lt,
                effective: std::sync::RwLock::new(self.effective0),
                seen: tokio::sync::Mutex::new(seen),
            }));
        });
    }
}

impl HotSlots {
    /// 按新库内文档逐槽重建运行客户端（构造失败 = 能力关闭单次 warn
    /// ——与启动装配同口径的降级铁则）；同步生效快照。
    fn reapply(&self, next: &SavedLlm) {
        let mut llm = self.base.clone();
        next.apply_to(&mut llm, self.dims);
        crate::storage::apply_embedder_reranker(&self.lt, &llm);
        self.lt
            .set_query_rewriter(crate::storage::build_query_rewriter(
                self.query_rewrite,
                &llm,
            ));
        *self.dream.write().unwrap_or_else(|e| e.into_inner()) =
            crate::dream_sched::DreamChats::build(&llm);
        *self.write.0.write().unwrap_or_else(|e| e.into_inner()) =
            crate::storage::build_extractor(&self.gov, &llm);
        *self.write.1.write().unwrap_or_else(|e| e.into_inner()) =
            crate::storage::build_judge(&self.gov, &llm);
        *self.vision.write().unwrap_or_else(|e| e.into_inner()) = llm
            .vision
            .as_ref()
            .and_then(crate::ingest_sched::build_vision_client);
        *self.effective.write().unwrap_or_else(|e| e.into_inner()) = llm;
    }

    /// 从库里重取库内文档并拉平运行槽位（保存接口与传播循环共用的
    /// 单点）：读回的密文与上次相同 = 无事可做（不解密、不重建）；变了
    /// 才解密并按「文件基线 + 新文档」逐槽重建，记下新密文。读库失败
    /// 不动记录（下轮重试）；文档不可解密（主密钥变更）单次 warn、沿用
    /// 当前运行配置——在设置面重新保存可恢复。返回本轮是否套用了新
    /// 文档。
    pub(crate) async fn sync(&self) -> anyhow::Result<bool> {
        let mut seen = self.seen.lock().await;
        let raw = self
            .lt
            .store
            .get_dream_state(KV_KEY)
            .await?
            .unwrap_or_default();
        if *seen == raw {
            return Ok(false);
        }
        let secrets = snapshot().secrets;
        let applied = match open_doc(secrets.as_deref(), &raw) {
            Ok(doc) => {
                self.reapply(&doc);
                if doc != SavedLlm::default() {
                    tracing::info!(
                        slots = ?SLOTS.iter().filter(|s| slot_is_set(&doc, s)).collect::<Vec<_>>(),
                        "llm settings applied（热刷新：运行槽位已按库内文档重建）"
                    );
                }
                true
            }
            Err(e) => {
                tracing::warn!(error = %e, "库内模型接入设置不可读：沿用当前运行配置（在设置面重新保存可恢复）");
                false
            }
        };
        *seen = raw;
        Ok(applied)
    }

    /// 当前生效快照（GET running 视图）。
    pub(crate) fn effective(&self) -> LlmCfg {
        self.effective
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

/// 测试装配便利：哑写入面/dream/vision 槽
///（governance 关闭时写入面刷新恒 None，哑槽等价）；文件基线取存量
///（`init_with_ephemeral_key` 后 = 空基线）。
pub fn attach_hot_for_test(st: &AppState) {
    attach_hot_for_test_with_dream(
        st,
        Arc::new(std::sync::RwLock::new(crate::dream_sched::DreamChats {
            main: None,
            small: None,
        })),
    );
}

/// 测试装配：同 [`attach_hot_for_test`]，但 dream 槽由调用方传入（与
/// `spawn_dream_scheduler_with_chat_slot` 共用同一条，才能验证保存设置
/// 对运行中的 dream 调度器生效）。
pub fn attach_hot_for_test_with_dream(st: &AppState, dream: crate::dream_sched::DreamChatsSlot) {
    HotAttach {
        gov: crate::governance::GovernanceCfg::default(),
        query_rewrite: false,
        write: (
            Arc::new(std::sync::RwLock::new(None)),
            Arc::new(std::sync::RwLock::new(None)),
        ),
        dream,
        vision: Arc::new(std::sync::RwLock::new(None)),
        lt: Arc::clone(&st.lt),
        effective0: snapshot().base.clone(),
    }
    .attach();
}

/// 跨进程传播间隔（秒）：热刷新只作用于处理请求的进程，其余副本（含
/// 跑 dream/采集调度器的 worker）由各自的传播循环按此间隔从库里重取
/// ——进程内槽位即缓存，到期重取；密文不变不解密不重建。
pub(crate) const PROPAGATE_INTERVAL_SECS: u64 = 30;

/// 启动传播循环（`run()` 对所有角色调用一次——api 副本不跑调度器，
/// 但持有检索/生成/写入面槽位）。未装配热刷新面 = 不启动。
pub(crate) fn spawn_propagation() -> Option<tokio::task::JoinHandle<()>> {
    spawn_propagation_every(PROPAGATE_INTERVAL_SECS)
}

/// [`spawn_propagation`] 的间隔注入形态（集成测试用 1 秒观察拉平）。
pub fn spawn_propagation_every(interval_secs: u64) -> Option<tokio::task::JoinHandle<()>> {
    let hot = snapshot().hot?;
    Some(crate::sched::spawn_tick_loop(
        "llm_settings",
        interval_secs.max(1),
        "llm settings propagation: 本轮失败（下轮重试）",
        move || Some(hot),
        |hot: &mut Arc<HotSlots>, _first: bool| {
            let hot = Arc::clone(hot);
            crate::sched::boxed(async move { hot.sync().await.map(|_| ()) })
        },
    ))
}

static RUNTIME: OnceLock<Mutex<Runtime>> = OnceLock::new();

fn runtime() -> &'static Mutex<Runtime> {
    RUNTIME.get_or_init(|| Mutex::new(Runtime::default()))
}

fn snapshot() -> Runtime {
    runtime().lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn update<R>(f: impl FnOnce(&mut Runtime) -> R) -> R {
    f(&mut runtime().lock().unwrap_or_else(|e| e.into_inner()))
}

/// 启动装配（`prepare()` 在开库之后、任何 LLM 消费点建客户端之前
/// 调用）：①解析主密钥（配置 → 密钥文件自动生成 → 不可用）；②读库内
/// 设置叠加到 `cfg.llm`；③记下套用指纹。任一步失败都不阻断启动
/// （降级铁则）：密钥不可用 = 设置面只读；文档不可解密 = 沿用文件配置。
pub(crate) async fn init_and_apply(cfg: &mut ServeConfig, lt: &lingtai_memory::Lingtai) {
    let store_dims = crate::storage::embedding_dims(cfg);
    let (secrets, key_source, key_path) = resolve_secret_box(cfg);
    let (doc, seen) = match read_raw(&*lt.store).await {
        Ok(raw) => {
            let seen = raw.unwrap_or_default();
            match open_doc(secrets.as_deref(), &seen) {
                Ok(doc) => (doc, seen),
                Err(e) => {
                    tracing::warn!(error = %e, "库内模型接入设置不可读：沿用配置文件的 [llm.*]（在系统设置重新保存可恢复）");
                    (SavedLlm::default(), seen)
                }
            }
        }
        Err(e) => {
            tracing::warn!(error = %e, "库内模型接入设置不可读：沿用配置文件的 [llm.*]（在系统设置重新保存可恢复）");
            (SavedLlm::default(), String::new())
        }
    };
    if doc != SavedLlm::default() {
        tracing::info!(
            slots = ?SLOTS.iter().filter(|s| slot_is_set(&doc, s)).collect::<Vec<_>>(),
            "llm settings loaded from store (overrides [llm.*]; takes effect at startup)"
        );
    }
    let llm_base = cfg.llm.clone();
    doc.apply_to(&mut cfg.llm, store_dims);
    update(|r| {
        r.secrets = secrets;
        r.key_source = Some(key_source);
        r.key_path = key_path;
        r.seen = seen;
        r.base = llm_base;
        r.dims = store_dims;
    });
}

/// 测试 / 内嵌装配用：进程级一次性密钥（不落文件），库内密文记录取
/// 空（=「启动时无库内设置」）。重复调用 no-op。
pub fn init_with_ephemeral_key() {
    if snapshot().key_source.is_some() {
        return;
    }
    let mut master = [0u8; 32];
    use ring::rand::SecureRandom;
    ring::rand::SystemRandom::new()
        .fill(&mut master)
        .expect("system rng");
    let secrets = Arc::new(SecretBox::new(&master).expect("valid key"));
    update(|r| {
        r.secrets = Some(secrets);
        r.key_source = Some(KeySource::Unavailable);
    });
}

/// 测试用：登记文件基线 `[llm.*]`（生产由 [`init_and_apply`] 在启动时
/// 落定；须先于 [`HotAttach::attach`] 调用——热刷新面按登记时的基线重建）。
pub fn set_file_base_for_test(base: LlmCfg) {
    update(|r| r.base = base);
}

fn slot_is_set(doc: &SavedLlm, slot: &str) -> bool {
    match slot {
        "chat" => doc.chat.is_some(),
        "chat_small" => doc.chat_small.is_some(),
        "embedding" => doc.embedding.is_some(),
        "reranker" => doc.reranker.is_some(),
        "vision" => doc.vision.is_some(),
        _ => false,
    }
}

/// 主密钥解析：`[security] secrets_key`（64 位 hex 或 base64 的 32 字节）
/// → `<data_dir>/secrets.key`（缺则自动生成）→ 不可用。
fn resolve_secret_box(cfg: &ServeConfig) -> (Option<Arc<SecretBox>>, KeySource, Option<PathBuf>) {
    if let Some(raw) = cfg
        .security
        .secrets_key
        .as_deref()
        .filter(|k| !k.trim().is_empty())
    {
        return match parse_master_key(raw.trim()) {
            Ok(master) => (
                SecretBox::new(&master).ok().map(Arc::new),
                KeySource::Config,
                None,
            ),
            Err(e) => {
                tracing::error!(error = %e, "[security] secrets_key 非法：须为 64 位 hex 或 base64 的 32 字节");
                (None, KeySource::Unavailable, None)
            }
        };
    }
    let path = Path::new(&cfg.storage.data_dir).join("secrets.key");
    match load_or_create_key_file(&path) {
        Ok(master) => (
            SecretBox::new(&master).ok().map(Arc::new),
            KeySource::File,
            Some(path),
        ),
        Err(e) => {
            tracing::error!(error = %e, path = %path.display(), "主密钥文件不可用：系统设置将无法保存模型接入配置（可配置 [security] secrets_key）");
            (None, KeySource::Unavailable, Some(path))
        }
    }
}

/// 主密钥文件：存在则读；不存在则生成（0600，`create_new` 防并发覆盖）。
fn load_or_create_key_file(path: &Path) -> anyhow::Result<[u8; 32]> {
    use base64::Engine as _;
    if let Ok(raw) = std::fs::read_to_string(path) {
        return parse_master_key(raw.trim())
            .map_err(|e| anyhow::anyhow!("{}: {e}", path.display()));
    }
    let mut master = [0u8; 32];
    use ring::rand::SecureRandom;
    ring::rand::SystemRandom::new()
        .fill(&mut master)
        .map_err(|_| anyhow::anyhow!("system rng unavailable"))?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let encoded = base64::engine::general_purpose::STANDARD.encode(master);
    match opts.open(path) {
        Ok(mut f) => {
            use std::io::Write;
            f.write_all(encoded.as_bytes())?;
        }
        // 并发首启对手已建：读回即同一把
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            return parse_master_key(std::fs::read_to_string(path)?.trim());
        }
        Err(e) => return Err(e.into()),
    }
    Ok(master)
}

fn parse_master_key(raw: &str) -> anyhow::Result<[u8; 32]> {
    use base64::Engine as _;
    let bytes = if raw.len() == 64 && raw.is_ascii() {
        let mut out = [0u8; 32];
        for (i, pair) in raw.as_bytes().chunks(2).enumerate() {
            let hi = (pair[0] as char).to_digit(16);
            let lo = (pair[1] as char).to_digit(16);
            out[i] = ((hi.ok_or_else(|| anyhow::anyhow!("非 hex"))? << 4)
                | lo.ok_or_else(|| anyhow::anyhow!("非 hex"))?) as u8;
        }
        out
    } else {
        let v = base64::engine::general_purpose::STANDARD
            .decode(raw)
            .map_err(|e| anyhow::anyhow!("非 base64：{e}"))?;
        <[u8; 32]>::try_from(v.as_slice()).map_err(|_| anyhow::anyhow!("须为 32 字节"))?
    };
    Ok(bytes)
}

// ---- kv 读写 ----

/// 读库内文档密文；无行 = None。
async fn read_raw(store: &dyn StoreBackend) -> anyhow::Result<Option<String>> {
    store.get_dream_state(KV_KEY).await
}

/// 解密库内文档密文（空串 = 空文档）。密钥不可用而库内有密文 → Err。
fn open_doc(secrets: Option<&SecretBox>, raw: &str) -> anyhow::Result<SavedLlm> {
    if raw.is_empty() {
        return Ok(SavedLlm::default());
    }
    let Some(box_) = secrets else {
        anyhow::bail!("secrets key unavailable");
    };
    let plain = box_
        .open(raw)
        .map_err(|_| anyhow::anyhow!("settings:llm 解密失败（主密钥变更？）"))?;
    Ok(serde_json::from_slice(&plain)?)
}

/// 读库内文档；无行 = 空文档。密钥不可用而库内有密文 → Err。
pub(crate) async fn load(
    store: &dyn StoreBackend,
    secrets: Option<&SecretBox>,
) -> anyhow::Result<SavedLlm> {
    let raw = read_raw(store).await?;
    open_doc(secrets, raw.as_deref().unwrap_or(""))
}

async fn save(store: &dyn StoreBackend, secrets: &SecretBox, doc: &SavedLlm) -> anyhow::Result<()> {
    let sealed = secrets
        .seal(serde_json::to_string(doc)?.as_bytes())
        .map_err(|_| anyhow::anyhow!("settings:llm 加密失败"))?;
    store.set_dream_state(KV_KEY, &sealed).await
}

// ---- 脱敏视图 ----

/// 槽位脱敏：`api_key` 换成 `api_key_set` 布尔与 `api_key_hint`（尾 4
/// 位；短于 8 字符的密钥不出提示——短密钥尾 4 位等于泄大半）。
fn masked<T: Serialize>(cfg: &T) -> serde_json::Value {
    let mut v = serde_json::to_value(cfg).unwrap_or(serde_json::Value::Null);
    if let Some(obj) = v.as_object_mut() {
        let key = obj
            .remove("api_key")
            .and_then(|k| k.as_str().map(str::to_string));
        obj.insert(
            "api_key_set".into(),
            json!(key.as_deref().is_some_and(|k| !k.is_empty())),
        );
        if let Some(hint) = key
            .as_deref()
            .filter(|k| k.chars().count() >= 8)
            .map(key_hint)
        {
            obj.insert("api_key_hint".into(), json!(hint));
        }
    }
    v
}

fn key_hint(key: &str) -> String {
    let tail: String = key
        .chars()
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("…{tail}")
}

fn saved_view(doc: &SavedLlm) -> serde_json::Value {
    json!({
        "chat": doc.chat.as_ref().map(masked).unwrap_or(serde_json::Value::Null),
        "chat_small": doc.chat_small.as_ref().map(masked).unwrap_or(serde_json::Value::Null),
        "embedding": doc.embedding.as_ref().map(masked).unwrap_or(serde_json::Value::Null),
        "reranker": doc.reranker.as_ref().map(masked).unwrap_or(serde_json::Value::Null),
        "vision": doc.vision.as_ref().map(masked).unwrap_or(serde_json::Value::Null),
    })
}

/// 当前运行态的 `[llm.*]` 生效值（已装配热刷新面时随保存 / 传播更新）；
/// 未装配 = None（调用方回落启动快照）。
pub(crate) fn effective_llm() -> Option<LlmCfg> {
    snapshot().hot.map(|h| h.effective())
}

/// 当前运行态的脱敏槽位视图（[`crate::api::system::SystemConfigView::from_cfg`]
/// 装填——启动套用库内设置**之后**的 `[llm.*]` 生效值）。
pub(crate) fn running_view(llm: &LlmCfg) -> serde_json::Value {
    let n = serde_json::Value::Null;
    json!({
        "chat": llm.chat.as_ref().map(masked).unwrap_or(n.clone()),
        "chat_small": llm.chat_small.as_ref().map(masked).unwrap_or(n.clone()),
        "embedding": llm.embedding.as_ref().map(masked).unwrap_or(n.clone()),
        "reranker": llm.reranker.as_ref().map(masked).unwrap_or(n.clone()),
        "vision": llm.vision.as_ref().map(masked).unwrap_or(n),
    })
}

// ---- 校验 ----

fn is_http_url(raw: &str) -> bool {
    reqwest::Url::parse(raw).is_ok_and(|u| matches!(u.scheme(), "http" | "https"))
}

type FieldErr = (&'static str, String);

/// 密钥三态合并：键不在（None）= 沿用已存密钥；显式空串 = 清空；
/// 非空 = 覆盖。
fn merge_key(incoming: Option<String>, prev: Option<String>) -> Option<String> {
    match incoming {
        None => prev.filter(|k| !k.is_empty()),
        Some(k) if k.is_empty() => None,
        Some(k) => Some(k),
    }
}

/// PUT 对象里 `timeout_secs` 的三态落定：键不在 = 沿用；`null` = 清除
/// （回缺省）；数字 = 覆盖，0 不合法（判定经
/// `lingtai_llm::resolve_timeout_secs`，不另写比较）。
fn resolve_timeout(
    incoming: Option<Option<u64>>,
    inherited: Option<u64>,
) -> Result<Option<u64>, &'static str> {
    match incoming {
        None => Ok(inherited),
        Some(None) => Ok(None),
        Some(Some(v)) => lingtai_llm::resolve_timeout_secs(Some(v))
            .map(|_| Some(v))
            .map_err(|_| "超时须为不小于 1 的整数秒"),
    }
}

/// 重排槽对象补全（保存与探测共用）：键不在的形态 / 模型名 / 超时沿用
/// `from`，密钥三态合并同其它槽；空白模型名 = 未配；`timeout_secs`
/// 三态落定见 [`resolve_timeout`]（0 不合法）。
fn complete_reranker(
    r: RerankerPut,
    timeout_secs: Option<Option<u64>>,
    from: Option<RerankerCfg>,
) -> Result<RerankerCfg, &'static str> {
    let from = from.unwrap_or_default();
    Ok(RerankerCfg {
        base_url: r.base_url,
        api_key: merge_key(r.api_key, from.api_key),
        format: r.format.unwrap_or(from.format),
        model: r
            .model
            .unwrap_or(from.model)
            .filter(|m| !m.trim().is_empty()),
        timeout_secs: resolve_timeout(timeout_secs, from.timeout_secs)?,
    })
}

fn validate_chat(slot: &'static str, c: &ChatCfg) -> Result<(), FieldErr> {
    let base = match slot {
        "chat" => "chat",
        "chat_small" => "chat_small",
        _ => "vision",
    };
    if !is_http_url(&c.base_url) {
        return Err((field(base, "base_url"), "地址须为 http(s) URL".into()));
    }
    if c.model.trim().is_empty() {
        return Err((field(base, "model"), "模型名不能为空".into()));
    }
    Ok(())
}

fn field(slot: &'static str, name: &'static str) -> &'static str {
    match (slot, name) {
        ("chat", "base_url") => "chat.base_url",
        ("chat", "model") => "chat.model",
        ("chat_small", "base_url") => "chat_small.base_url",
        ("chat_small", "model") => "chat_small.model",
        ("vision", "base_url") => "vision.base_url",
        ("vision", "model") => "vision.model",
        ("embedding", "base_url") => "embedding.base_url",
        ("embedding", "model") => "embedding.model",
        ("embedding", "dims") => "embedding.dims",
        ("reranker", "base_url") => "reranker.base_url",
        ("chat", "timeout_secs") => "chat.timeout_secs",
        ("chat_small", "timeout_secs") => "chat_small.timeout_secs",
        ("vision", "timeout_secs") => "vision.timeout_secs",
        ("embedding", "timeout_secs") => "embedding.timeout_secs",
        ("reranker", "timeout_secs") => "reranker.timeout_secs",
        _ => slot,
    }
}

fn invalid(field: &'static str, msg: impl Into<String>) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "error": msg.into(), "code": "invalid", "field": field })),
    )
        .into_response()
}

/// 请求体不是合法 JSON / 字段类型不符：400（提取器默认的 422 纯文本
/// 改为带机器码的 JSON，前端可本地化）。
fn bad_body(detail: String) -> Response {
    invalid("body", format!("请求体不是合法的设置文档：{detail}"))
}

fn unavailable() -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({
            "error": "主密钥不可用，无法加解密模型接入设置（配置 [security] secrets_key 或确保数据目录可写后重启）",
            "code": "unavailable"
        })),
    )
        .into_response()
}

// ---- 端点 ----

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/api/system/settings/llm",
            get(get_settings).put(put_settings).delete(delete_settings),
        )
        .route("/api/system/settings/llm/test", post(test_settings))
}

/// `GET /api/system/settings/llm`：`{saved, running, vector_dims,
/// secrets_ready, key_source, key_path, unreadable}`——
/// `saved` = 库内覆盖（脱敏），`running` = 本次进程实际生效值（脱敏）。
async fn get_settings(
    State(st): State<Arc<AppState>>,
    auth: Option<axum::Extension<crate::auth::AuthContext>>,
) -> Response {
    if let Some(denied) = crate::auth::system_management_denied(auth.as_deref()) {
        return denied;
    }
    let rt = snapshot();
    // 读前先拉平：多副本部署下本副本可能落后于库内文档（传播循环
    // 30 秒一轮）——设置页读数恒反映库内现行值
    if let Some(hot) = rt.hot.clone()
        && let Err(e) = hot.sync().await
    {
        tracing::warn!(error = %e, "模型接入设置传播：读库失败（传播循环下轮重试）");
    }
    let (doc, unreadable) = match load(&*st.lt.store, rt.secrets.as_deref()).await {
        Ok(d) => (d, false),
        Err(_) => (SavedLlm::default(), true),
    };
    let running = rt
        .hot
        .as_ref()
        .map(|h| running_view(&h.effective()))
        .unwrap_or_else(|| st.system_config.llm_running.clone());
    (
        StatusCode::OK,
        Json(json!({
            "saved": saved_view(&doc),
            "running": running,
            "vector_dims": st.system_config.vector_dims,
            "secrets_ready": rt.secrets.is_some(),
            "key_source": rt.key_source,
            "key_path": rt.key_path.map(|p| p.display().to_string()),
            "unreadable": unreadable,
        })),
    )
        .into_response()
}

/// PUT 入参：每槽三态——键不在 = 不动；`null` = 清除覆盖（回文件
/// 基线）；对象 = 覆盖。对象里的 `api_key` 缺省沿用、空串清空；
/// `timeout_secs` 三态见 [`SlotPut`]；重排槽的 `format` / `model` 键不在
/// 同样沿用（见 [`RerankerPut`]）。
#[derive(Deserialize, Default)]
struct PutRequest {
    #[serde(default, deserialize_with = "slot_put_option")]
    chat: Option<Option<SlotPut<ChatCfg>>>,
    #[serde(default, deserialize_with = "slot_put_option")]
    chat_small: Option<Option<SlotPut<ChatCfg>>>,
    #[serde(default, deserialize_with = "slot_put_option")]
    embedding: Option<Option<SlotPut<EmbedCfg>>>,
    #[serde(default, deserialize_with = "slot_put_option")]
    reranker: Option<Option<SlotPut<RerankerPut>>>,
    #[serde(default, deserialize_with = "slot_put_option")]
    vision: Option<Option<SlotPut<ChatCfg>>>,
}

/// PUT 槽对象的收法：配置本体 + 三态键 `timeout_secs`（键不在 = 沿用、
/// `null` = 清除、数字 = 覆盖；配置文件里「键不在」与 `null` 同义，三态
/// 只在 PUT 层做）。解法先摘掉这一个键、其余原样按配置结构体收——
/// 槽对象的字段清单只在配置结构体一处，日后加字段不因漏抄一行被设置页
/// 的保存静默清掉。
#[derive(Debug, PartialEq)]
struct SlotPut<C> {
    cfg: C,
    timeout_secs: Option<Option<u64>>,
}

/// [`SlotPut`] 的对象解法：摘 `timeout_secs` 键（摘不到 = `None`、
/// `null` = `Some(None)`、其余按 `u64` 解），剩下的 `from_value` 成配置
/// 本体（`deny_unknown_fields` 照旧生效；对象之外的形态由本体的解法拒）。
fn slot_put_from_value<C: serde::de::DeserializeOwned>(
    mut obj: serde_json::Value,
) -> Result<SlotPut<C>, String> {
    let timeout_secs = match obj.as_object_mut().and_then(|m| m.remove("timeout_secs")) {
        None => None,
        Some(serde_json::Value::Null) => Some(None),
        Some(v) => Some(Some(
            serde_json::from_value::<u64>(v).map_err(|e| e.to_string())?,
        )),
    };
    let cfg = serde_json::from_value(obj).map_err(|e| e.to_string())?;
    Ok(SlotPut { cfg, timeout_secs })
}

/// `PutRequest` 槽位字段的 `deserialize_with`：外层 `null` → `Some(None)`
///（清槽，同 [`double_option`]）；对象 → [`slot_put_from_value`]。
fn slot_put_option<'de, C, D>(de: D) -> Result<Option<Option<SlotPut<C>>>, D::Error>
where
    C: serde::de::DeserializeOwned,
    D: Deserializer<'de>,
{
    match Option::<serde_json::Value>::deserialize(de)? {
        None => Ok(Some(None)),
        Some(obj) => slot_put_from_value(obj)
            .map(|p| Some(Some(p)))
            .map_err(serde::de::Error::custom),
    }
}

/// PUT 里重排槽的对象形态：`format` / `model` 键不在 = 沿用（上一份库内
/// 覆盖 → 文件基线）。直接按 [`RerankerCfg`] 收会让缺省形态 TEI 顶掉
/// 已存的 Cohere 形态——设置页表单只改地址也会把重排弄坏。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RerankerPut {
    base_url: String,
    #[serde(default)]
    api_key: Option<String>,
    #[serde(default)]
    format: Option<RerankFormat>,
    #[serde(default, deserialize_with = "double_option")]
    model: Option<Option<String>>,
}

/// 沿用源：写前库内覆盖的该槽 → 没有则文件基线 `[llm.*]` 的该槽。「留空
/// 则保持不变」对配置文件里的值同样成立（首次覆盖配置文件里带密钥的
/// 槽位，密钥不该悄悄丢掉）。
fn inherit<'a, T: Clone>(saved: Option<&'a T>, base: Option<&'a T>) -> Option<T> {
    saved.or(base).cloned()
}

fn double_option<'de, T, D>(de: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Ok(Some(Option::<T>::deserialize(de)?))
}

/// 一次写入涉及的槽位（审计 payload 与响应回显）。
#[derive(Default)]
struct Edit {
    slots: Vec<&'static str>,
    cleared: Vec<&'static str>,
}

/// chat 形态三槽（chat / chat_small / vision）的合并：`incoming` 为 None
/// = 键不在（不动）；校验失败回 [`FieldErr`]（端点层落 400）；`api_key` 与
/// `timeout_secs` 缺省沿用（沿用源 = 写前库内覆盖 → 文件基线 `base`，
/// 见 [`inherit`]；超时三态见 [`resolve_timeout`]）。
fn merge_chat(
    slot: &'static str,
    incoming: Option<Option<SlotPut<ChatCfg>>>,
    prev: &SavedLlm,
    base: &LlmCfg,
    next: &mut SavedLlm,
    edit: &mut Edit,
) -> Result<(), FieldErr> {
    let Some(incoming) = incoming else {
        return Ok(());
    };
    let cur = match slot {
        "chat_small" => &mut next.chat_small,
        "vision" => &mut next.vision,
        _ => &mut next.chat,
    };
    let base_slot = match slot {
        "chat_small" => base.chat_small.as_ref(),
        "vision" => base.vision.as_ref(),
        _ => base.chat.as_ref(),
    };
    match incoming {
        None => {
            if cur.take().is_some() {
                edit.cleared.push(slot);
            }
        }
        Some(SlotPut {
            cfg: mut c,
            timeout_secs,
        }) => {
            validate_chat(slot, &c)?;
            let inherited = inherit(prev.chat_slot(slot), base_slot);
            c.api_key = merge_key(
                c.api_key,
                inherited.as_ref().and_then(|p| p.api_key.clone()),
            );
            c.timeout_secs = resolve_timeout(
                timeout_secs,
                inherited.as_ref().and_then(|p| p.timeout_secs),
            )
            .map_err(|m| (field(slot, "timeout_secs"), m.into()))?;
            *cur = Some(c);
            edit.slots.push(slot);
        }
    }
    Ok(())
}

/// `PUT /api/system/settings/llm`：写库内覆盖文档（按槽三态）；200 回
/// `{saved, slots, cleared}`；审计 `settings.updated`
/// （payload 只含槽位名——密钥与地址都不进事件）。任一槽校验失败
/// 整次不写（无部分生效）。
async fn put_settings(
    State(st): State<Arc<AppState>>,
    auth: Option<axum::Extension<crate::auth::AuthContext>>,
    headers: axum::http::HeaderMap,
    result: Result<Json<PutRequest>, axum::extract::rejection::JsonRejection>,
) -> Response {
    if let Some(denied) = crate::auth::system_management_denied(auth.as_deref()) {
        return denied;
    }
    let Ok(Json(req)) = result else {
        return bad_body(result.err().map(|e| e.body_text()).unwrap_or_default());
    };
    let rt = snapshot();
    let Some(secrets) = rt.secrets.clone() else {
        return unavailable();
    };
    let prev = match load(&*st.lt.store, Some(secrets.as_ref())).await {
        Ok(d) => d,
        // 旧文档不可解密（密钥变更）：按空文档起步，本次保存即覆盖恢复
        Err(e) => {
            tracing::warn!(error = %e, "settings:llm 旧文档不可读，按空文档覆盖");
            SavedLlm::default()
        }
    };
    let dims = st.system_config.vector_dims;
    let base = snapshot().base;
    let mut next = prev.clone();
    let mut edit = Edit::default();
    for (slot, incoming) in [
        ("chat", req.chat),
        ("chat_small", req.chat_small),
        ("vision", req.vision),
    ] {
        if let Err((f, m)) = merge_chat(slot, incoming, &prev, &base, &mut next, &mut edit) {
            return invalid(f, m);
        }
    }
    if let Some(incoming) = req.embedding {
        match incoming {
            None => {
                if next.embedding.take().is_some() {
                    edit.cleared.push("embedding");
                }
            }
            Some(SlotPut {
                cfg: mut e,
                timeout_secs,
            }) => {
                if !is_http_url(&e.base_url) {
                    return invalid("embedding.base_url", "地址须为 http(s) URL");
                }
                if e.model.trim().is_empty() {
                    return invalid("embedding.model", "模型名不能为空");
                }
                if e.dims.is_some_and(|d| d != dims) {
                    return invalid(
                        "embedding.dims",
                        format!(
                            "向量维度须为 {dims}（库内向量表的维度；更换维度需重建索引，\
                             不能经设置面修改）"
                        ),
                    );
                }
                let inherited = inherit(prev.embedding.as_ref(), base.embedding.as_ref());
                e.api_key = merge_key(
                    e.api_key,
                    inherited.as_ref().and_then(|p| p.api_key.clone()),
                );
                e.timeout_secs = match resolve_timeout(
                    timeout_secs,
                    inherited.as_ref().and_then(|p| p.timeout_secs),
                ) {
                    Ok(t) => t,
                    Err(m) => return invalid(field("embedding", "timeout_secs"), m),
                };
                e.dims = Some(dims);
                next.embedding = Some(e);
                edit.slots.push("embedding");
            }
        }
    }
    if let Some(incoming) = req.reranker {
        match incoming {
            None => {
                if next.reranker.take().is_some() {
                    edit.cleared.push("reranker");
                }
            }
            Some(SlotPut {
                cfg: r,
                timeout_secs,
            }) => {
                if !is_http_url(&r.base_url) {
                    return invalid("reranker.base_url", "地址须为 http(s) URL");
                }
                match complete_reranker(
                    r,
                    timeout_secs,
                    inherit(prev.reranker.as_ref(), base.reranker.as_ref()),
                ) {
                    Ok(full) => {
                        next.reranker = Some(full);
                        edit.slots.push("reranker");
                    }
                    Err(m) => return invalid(field("reranker", "timeout_secs"), m),
                }
            }
        }
    }
    // 无变化：不写库、不落审计（幂等空转）
    if !edit.slots.is_empty() || !edit.cleared.is_empty() {
        if let Err(e) = save(&*st.lt.store, &secrets, &next).await {
            return crate::api::error_response(e);
        }
        crate::api::audit_domain_event(
            &st,
            SETTINGS_EVENT_UPDATED,
            &crate::api::user_mgmt_actor(&auth, &headers),
            json!({ "slots": edit.slots, "cleared": edit.cleared }),
        )
        .await;
    }
    // 热刷新：从库里重取并重建运行槽位——本进程同步生效；其它副本由
    // 各自的传播循环在一个周期内拉平（未装配 = no-op）
    if let Some(hot) = snapshot().hot.clone()
        && let Err(e) = hot.sync().await
    {
        tracing::warn!(error = %e, "模型接入设置已保存，但本进程热刷新读库失败（传播循环下轮重试）");
    }
    (
        StatusCode::OK,
        Json(json!({
            "saved": saved_view(&next),
            "slots": edit.slots,
            "cleared": edit.cleared,
        })),
    )
        .into_response()
}

/// `DELETE /api/system/settings/llm`：清空库内覆盖（全部回文件基线）；
/// 无覆盖时幂等 200、不落审计。
async fn delete_settings(
    State(st): State<Arc<AppState>>,
    auth: Option<axum::Extension<crate::auth::AuthContext>>,
    headers: axum::http::HeaderMap,
) -> Response {
    if let Some(denied) = crate::auth::system_management_denied(auth.as_deref()) {
        return denied;
    }
    let rt = snapshot();
    let Some(secrets) = rt.secrets.clone() else {
        return unavailable();
    };
    let doc = load(&*st.lt.store, Some(secrets.as_ref()))
        .await
        .unwrap_or_default();
    let cleared: Vec<&str> = SLOTS
        .iter()
        .copied()
        .filter(|s| slot_is_set(&doc, s))
        .collect();
    if cleared.is_empty() {
        // 幂等空转也拉平：库内已无覆盖而本副本仍按旧文档运行时回基线
        if let Some(hot) = rt.hot.clone()
            && let Err(e) = hot.sync().await
        {
            tracing::warn!(error = %e, "模型接入设置传播：读库失败（传播循环下轮重试）");
        }
        return (StatusCode::OK, Json(json!({}))).into_response();
    }
    if let Err(e) = st.lt.store.delete_dream_state(KV_KEY).await {
        return crate::api::error_response(e);
    }
    crate::api::audit_domain_event(
        &st,
        SETTINGS_EVENT_UPDATED,
        &crate::api::user_mgmt_actor(&auth, &headers),
        json!({ "slots": [], "cleared": cleared }),
    )
    .await;
    // 热刷新：清空覆盖 → 全部槽位回文件基线（未装配 = no-op）
    if let Some(hot) = rt.hot.clone()
        && let Err(e) = hot.sync().await
    {
        tracing::warn!(error = %e, "模型接入设置已清空，但本进程热刷新读库失败（传播循环下轮重试）");
    }
    (StatusCode::OK, Json(json!({}))).into_response()
}

/// 探测入参：`{slot, config}`——`config` 是该槽的配置（未带 `api_key`
/// 时用已存密钥，便于对已保存配置做探测）；探测**不落库**。
#[derive(Deserialize)]
struct TestRequest {
    slot: String,
    #[serde(default)]
    config: serde_json::Value,
}

/// `POST /api/system/settings/llm/test`：对给定配置发一次最小真实请求
/// ——恒 200，结果内联 `{ok, latency_ms, detail[, dims]}`（端点故障 /
/// 鉴权失败 / 维度不符都是「结果」，不是本接口的错误）；入参不合法
/// 才 400。
async fn test_settings(
    State(st): State<Arc<AppState>>,
    auth: Option<axum::Extension<crate::auth::AuthContext>>,
    result: Result<Json<TestRequest>, axum::extract::rejection::JsonRejection>,
) -> Response {
    if let Some(denied) = crate::auth::system_management_denied(auth.as_deref()) {
        return denied;
    }
    let Ok(Json(req)) = result else {
        return bad_body(result.err().map(|e| e.body_text()).unwrap_or_default());
    };
    let started = std::time::Instant::now();
    let rt = snapshot();
    let saved = load(&*st.lt.store, rt.secrets.as_deref())
        .await
        .unwrap_or_default();
    // 探测未带的密钥 / 形态沿用已存配置：库内覆盖 → 文件基线（与保存后
    // 的真实请求同一形状）
    let base = rt.base.clone();
    let dims = st.system_config.vector_dims;
    // 嵌入探测拿到的模型实际维度（维度不符时也回报，便于对账）
    let mut probed_dims: Option<usize> = None;
    let outcome: Result<Option<usize>, String> = match req.slot.as_str() {
        // 图片识别不实测图片：端点可达 + 鉴权通过即可（文本探测）
        "chat" | "chat_small" | "vision" => {
            let mut c: ChatCfg = match serde_json::from_value(req.config) {
                Ok(c) => c,
                Err(e) => return invalid("chat", format!("配置字段不合法：{e}")),
            };
            if !is_http_url(&c.base_url) {
                return invalid("chat.base_url", "地址须为 http(s) URL");
            }
            if c.api_key.is_none() {
                let base_slot = match req.slot.as_str() {
                    "chat_small" => base.chat_small.as_ref(),
                    "vision" => base.vision.as_ref(),
                    _ => base.chat.as_ref(),
                };
                c.api_key =
                    inherit(saved.chat_slot(&req.slot), base_slot).and_then(|p| p.api_key.clone());
            }
            probe_chat(&c).await.map(|_| None)
        }
        "embedding" => {
            let mut e: EmbedCfg = match serde_json::from_value(req.config) {
                Ok(e) => e,
                Err(e) => return invalid("embedding", format!("配置字段不合法：{e}")),
            };
            if !is_http_url(&e.base_url) {
                return invalid("embedding.base_url", "地址须为 http(s) URL");
            }
            if e.api_key.is_none() {
                e.api_key = inherit(saved.embedding.as_ref(), base.embedding.as_ref())
                    .and_then(|p| p.api_key.clone());
            }
            match probe_embedding(&e).await {
                Err(msg) => Err(msg),
                Ok(actual) => {
                    probed_dims = Some(actual);
                    if actual == dims {
                        Ok(Some(actual))
                    } else {
                        Err(format!(
                            "模型输出 {actual} 维，与库内向量表 {dims} 维不一致：该模型不能用于本库"
                        ))
                    }
                }
            }
        }
        "reranker" => {
            // 槽对象与 PUT 同款收法（摘 `timeout_secs` 三态键），否则重排
            // 槽的探测请求体会因为带这个键答 400
            let slot = match slot_put_from_value::<RerankerPut>(req.config) {
                Ok(p) => p,
                Err(e) => return invalid("reranker", format!("配置字段不合法：{e}")),
            };
            if !is_http_url(&slot.cfg.base_url) {
                return invalid("reranker.base_url", "地址须为 http(s) URL");
            }
            match complete_reranker(
                slot.cfg,
                slot.timeout_secs,
                inherit(saved.reranker.as_ref(), base.reranker.as_ref()),
            ) {
                Ok(full) => probe_reranker(&full).await.map(|_| None),
                Err(m) => Err(m.to_string()),
            }
        }
        other => {
            return invalid(
                "slot",
                format!("未知槽位 {other:?}（chat | chat_small | embedding | reranker | vision）"),
            );
        }
    };
    let latency_ms = started.elapsed().as_millis() as u64;
    let mut body = json!({ "ok": outcome.is_ok(), "latency_ms": latency_ms });
    if let Some(d) = probed_dims {
        body["dims"] = json!(d);
    }
    match outcome {
        Ok(_) => body["detail"] = json!("连接成功"),
        Err(detail) => body["detail"] = json!(detail),
    }
    (StatusCode::OK, Json(body)).into_response()
}

fn err_text(e: anyhow::Error) -> String {
    format!("{e:#}")
}

/// 一次文本探测。
async fn probe_chat(c: &ChatCfg) -> Result<(), String> {
    lingtai_llm::ChatClient::new(c)
        .and_then(|c| c.with_timeout_secs(PROBE_TIMEOUT_SECS))
        .map_err(err_text)?
        .complete("你是连通性探测器，只回复 ok。", "ping", 16)
        .await
        .map(|_| ())
        .map_err(err_text)
}

/// 嵌入探测：返回模型实际输出维度。
async fn probe_embedding(e: &EmbedCfg) -> Result<usize, String> {
    let vectors = lingtai_llm::EmbedClient::new(e)
        .and_then(|e| e.with_timeout_secs(PROBE_TIMEOUT_SECS))
        .map_err(err_text)?
        .embed(&["lingtai 连通性探测"])
        .await
        .map_err(err_text)?;
    vectors
        .first()
        .map(Vec::len)
        .ok_or_else(|| "模型未返回向量".to_string())
}

/// 精排探测（最小一次 rerank）。
async fn probe_reranker(r: &RerankerCfg) -> Result<(), String> {
    lingtai_llm::Reranker::new(r)
        .and_then(|r| r.with_timeout_secs(PROBE_TIMEOUT_SECS))
        .map_err(err_text)?
        .rerank(
            "lingtai 连通性探测",
            &["记忆条目甲".to_string(), "记忆条目乙".to_string()],
        )
        .await
        .map(|_| ())
        .map_err(err_text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn master() -> [u8; 32] {
        [7u8; 32]
    }

    #[test]
    fn secret_box_roundtrip_and_tamper_detection() {
        let b = SecretBox::new(&master()).unwrap();
        let sealed = b.seal(b"api_key=sk-secret").unwrap();
        assert_ne!(sealed, "api_key=sk-secret");
        assert!(!sealed.contains("sk-secret"), "密文不含明文");
        assert_eq!(b.open(&sealed).unwrap(), b"api_key=sk-secret");
        // 换主密钥 / 密文篡改 → 解不开
        assert!(SecretBox::new(&[8u8; 32]).unwrap().open(&sealed).is_err());
        let mut tampered = sealed.clone();
        tampered.replace_range(4..5, if &sealed[4..5] == "A" { "B" } else { "A" });
        assert!(b.open(&tampered).is_err(), "密文被改即拒");
        assert!(b.open("not-base64!!").is_err());
    }

    #[test]
    fn master_key_parses_hex_and_base64() {
        let hex = "00".repeat(32);
        assert_eq!(parse_master_key(&hex).unwrap(), [0u8; 32]);
        let b64 = {
            use base64::Engine as _;
            base64::engine::general_purpose::STANDARD.encode([9u8; 32])
        };
        assert_eq!(parse_master_key(&b64).unwrap(), [9u8; 32]);
        assert!(parse_master_key("zz").is_err());
        assert!(
            parse_master_key(&"0".repeat(63)).is_err(),
            "长度不是 32 字节"
        );
    }

    #[test]
    fn masking_hides_key_keeps_hint() {
        let v = masked(&ChatCfg {
            base_url: "http://x".into(),
            model: "m".into(),
            api_key: Some("sk-abcdef123456".into()),
            enable_thinking: None,
            timeout_secs: None,
        });
        assert!(v.get("api_key").is_none(), "密钥不出现：{v}");
        assert_eq!(v["api_key_set"], true);
        assert_eq!(v["api_key_hint"], "…3456");
        let short = masked(&ChatCfg {
            base_url: "http://x".into(),
            model: "m".into(),
            api_key: Some("abc".into()),
            enable_thinking: None,
            timeout_secs: None,
        });
        assert!(short.get("api_key_hint").is_none(), "短密钥不出尾位提示");
        let none = masked(&ChatCfg {
            base_url: "http://x".into(),
            model: "m".into(),
            api_key: None,
            enable_thinking: None,
            timeout_secs: None,
        });
        assert_eq!(none["api_key_set"], false);
    }

    #[test]
    fn apply_to_overrides_only_saved_slots_and_locks_dims() {
        let file_chat = ChatCfg {
            base_url: "http://file".into(),
            model: "file-model".into(),
            api_key: None,
            enable_thinking: None,
            timeout_secs: None,
        };
        let mut llm = LlmCfg {
            chat: Some(file_chat.clone()),
            chat_small: None,
            embedding: None,
            reranker: None,
            vision: None,
        };
        // 空文档：文件基线原样
        SavedLlm::default().apply_to(&mut llm, 1024);
        assert_eq!(llm.chat.as_ref().unwrap().model, "file-model");

        let doc = SavedLlm {
            chat: Some(ChatCfg {
                base_url: "http://db".into(),
                model: "db-model".into(),
                api_key: Some("k".into()),
                enable_thinking: None,
                timeout_secs: None,
            }),
            embedding: Some(EmbedCfg {
                base_url: "http://db".into(),
                model: "bge".into(),
                api_key: None,
                dims: Some(768),
                query_prefix: None,
                timeout_secs: None,
            }),
            ..Default::default()
        };
        doc.apply_to(&mut llm, 1024);
        assert_eq!(
            llm.chat.as_ref().unwrap().model,
            "db-model",
            "在库的槽覆盖文件"
        );
        assert_eq!(
            llm.embedding.as_ref().unwrap().dims,
            Some(1024),
            "维度锁定为开库维度"
        );
        assert!(llm.reranker.is_none(), "未覆盖的槽保持文件基线");
    }

    #[test]
    fn put_request_slot_tristate_parses() {
        let r: PutRequest = serde_json::from_str(r#"{"chat":null}"#).unwrap();
        assert_eq!(r.chat, Some(None), "null = 清除");
        assert_eq!(r.vision, None, "键不在 = 不动");
        let r: PutRequest =
            serde_json::from_str(r#"{"chat":{"base_url":"http://a","model":"m"}}"#).unwrap();
        assert_eq!(r.chat.unwrap().unwrap().cfg.model, "m");
        assert!(r.embedding.is_none());
    }

    /// `resolve_timeout` 三态与 0 拒：键不在 = 沿用；`null` = 清除；
    /// 数字 = 覆盖（盖过沿用源）；0 不合法（文案沿字段错中文口径）。
    #[test]
    fn resolve_timeout_inherits_clears_and_rejects_zero() {
        assert_eq!(
            resolve_timeout(None, Some(120)).unwrap(),
            Some(120),
            "键不在 = 沿用"
        );
        assert_eq!(resolve_timeout(None, None).unwrap(), None);
        assert_eq!(
            resolve_timeout(Some(None), Some(120)).unwrap(),
            None,
            "null = 清除"
        );
        assert_eq!(
            resolve_timeout(Some(Some(300)), Some(9)).unwrap(),
            Some(300),
            "数字 = 覆盖"
        );
        assert_eq!(
            resolve_timeout(Some(Some(0)), Some(120)).unwrap_err(),
            "超时须为不小于 1 的整数秒",
            "0 不合法"
        );
    }

    /// 槽对象里 `timeout_secs` 三态各一条：键不在 = `None`（沿用）、
    /// `null` = `Some(None)`（清除）、数字 = `Some(Some(_))`（覆盖）；
    /// 摘键之外未知键照旧被拒；给字符串被拒。
    #[test]
    fn put_request_separates_absent_null_and_value_timeout_secs() {
        let r: PutRequest =
            serde_json::from_str(r#"{"chat":{"base_url":"http://a","model":"m"}}"#).unwrap();
        let slot = r.chat.unwrap().unwrap();
        assert_eq!(slot.timeout_secs, None, "键不在 = None");
        assert_eq!(slot.cfg.model, "m", "其余字段原样按配置结构体收");
        let r: PutRequest = serde_json::from_str(
            r#"{"chat":{"base_url":"http://a","model":"m","timeout_secs":null}}"#,
        )
        .unwrap();
        assert_eq!(
            r.chat.unwrap().unwrap().timeout_secs,
            Some(None),
            "null = 清除"
        );
        let r: PutRequest = serde_json::from_str(
            r#"{"chat":{"base_url":"http://a","model":"m","timeout_secs":300}}"#,
        )
        .unwrap();
        assert_eq!(
            r.chat.unwrap().unwrap().timeout_secs,
            Some(Some(300)),
            "数字 = 覆盖"
        );
        assert!(
            serde_json::from_str::<PutRequest>(
                r#"{"chat":{"base_url":"http://a","model":"m","bogus":1}}"#
            )
            .is_err(),
            "摘键之外的未知键照旧被拒"
        );
        assert!(
            serde_json::from_str::<PutRequest>(
                r#"{"chat":{"base_url":"http://a","model":"m","timeout_secs":"300"}}"#
            )
            .is_err(),
            "timeout_secs 给字符串被拒"
        );
    }

    #[test]
    fn key_file_is_created_private_and_reused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("secrets.key");
        let first = load_or_create_key_file(&path).unwrap();
        assert!(path.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        assert_eq!(
            load_or_create_key_file(&path).unwrap(),
            first,
            "再次读回同一把"
        );
        assert_ne!(first, [0u8; 32]);
    }

    #[test]
    fn url_check_accepts_http_only() {
        assert!(is_http_url("http://127.0.0.1:9/v1"));
        assert!(is_http_url("https://api.example.com/v1"));
        assert!(!is_http_url("ftp://x"));
        assert!(!is_http_url("not-a-url"));
    }
}
