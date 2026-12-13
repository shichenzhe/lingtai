//! docs 摄取内嵌图片 VLM 描述（spec
//! docs/archive/specs/2026-11-28-lingtai-m82-llm-model-split-design.md §3.2）。
//!
//! 纯文本后处理：解析 markdown `![alt](rel)` 引用 → 读图 →（缓存查）
//! → 预处理（长边 1568 缩放 + JPEG q85）→ describer →
//! 占位行替换。**ingest 零 core 依赖**：describer 是注入
//! trait，实现在 CLI/serve 消费侧。全链 fail-open：读/解
//! 码/VLM 失败保留原行 + 计数，不阻断文件摄取。

use std::path::Path;

use anyhow::{Context as _, Result};
use base64::Engine as _;
use sha2::{Digest, Sha256};

/// 长边上限（Claude 官方口径，常量硬编码）。
const IMG_LONG_EDGE: u32 = 1568;
/// 重编码 JPEG 质量。
const JPEG_Q: u8 = 85;

/// VLM 描述器注入点。`image_b64` 是标准 base64（无 data 前缀）。
///
/// `#[async_trait]`：原生 AFIT 不 dyn 兼容（E0038），而本模块以
/// `&dyn ImageDescriber` 注入；`Send + Sync` 超约束保证 trait 对象可跨
/// await 持有（消费侧 serve/CLI 在 tokio::spawn 调度循环内调用）。
#[async_trait::async_trait]
pub trait ImageDescriber: Send + Sync {
    async fn describe(&self, image_b64: &str, mime: &str) -> Result<String>;
}

/// 原图 sha256 → 描述文本的目录缓存（键 = 原图指纹）。
#[derive(Clone)]
pub struct ImgDescCache {
    dir: std::path::PathBuf,
}

impl ImgDescCache {
    pub fn new(dir: impl Into<std::path::PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn get(&self, sha256_hex: &str) -> Option<String> {
        std::fs::read_to_string(self.dir.join(format!("{sha256_hex}.txt"))).ok()
    }

    /// 原子写：tmp + rename；目录惰性建；写失败静默（缓存是增益件）。
    pub fn put(&self, sha256_hex: &str, desc: &str) {
        let _ = std::fs::create_dir_all(&self.dir);
        let final_p = self.dir.join(format!("{sha256_hex}.txt"));
        let tmp_p = self.dir.join(format!("{sha256_hex}.txt.tmp"));
        if std::fs::write(&tmp_p, desc).is_ok() {
            let _ = std::fs::rename(&tmp_p, &final_p);
        }
    }
}

/// 预处理：解码 → 长边 >1568 等比缩 → JPEG q85 重编码；
/// 小图原样透传（防多重压缩伪影）。GIF 取首帧（解码器天然行为）。
/// 解码带 Limits——宽/高上限 16384、解码分配上限 512MB，超限
/// （如解压炸弹图）按解码失败走 fail-open，不 OOM。
fn prep_image(bytes: &[u8]) -> Result<(String, String)> {
    let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    limits.max_alloc = Some(512 * 1024 * 1024);
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .with_context(|| "guess image format")?;
    reader.limits(limits);
    let img = reader
        .decode()
        .with_context(|| "decode image (limits: ≤16384×16384 / alloc ≤512MB)")?;
    let (w, h) = (img.width(), img.height());
    if w.max(h) <= IMG_LONG_EDGE {
        let mime = image_guess_mime(bytes);
        return Ok((b64(bytes), mime));
    }
    let scaled = img.resize(
        IMG_LONG_EDGE,
        IMG_LONG_EDGE,
        image::imageops::FilterType::Triangle,
    );
    let mut out = Vec::new();
    let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, JPEG_Q);
    scaled.to_rgb8().write_with_encoder(enc)?;
    Ok((b64(&out), "image/jpeg".to_string()))
}

/// 按魔数猜 mime（不信任扩展名）。
fn image_guess_mime(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        "image/png".into()
    } else if bytes.starts_with(&[0xFF, 0xD8]) {
        "image/jpeg".into()
    } else if bytes.starts_with(b"GIF8") {
        "image/gif".into()
    } else if bytes.len() >= 12 && &bytes[8..12] == b"WEBP" {
        "image/webp".into()
    } else {
        "application/octet-stream".into()
    }
}

