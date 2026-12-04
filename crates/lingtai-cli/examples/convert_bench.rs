//! 公开基准 → eval 外部数据集（M19 Task 2）离线转换脚本（cargo example
//! 形态，一次性使用，不进 CI）：
//!
//! ```bash
//! cargo run -p lingtai-cli --example convert_bench -- <locomo|longmemeval> <in.json> <out.json>
//! # 产物直接喂：lingtai eval --dataset-file <out.json> --k 3,5 --json
//! ```
//!
//! M58 R-M58-3 提库后本 example 退化为**薄壳**：转换逻辑在
//! `src/cli/commands/eval/eval_datasets/convert.rs`（数据源/镜像提示/映射口径
//! 文档随迁），经 `#[path]` 编入同一源文件——lingtai-cli 是 bin-only
//! crate（无 lib 目标），example 无法 `use lingo_cli::…` 链接 crate 内
//! 模块，源文件直编是单源真相零复制的最小形态；argv 契约与产物逐字节
//! 沿 M19。M58 起也可跳过本脚本：`lingtai eval --dataset-file <官方原始
//! JSON>` 直读（--dataset-format auto 探测，见 eval_datasets.rs）。

#[path = "../src/cli/commands/eval/eval_datasets/convert.rs"]
mod bench_convert;

use anyhow::{Context, Result, bail};

use bench_convert::{convert_locomo, convert_longmemeval};

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 4 || !matches!(args[1].as_str(), "locomo" | "longmemeval") {
        bail!(
            "用法：cargo run -p lingtai-cli --example convert_bench -- \
             <locomo|longmemeval> <in.json> <out.json>（数据源与镜像见 \
             src/cli/commands/eval/eval_datasets/convert.rs 模块头注释）"
        );
    }
    let raw = std::fs::read_to_string(&args[2]).with_context(|| format!("读取 {}", args[2]))?;
    let (ds, stats) = if args[1] == "locomo" {
        convert_locomo(&raw)?
    } else {
        convert_longmemeval(&raw)?
    };
    if ds.memories.is_empty() || ds.queries.is_empty() {
        bail!(
            "转换结果为空（memories {} / queries {}）——检查输入是否为对应基准的原始 JSON",
            ds.memories.len(),
            ds.queries.len()
        );
    }
    let out = serde_json::to_string_pretty(&ds)? + "\n";
    std::fs::write(&args[3], out).with_context(|| format!("写入 {}", args[3]))?;
    eprintln!("{stats}");
    eprintln!("written {} -> {}", args[2], args[3]);
    Ok(())
}
