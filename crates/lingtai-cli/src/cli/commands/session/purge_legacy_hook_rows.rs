//! `session purge-legacy-hook-rows`：一次性维护命令——墓碑化旧版会话结束
//! hook 直投的裸会话 id 行（原文未脱敏，2026-12-12 审计 R2 存量；裁定 =
//! CLI 管理命令而非常驻 REST 破坏入口，2026-12-31）。
//!
//! 裸行识别 = `session_id` 不以 `-w` + 三位数字结尾：适配器路径段行恒带
//! 该尾（`lingtai-ingest` 公共切段层 format 单点恒加，docs 通道同），旧
//! hook 直投的 Claude Code 会话 UUID 十六进制不含 `w`——零误伤。墓碑化走
//! 门面 [`lingtai_memory::Lingtai::tombstone_transcript_sessions`]（段向量
//! 行 + 段索引文档联动收在门面漏不掉，docs 孤儿清理同款先例）——**须
//! serve 停机跑**：tantivy 写锁独占，serve 在跑时本命令 fail-fast；PG 形
//! 态另有单写者守卫互斥。

use anyhow::{Context, Result};
use lingtai_memory::Lingtai;
use std::collections::BTreeMap;
use std::sync::Arc;

/// 段行尾形：`-w` + 恰三位数字（适配器切段行恒带；非此尾形的行 = 适配器
/// 路径之前的直投行）。
fn is_segment_row(session_id: &str) -> bool {
    let b = session_id.as_bytes();
    b.len() >= 5
        && b[b.len() - 5] == b'-'
        && b[b.len() - 4] == b'w'
        && b[b.len() - 3..].iter().all(u8::is_ascii_digit)
}

/// 一条裸行的打印/返回投影（干跑与 apply 共用）。
#[derive(Debug, Clone)]
struct LegacyRow {
    id: String,
    owner: String,
    machine: String,
    session_id: String,
    at: String,
    content_len: i64,
}

pub fn execute(config: Option<&std::path::Path>, apply: bool) -> Result<()> {
    let cfg = match config {
        Some(p) => {
            let raw =
                std::fs::read_to_string(p).with_context(|| format!("read {}", p.display()))?;
            toml::from_str(&raw).with_context(|| format!("parse {}", p.display()))?
        }
        None => lingtai_server::ServeConfig::default(),
    };
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(run(cfg, apply))
}

async fn run(cfg: lingtai_server::ServeConfig, apply: bool) -> Result<()> {
    let (lt, _kind) = lingtai_server::open_lingtai(&cfg).await?;
    let rows = scan_legacy_rows(&lt).await?;
    if rows.is_empty() {
        println!("未发现裸会话 id 行（0 行）");
        return Ok(());
    }
    println!(
        "{:<28} {:<12} {:<12} {:<44} {:<24} content_len",
        "id", "owner", "machine", "session_id", "at"
    );
    for r in &rows {
        println!(
            "{:<28} {:<12} {:<12} {:<44} {:<24} {}",
            r.id, r.owner, r.machine, r.session_id, r.at, r.content_len
        );
    }
    if !apply {
        println!(
            "\n共 {} 行裸会话 id 行。缺 --apply，未写入；核毕带 --apply 重跑落墓碑。",
            rows.len()
        );
        return Ok(());
    }
    let mut groups: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
    for r in &rows {
        groups
            .entry((r.owner.clone(), r.machine.clone()))
            .or_default()
            .push(r.session_id.clone());
    }
    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
    let mut tombstoned = 0usize;
    for ((owner, machine), sessions) in &groups {
        let ids = lt
            .tombstone_transcript_sessions(owner, machine, sessions, &now)
            .await
            .with_context(|| format!("tombstone owner={owner} machine={machine}"))?;
        tombstoned += ids.len();
        println!("owner={owner} machine={machine}: 墓碑化 {} 行", ids.len());
    }
    println!(
        "\n完成：{} 行裸会话 id 行已 tombstone（行与元数据留驻、lt:t: 指针消费面回占位、幂等重跑恒 0）。",
        tombstoned
    );
    Ok(())
}

