# M87 spec：PDF 摄取先行（D5——多模态三步走第一步）

**立项**：竞品差距第二轮 backlog D5-PDF（2026-11-28 用户裁定「D5 只 PDF 先行」）；M82 vision 线明确递延交接（「PDF 递延（round2 D5 待领取同项）」）。
**基点**：584a536（M85 终态）。

## 一、语义条款

- **R-M87-1（docs 通道扩展）**：`DocsAdapter` 扩吃 `.pdf`——`lingtai ingest docs --path` 与 serve `[ingest.roots]` 增量调度同通道，md/pdf 混合递归；agent wire 值 `docs` 不变（R-M74-1 零漂移）。
- **R-M87-2（抽取选型）**：`pdf-extract`（纯 Rust，零外部二进制——自托管单机零配置铁则；质量可接受，CJK ToUnicode CMap 基本）。**抽取失败 = 文件级跳过**（warn 计数不阻断整批——M74 文件级失败口径）；产文本空白跳过（空文档口径）。
- **R-M87-3（键域独立防互覆）**：`.pdf` 的 `rel_path` **保留 `.pdf` 扩展**（`a.pdf`），`.md` 维持去扩展（`a`）——同目录 a.md + a.pdf 不互覆 upsert 键；md 键域零漂移。
- **R-M87-4（分段口径）**：整 PDF 一 RawSegment 一消息（Role::User + 抽取全文 + mtime RFC3339——与 .md 同口径，encode 切段在下游公共层）。
- **R-M87-5（脱敏/时间保真）**：公共层既有（ingest 切段/脱敏/时间保真零新面）。
- **R-M87-6（音视频记档）**：D5 音频转录/视频后续不在本线（backlog 原文记档）。

## 二、改动面

1. `crates/lingtai-ingest/src/adapters/docs.rs`：`walk_md` 扩展名分派（.md/.pdf）+ `parse` 按扩展分派（md 直读 / pdf-extract 抽取）+ pdf rel 保扩展。
2. `Cargo.toml`（lingtai-ingest）：加 `pdf-extract` 依赖。
3. 测试：fixture 最小 PDF（手写单页含文本——pdf-extract 真读断言）+ 混合目录（md+pdf 键域独立）+ 抽取失败跳过（坏字节 .pdf）+ 空白跳过。
4. 文档：integrations.md 双语（docs 摄取段补 PDF）+ README 特性 + backlog D5 回标。

## 三、实施回标（收尾记录）

- `docs.rs`：`walk_md` → `walk_docs`（扩展名分派 .md 去扩展 / .pdf 保扩展——R-M87-3）+ `parse` 按扩展分派（md `read_to_string` / pdf `pdf_extract::extract_text`）；抽取失败 warn + 文件级跳过返回空段（不 Err 不阻断整批——M74 文件级失败口径）；产文本空白跳过。
- `Cargo.toml`（lingtai-ingest）：`pdf-extract = "0.7"`（落 0.7.12）。
- 测试：`MIN_PDF` 内嵌 592 字节最小合法单页 PDF（python 程序化算准 xref）+ 三新测（PDF 真读断言抽文/session_key/mtime；md+pdf 同 stem 键域独立不互覆；坏 PDF 跳过 + md 照常）；既有 8 测照绿（md 路径零漂移）。
- 文档：integrations 双语 docs 形态段补 PDF；README 双语特性行；backlog D5 双行回标 M87。
- 零漂移面：agent wire `docs` 不变、`.md` 键域/session_key 语义不变、CLI/serve 调度通道零改动（复用 M74/M75 全套）。