/// 内嵌引用正则：alt 不含 `]`、路径不含空白与 `)`（含空格的 `<>` 形态
/// 不匹配 → 原样保留，fail-open 同款边界）。
fn img_refs(text: &str) -> Vec<(usize, usize, String, String)> {
    // (start, end, alt, path)——手写扫描避免正则依赖面（regex 已在
    // workspace，但两字符匹配手写更直白）
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i + 1 < b.len() {
        if b[i] == b'!'
            && b[i + 1] == b'['
            && let Some(close) = text[i + 2..].find("](")
        {
            let alt_end = i + 2 + close;
            if let Some(pclose) = text[alt_end + 2..].find(')') {
                let path_end = alt_end + 2 + pclose;
                let alt = &text[i + 2..alt_end];
                let path = &text[alt_end + 2..path_end];
                if !path.is_empty()
                        && !path.chars().any(|c| c.is_whitespace())
                        && !path.starts_with("http://")
                        && !path.starts_with("https://")
                        && !path.starts_with('/')
                        // 路径分量含 `..` 拒绝（`/` 与 `\` 双分隔）——
                        // `![](../..)` 逃出 md_dir 的遍历面归零；与 URL/
                        // 绝对路径同款静默直通
                        && !path.split(['/', '\\']).any(|seg| seg == "..")
                {
                    out.push((i, path_end + 1, alt.to_string(), path.to_string()));
                }
                i = path_end + 1;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// 主入口：返回 (替换后文本, described, failed)。`describer = None`
/// 直通（零漂移短路）。占位行：
/// `[图片 alt="<alt>" path="<原路径>" sha256="<16hex>"] <描述>`
pub async fn describe_md_images(
    text: &str,
    md_dir: &Path,
    describer: Option<&dyn ImageDescriber>,
    cache: Option<&ImgDescCache>,
) -> (String, usize, usize) {
    let Some(describer) = describer else {
        return (text.to_string(), 0, 0);
    };
    let refs = img_refs(text);
    if refs.is_empty() {
        return (text.to_string(), 0, 0);
    }
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    let mut ok = 0;
    let mut fail = 0;
    for (start, end, alt, path) in refs {
        out.push_str(&text[cursor..start]);
        cursor = end;
        let resolved = md_dir.join(&path);
        let attempt = async {
            // 读文件与解码缩放（IO/CPU 密集）丢 blocking 池，防
            // serve async worker 长停；行为与同步版等价
            let resolved_io = resolved.clone();
            let bytes = tokio::task::spawn_blocking(move || std::fs::read(&resolved_io))
                .await
                .map_err(|e| anyhow::anyhow!("read join: {e}"))??;
            let digest = Sha256::digest(&bytes);
            let hex = hex_encode(&digest);
            if let Some(desc) = cache.and_then(|c| c.get(&hex)) {
                return Ok::<_, anyhow::Error>((hex, desc));
            }
            let (b64, mime) = tokio::task::spawn_blocking(move || prep_image(&bytes))
                .await
                .map_err(|e| anyhow::anyhow!("prep join: {e}"))??;
            let desc = describer.describe(&b64, &mime).await?;
            if let Some(c) = cache {
                c.put(&hex, &desc);
            }
            Ok((hex, desc))
        };
        match attempt.await {
            Ok((hex, desc)) => {
                let desc = desc.replace('\n', " ");
                out.push_str(&format!(
                    "[图片 alt=\"{alt}\" path=\"{path}\" sha256=\"{}\"] {desc}",
                    &hex[..16]
                ));
                ok += 1;
            }
            Err(e) => {
                tracing::warn!(file = %resolved.display(), error = %e, "vision: 图片描述失败保留原行");
                out.push_str(&text[start..end]);
                fail += 1;
            }
        }
    }
    out.push_str(&text[cursor..]);
    (out, ok, fail)
}

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

// ---- session JSONL 占位行回填（M102 R4-D2：多模态三步走收官）----
//
// claude-code adapter 的 image part 落 `[图片 sha256=<64hex> mime=<m>
// bytes=<n>]` 占位行（M70 冻结格式），原料字节经 RawSegment.images 旁路
// 回流（adapter 零 IO 依赖不破）。本节：原料落 `<raw_dir>/<sha256>.bin`
// 盘缓存 → 占位行扫替 →（缓存查）→ prep_image → describer → 占位行内
// 追加描述 ` <desc>`（锚不变，docs 面 M93 产物同形态）。全链 fail-open。

/// session 占位行扫描：`(start, end, sha256_hex)`。手写扫描（img_refs
/// 同风格）；`sha256=?` 退化行（无指纹）不匹配——天然跳过。
fn session_img_placeholders(text: &str) -> Vec<(usize, usize, String)> {
    let mut out = Vec::new();
    let mut rest = text;
    let mut base = 0usize;
    while let Some(i) = rest.find("[图片 sha256=") {
        let start = base + i;
        let after_prefix = &rest[i + "[图片 sha256=".len()..];
        let Some(close) = after_prefix.find(']') else {
            break;
        };
        let inner = &after_prefix[..close];
        let end = start + "[图片 sha256=".len() + close + 1;
        // hex 段 = ] 前首个空白前 token；64 位 hex 才认（？退化排除）
        let hex = inner.split_whitespace().next().unwrap_or("");
        if hex.len() == 64 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
            out.push((start, end, hex.to_string()));
        }
        rest = &text[end..];
        base = end;
    }
    out
}

/// 原料落盘 `<raw_dir>/<sha256>.bin`（原子写 tmp+rename；已存在幂等跳过
/// ——同图跨会话只写一次；写失败 false 降级为仅本轮内存可用，fail-open）。
pub fn store_raw_image(raw_dir: &Path, sha256_hex: &str, data_b64: &str) -> bool {
    use base64::Engine as _;
    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data_b64) else {
        return false;
    };
    let final_p = raw_dir.join(format!("{sha256_hex}.bin"));
    if final_p.exists() {
        return true;
    }
    if !private_dir(raw_dir) {
        return false;
    }
    let tmp_p = raw_dir.join(format!("{sha256_hex}.bin.tmp"));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let written = opts
        .open(&tmp_p)
        .and_then(|mut f| std::io::Write::write_all(&mut f, &bytes));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp_p);
        return false;
    }
    std::fs::rename(&tmp_p, &final_p).is_ok()
}