/// 全表分页扫（tombstone 行默认缺席）+ Rust 侧按尾形筛。单进程扫、
/// serve 停机前提下行集稳定，offset 分页无漂移。
async fn scan_legacy_rows(lt: &Arc<Lingtai>) -> Result<Vec<LegacyRow>> {
    let mut out = Vec::new();
    let (mut offset, page) = (0u32, 500u32);
    loop {
        let rows = lt
            .store
            .list_transcripts(
                &lingtai_store::backend::TranscriptFilter {
                    include_purged: false,
                    ..Default::default()
                },
                page,
                offset,
            )
            .await
            .context("list transcripts")?;
        let n = rows.len() as u32;
        out.extend(
            rows.into_iter()
                .filter(|r| !is_segment_row(&r.session_id))
                .map(|r| LegacyRow {
                    id: r.id,
                    owner: r.owner,
                    machine: r.machine,
                    session_id: r.session_id,
                    at: r.at,
                    content_len: r.content_len,
                }),
        );
        if n < page {
            break;
        }
        offset += n;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lingtai_types::model::NewTranscript;

    /// 轻夹具（test_support 经 test-util feature 门控，cli 不开）：
    /// 老式直投的机/项目/agent 值按旧版 hook 形态。
    fn nt(session_id: &str, content: &str) -> NewTranscript {
        NewTranscript {
            owner: "default".into(),
            machine: "test-machine".into(),
            project: "test".into(),
            session_id: session_id.into(),
            agent: "claude-code".into(),
            content: content.into(),
            untrusted: false,
        }
    }
    async fn fixture() -> (tempfile::TempDir, Arc<Lingtai>) {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        let lt = Arc::new(lt);
        // 裸行（旧 hook 直投形态：原始 UUID、未切段）
        lt.store
            .upsert_transcript_tristate_timed(
                &nt("a2d946c7-6b25-4791-9f87-555dab961711", "裸行正文"),
                None,
            )
            .await
            .unwrap();
        // 同会话的适配器段行（现路径；同会话两行并存的存量形态）
        lt.store
            .upsert_transcript_tristate_timed(
                &nt("a2d946c7-6b25-4791-9f87-555dab961711-w001", "段行正文"),
                None,
            )
            .await
            .unwrap();
        // docs 通道段行（stem 后恒带 -wNNN 尾）
        lt.store
            .upsert_transcript_tristate_timed(&nt("docs/myfile-w001", "docs 正文"), None)
            .await
            .unwrap();
        // 以 -w + 两位数字结尾的非段行（谓词边界：三位数字才算段行）
        lt.store
            .upsert_transcript_tristate_timed(&nt("weird-1-w01", "两位尾"), None)
            .await
            .unwrap();
        (dir, lt)
    }

    #[tokio::test]
    async fn dry_run_lists_only_legacy_rows_and_apply_is_idempotent() {
        let (_dir, lt) = fixture().await;
        let rows = scan_legacy_rows(&lt).await.unwrap();
        let mut ids: Vec<&str> = rows.iter().map(|r| r.session_id.as_str()).collect();
        ids.sort_unstable();
        assert_eq!(
            ids,
            vec!["a2d946c7-6b25-4791-9f87-555dab961711", "weird-1-w01",],
            "裸行恰两行：原始 UUID 与两位尾；段行（三位 -wNNN）与 docs 行不误伤"
        );
        // apply：墓碑化裸行
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        let mut groups: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
        for r in &rows {
            groups
                .entry((r.owner.clone(), r.machine.clone()))
                .or_default()
                .push(r.session_id.clone());
        }
        for ((owner, machine), sessions) in &groups {
            lt.tombstone_transcript_sessions(owner, machine, sessions, &now)
                .await
                .unwrap();
        }
        // 幂等：重扫零裸行（tombstone 行缺席读面）
        let rows2 = scan_legacy_rows(&lt).await.unwrap();
        assert!(rows2.is_empty(), "墓碑化后重扫恒空");
        // 段行照常在读面（未误伤）
        let all = lt
            .store
            .list_transcripts(
                &lingtai_store::backend::TranscriptFilter {
                    include_purged: false,
                    ..Default::default()
                },
                100,
                0,
            )
            .await
            .unwrap();
        assert_eq!(all.len(), 2, "段行与 docs 行留驻");
    }

    #[test]
    fn segment_shape_predicate_edges() {
        assert!(is_segment_row("s1-w001"));
        assert!(is_segment_row("docs/myfile-w042"));
        assert!(!is_segment_row("a2d946c7-6b25-4791-9f87-555dab961711"));
        assert!(!is_segment_row("weird-1-w01"), "两位尾不算段行");
        assert!(!is_segment_row("s1-w001x"), "多一位不算段行");
        assert!(!is_segment_row("w001"), "无前缀不算段行");
        assert!(!is_segment_row("short"));
    }
}
