//! docs 摄取内嵌图片 VLM 描述（M82，spec
//! docs/specs/2026-11-28-lingtai-m82-llm-model-split-design.md §3.2）。
//!
//! 纯文本后处理：解析 markdown `![alt](rel)` 引用 → 读图 →（缓存查）
//! → 预处理（长边 1568 缩放 + JPEG q85，R-M82-7）→ describer →
//! 占位行替换。**ingest 零 core 依赖**（R-M82-5）：describer 是注入
//! trait，实现在 CLI/serve 消费侧。全链 fail-open（R-M82-6）：读/解
//! 码/VLM 失败保留原行 + 计数，不阻断文件摄取。

use std::path::Path;

use anyhow::{Context as _, Result};
use base64::Engine as _;
use sha2::{Digest, Sha256};

/// 长边上限（Claude 官方口径，R-M82-7 常量硬编码）。
const IMG_LONG_EDGE: u32 = 1568;
/// 重编码 JPEG 质量。
const JPEG_Q: u8 = 85;

/// VLM 描述器注入点（R-M82-5）。`image_b64` 是标准 base64（无 data 前缀）。
///
/// `#[async_trait]`：原生 AFIT 不 dyn 兼容（E0038），而本模块以
/// `&dyn ImageDescriber` 注入；`Send + Sync` 超约束保证 trait 对象可跨
/// await 持有（消费侧 serve/CLI 在 tokio::spawn 调度循环内调用）。
#[async_trait::async_trait]
pub trait ImageDescriber: Send + Sync {
    async fn describe(&self, image_b64: &str, mime: &str) -> Result<String>;
}

/// 原图 sha256 → 描述文本的目录缓存（R-M82-4：键 = 原图指纹）。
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

/// 预处理（R-M82-7）：解码 → 长边 >1568 等比缩 → JPEG q85 重编码；
/// 小图原样透传（防多重压缩伪影）。GIF 取首帧（解码器天然行为）。
/// M90：解码带 Limits——宽/高上限 16384、解码分配上限 512MB，超限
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
        .with_context(|| "decode image (M90 limits: ≤16384×16384 / alloc ≤512MB)")?;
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
        if b[i] == b'!' && b[i + 1] == b'[' {
            if let Some(close) = text[i + 2..].find("](") {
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
                        // M90：路径分量含 `..` 拒绝（`/` 与 `\` 双分隔）——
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
        }
        i += 1;
    }
    out
}

/// 主入口：返回 (替换后文本, described, failed)。`describer = None`
/// 直通（零漂移短路）。占位行（M70 先例格式）：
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
            // M90：读文件与解码缩放（IO/CPU 密集）丢 blocking 池，防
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

    /// M90：路径分量含 `..` → 与 URL/绝对路径同款静默直通（不读文件、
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

    /// M90：超宽图（16385×1，超解码上限 16384）触发 Limits 拒解 →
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
}