/// 原图目录尽量收紧成仅本人可读写（目录 0700）：会话里粘贴的截图可能
/// 是任何内容。收紧是尽力而为——不支持权限位的文件系统上 chmod 会失败，
/// 告警后照常：少收紧一次也比图片描述整体失效强。
fn private_dir(dir: &std::path::Path) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    #[cfg(unix)]
    restrict(dir);
    true
}

#[cfg(unix)]
fn restrict(path: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Err(e) = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)) {
        tracing::warn!(path = %path.display(), error = %e, "vision: 原图目录收紧权限失败，照常继续");
    }
}

/// session 占位行回填主入口（serve ingest_sched 与 CLI session ingest
/// 双点同构消费）：`segments` 原位改写。原料来源优先级：本批
/// `RawSegment.images`（内存）→ `<raw_dir>/<sha256>.bin`（跨轮盘缓存）。
/// describer = None 只落盘不描述（描述可后补——增益件分离）。返回
/// (耗时, ok, fail)——describe_md_images 同返回形态。
pub async fn backfill_session_images(
    segments: &mut [crate::adapter::RawSegment],
    raw_dir: &Path,
    describer: Option<&dyn ImageDescriber>,
    cache: Option<&ImgDescCache>,
) -> (std::time::Duration, usize, usize) {
    let t0 = std::time::Instant::now();
    // 1) 原料落盘（与描述解耦——describer None 也可落）
    let mut mem: std::collections::HashMap<String, String> = Default::default();
    for seg in segments.iter() {
        for img in &seg.images {
            if store_raw_image(raw_dir, &img.sha256_hex, &img.data_b64) {
                mem.insert(img.sha256_hex.clone(), img.data_b64.clone());
            }
        }
    }
    let Some(describer) = describer else {
        return (t0.elapsed(), 0, 0);
    };
    // 2) 逐消息扫占位行 → 描述 → 原位追加
    let mut ok = 0;
    let mut fail = 0;
    for seg in segments.iter_mut() {
        for (_, text, _) in seg.messages.iter_mut() {
            let refs = session_img_placeholders(text);
            if refs.is_empty() {
                continue;
            }
            // 描述完一张就写回一张：投递进程给这一步设了总时限，取消时已经
            // 描述完的留在消息里（按消息攒着写的话，超时落在消息中途，这条
            // 消息里已描述的也没了）。shift = 已写回的描述把后面顶出去的距离
            let mut shift = 0usize;
            for (_, end, hex) in refs {
                let attempt = async {
                    if let Some(desc) = cache.and_then(|c| c.get(&hex)) {
                        return Ok::<_, anyhow::Error>(desc);
                    }
                    // 字节：内存原料 → 盘缓存
                    let bytes = if let Some(b64) = mem.get(&hex) {
                        base64::engine::general_purpose::STANDARD
                            .decode(b64)
                            .map_err(|e| anyhow::anyhow!("decode mem b64: {e}"))?
                    } else {
                        let p = raw_dir.join(format!("{hex}.bin"));
                        tokio::task::spawn_blocking(move || std::fs::read(&p))
                            .await
                            .map_err(|e| anyhow::anyhow!("read join: {e}"))?
                            .map_err(|e| anyhow::anyhow!("read raw: {e}"))?
                    };
                    let (b64, mime) = tokio::task::spawn_blocking(move || prep_image(&bytes))
                        .await
                        .map_err(|e| anyhow::anyhow!("prep join: {e}"))??;
                    let desc = describer.describe(&b64, &mime).await?;
                    if let Some(c) = cache {
                        c.put(&hex, &desc);
                    }
                    Ok(desc)
                };
                match attempt.await {
                    Ok(desc) => {
                        let desc = desc.replace('\n', " ");
                        let mut add = String::with_capacity(desc.len() + 1);
                        add.push(' ');
                        add.push_str(&desc);
                        text.insert_str(end + shift, &add);
                        shift += add.len();
                        ok += 1;
                    }
                    Err(e) => {
                        tracing::warn!(sha256 = %hex, error = %e,
                            "vision: session 图片描述失败保留原占位行");
                        fail += 1;
                    }
                }
            }
        }
    }
    (t0.elapsed(), ok, fail)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountingDescriber {
        hits: AtomicUsize,
    }
    #[async_trait::async_trait]
    impl ImageDescriber for CountingDescriber {
        async fn describe(&self, _b64: &str, _mime: &str) -> anyhow::Result<String> {
            self.hits.fetch_add(1, Ordering::SeqCst);
            Ok("一张测试图".into())
        }
    }

    fn png_bytes(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbImage::new(w, h);
        let mut buf = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut buf, image::ImageFormat::Png)
            .unwrap();
        buf.into_inner()
    }

    fn tempdir() -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!(
            "lt-vision-test-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
        ));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// 替换格式锁：`![alt](pic.png)` → `[图片 alt="alt" path="pic.png"
    /// sha256="<16hex>"] 一张测试图`；describer 恰被调一次。
    #[tokio::test]
    async fn replaces_embedded_ref_with_described_placeholder() {
        let dir = tempdir();
        std::fs::write(dir.join("pic.png"), png_bytes(1, 1)).unwrap();
        let d = CountingDescriber {
            hits: Default::default(),
        };
        let (out, ok, fail) =
            describe_md_images("前文\n![截图](pic.png)\n后文", &dir, Some(&d), None).await;
        assert_eq!(ok, 1);
        assert_eq!(fail, 0);
        assert!(
            out.starts_with("前文\n[图片 alt=\"截图\" path=\"pic.png\" sha256=\""),
            "{out}"
        );
        assert!(out.ends_with("\"] 一张测试图\n后文"), "{out}");
        assert_eq!(d.hits.load(Ordering::SeqCst), 1);
    }

    /// 缓存命中：同图二次调用 describer 不再被调。
    #[tokio::test]
    async fn cache_hit_skips_describer() {
        let dir = tempdir();
        std::fs::write(dir.join("a.png"), png_bytes(1, 1)).unwrap();
        let cache = ImgDescCache::new(dir.join("cache"));
        let d = CountingDescriber {
            hits: Default::default(),
        };
        let first = describe_md_images("![](a.png)", &dir, Some(&d), Some(&cache)).await;
        assert_eq!(first.1, 1);
        let second = describe_md_images("![](a.png)", &dir, Some(&d), Some(&cache)).await;
        assert_eq!(second.1, 1, "命中也算 described");
        assert_eq!(d.hits.load(Ordering::SeqCst), 1, "二次应走缓存");
    }

    /// fail-open：文件缺失 → 原行保留 + fail 计数；describer 不被调。
    #[tokio::test]
    async fn missing_file_keeps_line_and_counts_fail() {
        let dir = tempdir();
        let d = CountingDescriber {
            hits: Default::default(),
        };
        let (out, ok, fail) = describe_md_images("![x](nope.png)", &dir, Some(&d), None).await;
        assert_eq!((ok, fail), (0, 1));
        assert_eq!(out, "![x](nope.png)");
    }

    /// http URL / 绝对路径 / 描述器缺席：原样直通零计数。
    #[tokio::test]
    async fn urls_absolute_and_no_describer_passthrough() {
        let dir = tempdir();
        let text = "![a](https://x.y/p.png)\n![b](/abs/p.png)\n![c](pic.png)";
        let (out, ok, fail) = describe_md_images(text, &dir, None, None).await;
        assert_eq!((ok, fail), (0, 0));
        assert_eq!(out, text);
    }

    /// 预处理：2000×1000 → describer 收到的图长边 ≤1568 且 mime 为
    /// image/jpeg；1×1 小图原样透传（b64 == 原字节 base64、mime image/png）。
    #[tokio::test]
    async fn prep_scales_big_and_passes_small() {
        let raw = png_bytes(2000, 1000);
        let (b64, mime) = prep_image(&raw).unwrap();
        assert_eq!(mime, "image/jpeg");
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(&b64)
            .unwrap();
        let img = image::load_from_memory(&bytes).unwrap();
        assert!(img.width().max(img.height()) <= IMG_LONG_EDGE);
        // 小图透传：b64 = 原样
        let small = png_bytes(1, 1);
        let (sb64, smime) = prep_image(&small).unwrap();
        assert_eq!(smime, "image/png");
        let sbytes = base64::engine::general_purpose::STANDARD
            .decode(&sb64)
            .unwrap();
        assert_eq!(sbytes, small);
    }

    /// 路径分量含 `..` → 与 URL/绝对路径同款静默直通（不读文件、
    /// 不计数、describer 不调）——`![](../evil.png)` 逃出 md_dir 的
    /// 路径遍历面归零。
    #[tokio::test]
    async fn parent_dir_components_rejected_silently() {
        let dir = tempdir();
        // 父目录真放一张合法图：若守卫失守会被读到（describer 计数>0）
        std::fs::write(dir.join("evil.png"), png_bytes(1, 1)).unwrap();
        let sub = dir.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let d = CountingDescriber {
            hits: Default::default(),
        };
        let text = "![](../evil.png)\n![](a/../../evil.png)";
        let (out, ok, fail) = describe_md_images(text, &sub, Some(&d), None).await;
        assert_eq!((ok, fail), (0, 0), "守卫拒绝应静默零计数");
        assert!(out.contains("![](../evil.png)"), "{out}");
        assert!(out.contains("![](a/../../evil.png)"), "{out}");
        assert_eq!(
            d.hits.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "不得读父目录文件"
        );
    }

    /// 超宽图（16385×1，超解码上限 16384）触发 Limits 拒解 →
    /// 走既有 fail-open（保留原行 + fail 计数，describer 不达）。
    #[tokio::test]
    async fn oversized_image_rejected_by_limits_fail_open() {
        let dir = tempdir();
        std::fs::write(dir.join("huge.png"), png_bytes(16385, 1)).unwrap();
        let d = CountingDescriber {
            hits: Default::default(),
        };
        let (out, ok, fail) = describe_md_images("![](huge.png)", &dir, Some(&d), None).await;
        assert_eq!((ok, fail), (0, 1), "Limits 拒解应计 fail 一次");
        assert_eq!(out, "![](huge.png)");
        assert_eq!(
            d.hits.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "超限图不得达 describer"
        );
    }

    // ---- session JSONL 占位行回填（M102 R4-D2）----

    use crate::adapter::{RawImage, RawSegment, Role};

    fn seg_with(messages: Vec<(&str, &str)>, images: Vec<RawImage>) -> RawSegment {
        RawSegment {
            session_key: "s".into(),
            project: "p".into(),
            messages: messages
                .into_iter()
                .map(|(role, text)| {
                    (
                        if role == "user" {
                            Role::User
                        } else {
                            Role::Assistant
                        },
                        text.to_string(),
                        "2026-12-06T00:00:00Z".to_string(),
                    )
                })
                .collect(),
            images,
        }
    }

    fn png_img(png: &[u8]) -> RawImage {
        use base64::Engine as _;
        use sha2::{Digest, Sha256};
        let fp = Sha256::digest(png);
        RawImage {
            sha256_hex: format!("{fp:x}"),
            mime: "image/png".into(),
            data_b64: base64::engine::general_purpose::STANDARD.encode(png),
        }
    }

    fn placeholder_for(img: &RawImage) -> String {
        format!("[图片 sha256={} mime=image/png bytes=70]", img.sha256_hex)
    }

    /// 原图（会话里粘贴的截图，可能是任何内容）落盘后仅本人可读写。
    #[cfg(unix)]
    #[test]
    fn raw_images_are_private_to_the_owner() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempdir();
        let sha = "a".repeat(64);
        assert!(store_raw_image(&dir, &sha, "aGVsbG8="));
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir), 0o700, "目录");
        assert_eq!(mode(&dir.join(format!("{sha}.bin"))), 0o600, "文件");
    }

    /// 收紧不了权限（这里的目录被加了不可改标志；不支持权限位的文件系统
    /// 也一样）也照常用它：少收紧一次，也比图片描述整体失效强。
    #[cfg(target_os = "macos")]
    #[test]
    fn a_raw_dir_whose_permissions_cannot_be_changed_is_still_used() {
        struct Unflag(std::path::PathBuf);
        impl Drop for Unflag {
            fn drop(&mut self) {
                let _ = std::process::Command::new("/usr/bin/chflags")
                    .arg("nouchg")
                    .arg(&self.0)
                    .status();
            }
        }
        let dir = tempdir();
        let raw = dir.join("raw");
        std::fs::create_dir_all(&raw).unwrap();
        let flagged = std::process::Command::new("/usr/bin/chflags")
            .arg("uchg")
            .arg(&raw)
            .status()
            .unwrap()
            .success();
        let _unflag = Unflag(raw.clone());
        // 加不上标志（系统限制）就测不了
        if !flagged {
            return;
        }
        use std::os::unix::fs::PermissionsExt;
        assert!(
            std::fs::set_permissions(&raw, std::fs::Permissions::from_mode(0o700)).is_err(),
            "前提：这个目录上 chmod 会失败"
        );
        assert!(private_dir(&raw), "收紧不了权限也照常用它");
    }

    /// 描述到一半被取消（投递进程给这一步设了总时限）：已经描述完的图片
    /// 留在消息里——按消息攒着写回的话，超时落在消息中途，这条消息里已经
    /// 描述完的那几张也跟着丢。
    #[tokio::test]
    async fn described_images_stay_when_the_message_is_cancelled_halfway() {
        struct FirstThenHang(AtomicUsize);
        #[async_trait::async_trait]
        impl ImageDescriber for FirstThenHang {
            async fn describe(&self, _b64: &str, _mime: &str) -> anyhow::Result<String> {
                if self.0.fetch_add(1, Ordering::SeqCst) == 0 {
                    Ok("第一张的描述".into())
                } else {
                    std::future::pending().await
                }
            }
        }
        let a = png_img(&png_bytes(4, 4));
        let b = png_img(&png_bytes(5, 5));
        let text = format!("看图\n{}\n{}", placeholder_for(&a), placeholder_for(&b));
        let mut segs = vec![seg_with(vec![("user", &text)], vec![a, b])];
        let raw_dir = tempdir();
        let d = FirstThenHang(AtomicUsize::new(0));
        let done = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            backfill_session_images(&mut segs, &raw_dir, Some(&d), None),
        )
        .await;
        assert!(done.is_err(), "第二张一直不回：到点被取消");
        let got = &segs[0].messages[0].1;
        assert!(got.contains("第一张的描述"), "已经描述完的留着：{got}");
        assert_eq!(got.matches("[图片 sha256=").count(), 2, "两个占位都还在");
    }

    /// 一条消息里两张图：各接各的描述，位置不串。
    #[tokio::test]
    async fn two_images_in_one_message_each_get_their_description() {
        let a = png_img(&png_bytes(4, 4));
        let b = png_img(&png_bytes(5, 5));
        let text = format!("看图\n{}\n{}", placeholder_for(&a), placeholder_for(&b));
        let mut segs = vec![seg_with(vec![("user", &text)], vec![a.clone(), b.clone()])];
        let raw_dir = tempdir();
        let d = CountingDescriber {
            hits: Default::default(),
        };
        let (_t, ok, fail) = backfill_session_images(&mut segs, &raw_dir, Some(&d), None).await;
        assert_eq!((ok, fail), (2, 0));
        assert_eq!(
            segs[0].messages[0].1,
            format!(
                "看图\n{} 一张测试图\n{} 一张测试图",
                placeholder_for(&a),
                placeholder_for(&b)
            )
        );
    }

    /// 主臂：内存原料 → 落盘 + 描述行内追加；占位锚不变；
    /// describer 恰调一次；缓存二轮命中零调用。
    #[tokio::test]
    async fn backfill_session_describes_and_appends() {
        let png = png_bytes(4, 4);
        let img = png_img(&png);
        let ph = placeholder_for(&img);
        let raw_dir = tempdir();
        let cache_dir = tempdir();
        let cache = ImgDescCache::new(&cache_dir);
        let d = CountingDescriber {
            hits: Default::default(),
        };
        let mut segs = vec![seg_with(
            vec![("user", &format!("看这张图\n{ph}")), ("assistant", "收到")],
            vec![img.clone()],
        )];
        let (dt, ok, fail) =
            backfill_session_images(&mut segs, &raw_dir, Some(&d), Some(&cache)).await;
        assert_eq!((ok, fail), (1, 0), "恰一回填（assistant 无图不计）");
        assert!(dt.as_millis() < 10_000);
        let text = &segs[0].messages[0].1;
        assert!(
            text.contains(&format!("{ph} 一张测试图")),
            "描述行内追加锚不变：{text}"
        );
        assert_eq!(
            d.hits.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "describer 恰调一次"
        );
        // 原料已落盘
        assert!(raw_dir.join(format!("{}.bin", img.sha256_hex)).exists());
        // 二轮：缓存命中零 describer 调用、盘上原料可回填（内存空）
        let mut segs2 = vec![seg_with(vec![("user", &ph)], vec![])];
        let (_t, ok2, fail2) =
            backfill_session_images(&mut segs2, &raw_dir, Some(&d), Some(&cache)).await;
        assert_eq!((ok2, fail2), (1, 0), "盘缓存路径回填");
        assert_eq!(
            d.hits.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "缓存命中零新增调用"
        );
        assert!(segs2[0].messages[0].1.contains("一张测试图"));
    }

    /// fail-open：内存/盘均无字节（placeholder 指纹无对应原料）→
    /// 占位行原样保留 + fail 计数，不 panic。
    #[tokio::test]
    async fn backfill_session_missing_bytes_fail_open() {
        let raw_dir = tempdir();
        let d = CountingDescriber {
            hits: Default::default(),
        };
        let ghost = "a".repeat(64);
        let ph = format!("[图片 sha256={ghost} mime=image/png bytes=70]");
        let mut segs = vec![seg_with(vec![("user", &ph)], vec![])];
        let (_t, ok, fail) = backfill_session_images(&mut segs, &raw_dir, Some(&d), None).await;
        assert_eq!((ok, fail), (0, 1));
        assert_eq!(segs[0].messages[0].1, ph, "原行保留");
    }

    /// describer = None：只落盘零描述（占位行不动）。
    #[tokio::test]
    async fn backfill_session_none_describer_stores_only() {
        let png = png_bytes(4, 4);
        let img = png_img(&png);
        let ph = placeholder_for(&img);
        let raw_dir = tempdir();
        let mut segs = vec![seg_with(vec![("user", &ph)], vec![img.clone()])];
        let (_t, ok, fail) = backfill_session_images(&mut segs, &raw_dir, None, None).await;
        assert_eq!((ok, fail), (0, 0));
        assert_eq!(segs[0].messages[0].1, ph, "零描述原样");
        assert!(
            raw_dir.join(format!("{}.bin", img.sha256_hex)).exists(),
            "落盘照做"
        );
    }

    /// 扫描器边界：`sha256=?` 退化行不匹配；非 64 hex 不认；
    /// 未闭合 `[` 安全终止。
    #[test]
    fn session_placeholder_scanner_edges() {
        let t = "前文\n[图片 sha256=? mime=image/png]\n[图片 sha256=xyz]\n[图片 sha256=未闭合";
        assert!(session_img_placeholders(t).is_empty(), "{t}");
        let good =
            "[图片 sha256=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef mime=m]";
        let refs = session_img_placeholders(&format!("a{good}b"));
        assert_eq!(refs.len(), 1);
        assert_eq!(
            refs[0].2,
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
        );
    }
}
