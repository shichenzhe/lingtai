//! 记忆全文本检索索引：jieba 中文分词 + tantivy BM25。
//!
//! 职责单一：只做索引与检索（写入、过滤、命中与摘要）；
//! 记忆的持久化由 store 负责，门面组合见后续 task。

use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, anyhow};
use jieba_rs::Jieba;
use tantivy::collector::TopDocs;
use tantivy::query::{
    BooleanQuery, Occur, Query, QueryParser, QueryParserError, RegexQuery, TermQuery,
};
use tantivy::schema::{Field, IndexRecordOption, STRING, Schema, TEXT, TextFieldIndexing, Value};
use tantivy::snippet::SnippetGenerator;
use tantivy::tokenizer::{Token, TokenStream, Tokenizer};
use tantivy::{Index, IndexWriter, TantivyDocument, Term, doc};

use crate::model::{Memory, MemoryStatus, MemoryType, TranscriptRecord};

/// IndexWriter 内存上限（64MB），控制默认较大的堆占用。
const WRITER_HEAP_BYTES: usize = 64 * 1024 * 1024;

// ---- jieba 分词接入 tantivy ----

/// jieba 实例的共享形态：`JiebaTokenizer`（索引侧分词）与
/// [`Indexer::tokenize_query`]（M16 查询预分词）持同一 Arc——同一实例
/// 同一函数体逻辑，两侧分词一致性由同源同版本分词器保证（spec §12.12-4）。
#[derive(Default, Clone)]
pub struct JiebaTokenizer {
    jieba: Arc<Jieba>,
}

impl Tokenizer for JiebaTokenizer {
    type TokenStream<'a> = JiebaTokenStream;

    fn token_stream<'a>(&'a mut self, text: &'a str) -> JiebaTokenStream {
        let mut tokens = Vec::new();
        let mut pos = 0usize;
        let mut off = 0usize;
        for seg in self.jieba.cut(text, true) {
            let len = seg.len();
            if !seg.trim().is_empty() {
                tokens.push(Token {
                    offset_from: off,
                    offset_to: off + len,
                    position: pos,
                    text: seg.to_string(),
                    position_length: 1,
                });
                pos += 1;
            }
            off += len;
        }
        JiebaTokenStream { tokens, i: 0 }
    }
}

pub struct JiebaTokenStream {
    tokens: Vec<Token>,
    i: usize,
}

impl TokenStream for JiebaTokenStream {
    fn advance(&mut self) -> bool {
        if self.i < self.tokens.len() {
            self.i += 1;
            true
        } else {
            false
        }
    }
    fn token(&self) -> &Token {
        &self.tokens[self.i - 1]
    }
    fn token_mut(&mut self) -> &mut Token {
        &mut self.tokens[self.i - 1]
    }
}

// ---- 检索接口类型 ----

/// 检索命中条目。
#[derive(Debug, Clone, serde::Serialize)]
pub struct SearchHit {
    pub id: String,
    pub score: f32,
    pub snippet: String,
    /// 分路贡献分解（M11，R-M11-3：`/api/search?explain=1` 时填充；
    /// 缺省 `None` = wire 不带该字段——现有消费者零破坏）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub explain: Option<HitExplain>,
    /// 溯源指针列表（M86 A2，结论级引用）：命中记忆 `memories.sources`
    /// 的直投——消费方免二次 `mem_source`/逐 id get。空 = 行无指针或
    /// 回填降级（键不出现，wire additive 零漂移）。REST/MCP 消费面仍回
    /// MemoryDto（sources 早在），本字段服务直接消费 SearchHit 的面。
    /// 两回填点（门面 [`crate::Lingtai`] 检索路收口）：融合路组装自候选
    /// 元数据（零额外查询）；纯 BM25 降级路截断后按命中 id 批取。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<String>,
}

/// 单条命中的检索可解释分解（spec §12.7-4）：BM25/向量两路各路排名、
/// RRF 融合分、M5-T1 加权因子与最终分。恒等式
/// `final = rrf × (1 + recency_boost? + confidence_w) × type_w`
/// （`recency_boost` 缺失即 0、`type_w` 缺失即 1——因子关闭/从未访问/
/// identity 时字段不出现，与加权公式一致；M40 起 type 项入分解）。
/// M45 起 [`Self::pre_mmr_rank`] 述 MMR 序位移（选择段执行时的重排前
/// 排名——不进恒等式，与呈现位对照即位移）。
/// 降级路字段缺失形态（R-M11-3）：无 embedder（纯 BM25 路）→ `vec_rank`
/// 缺失；从未访问 → `recency_boost` 缺失；被 over-fetch/行过滤滤掉的
/// 条目不出现（explain 只在最终返回集上组装）。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct HitExplain {
    /// BM25 路排名（1 起；该条目不在 BM25 召回窗 → None）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bm25_rank: Option<u32>,
    /// 向量路排名（1 起；无 embedder/不在向量召回窗 → None）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vec_rank: Option<u32>,
    /// RRF 融合分（纯 BM25 降级路 = 原始 BM25 分）。
    pub rrf: f32,
    /// recency 加成 `w_r·exp(-days/τ)`（因子关/从未访问 → None）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recency_boost: Option<f32>,
    /// confidence 加权贡献 `w_c·conf`（权重关 → 0；恒在场）。
    pub confidence_w: f32,
    /// type 路由因子（M40，`[search.type_weights]`）：与分数乘的
    /// `tw.of(&m.type_)` 同值（行缺项按 1）；type_weights 未注入/
    /// identity → None（键不出现——缺失即 1，零漂移）。两路（hybrid
    /// 融合段与纯 BM25 降级路）同口径；降级路元数据整体不可得时因子
    /// 随 recency 一并降级缺失（分数未乘，恒等式两侧一致）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub type_w: Option<f32>,
    /// MMR 选择前排名（M45 T3，`[search] mmr_lambda`）：1 起加权序
    /// （rerank 后、MMR 选择段前）排名——呈现序被 MMR 多样化重排时，
    /// 与最终呈现位（hits 数组序）对照即位移观测（如 pre 6 → 呈现位 2
    /// = 异簇上位）。仅 MMR 选择段实际执行时在场；λ=0（缺省关）/无
    /// 选择面（加权序 ≤ limit）/向量批读失败降级/纯 BM25 降级路（无
    /// embedder，MMR 结构性缺席）→ None（键不出现——type_w 同款
    /// wire additive 零漂移）。字段只述序位移，不进分数恒等式。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pre_mmr_rank: Option<u32>,
    /// 最终分（= 命中的 score）。
    #[serde(rename = "final")]
    pub final_score: f32,
}

/// 检索过滤条件；`Default` 为全 None（type/status/scope/time 均不过滤）。
/// M11（R-M11-2）：`scope` 可携带尾星前缀语法（`team:eng*`）——BM25 路
/// 经 [`ScopeSel`] 归一为前缀匹配（RegexQuery），与列表 SQL/knn 同语义；
/// 纯星（空前缀）→ [`Indexer::search`] 返回 `CoreError::Invalid`（→400）。
/// M13（spec §12.9-1）：`time` 为 created_at 闭区间（[`TimeRange`] 归一
/// 形态）——tantivy schema 无 created_at 字段，**本索引不消费**（消费在
/// 门面 hybrid 两路融合前的候选过滤与 knn 下推，[`crate::Lingtai`]）；
/// 同步 [`crate::Lingtai::search`]（M1 契约）同样不消费（时间过滤只在
/// hybrid 面，REST-only 参数语义）。None = 无时间谓词。
/// M62（R-M62-4）：`type_`/`scope` 列表化（诚实 IN 语义）——字段内
/// 列表 = OR（任一命中）；跨字段 = AND；`None` = 不过滤。scope 每段
/// 独立星语法（段级 [`ScopeSel::parse`] 沿用，任一段纯星 → Invalid）；
/// 单值 `vec![x]` 与旧单值同语义（零漂移，R-M62-5）。
/// M86 A7：`not_type`/`not_scope` 布尔 NOT 排除——`NOT (匹配任一排除
/// 值)`，与正面过滤跨字段 AND；`not_scope` 段语法与正面 scope 完全
/// 一致（含段级星前缀，任一段纯星 → Invalid）。消费面：列表 SQL 双
/// 后端下推（NOT IN / 否定外裹）+ 检索管线的候选面后滤（knn 前置
/// [`crate::backend::KnnFilter`] **不扩展**——向量候选融合管线内后滤，
/// REST-only 入参，MCP wire 不加）。本 tantivy 索引不消费 NOT 字段
/// （排除在门面候选面收口）；`None`/空列表 = 不排除（否定空集恒真）。
#[derive(Debug, Clone, Default)]
pub struct MemFilter {
    pub type_: Option<Vec<MemoryType>>,
    pub status: Option<MemoryStatus>,
    pub scope: Option<Vec<String>>,
    /// A7（M86）：type 排除列表——`NOT (type 匹配任一)`，与正面过滤
    /// 跨字段 AND；None/空列表 = 不排除。
    pub not_type: Option<Vec<MemoryType>>,
    /// A7（M86）：scope 排除段列表（段语法与正面 [`MemFilter::scope`]
    /// 完全一致，含段级星前缀）——`NOT (任一段命中)`；None/空列表 =
    /// 不排除。
    pub not_scope: Option<Vec<String>>,
    /// created_at 闭区间（M13，R-M13-1）：Some 自带至少一界（空区间由
    /// [`TimeRange::parse_opt`] 折叠为 None）。
    pub time: Option<crate::backend::TimeRange>,
    /// M85（R-M85-2/5，A1 记忆级 TTL）：过期行可见开关——缺省 false =
    /// 检索面滤 `expires_at` 过期行（融合后置过滤，见
    /// [`Lingtai::hybrid_search_inner`]）；true 显式含过期（治理/巡检）。
    /// 既有构造点缺省 false：存量库全 NULL 谓词恒过，行为零漂移。
    pub include_expired: bool,
}

impl MemFilter {
    /// MemFilter → KNN pre-filter（R-M4-1）：status 归一为可见状态集——
    /// 显式 active/pending → 单状态；未指定 → {active, pending}；
    /// conflict/archived → 空集（对任何检索不可见，与 [`Indexer::search`]
    /// 的状态规则同口径，归一在门面 hybrid_search 的 early-return 之后
    /// 属双保险）。type/scope 原样透传（M62 起为列表形态，OR 语义由
    /// 各后端下推消费）。M86 A7 裁定：`not_type`/`not_scope` **不进本
    /// 面**（KnnFilter 维持现状）——向量候选的 NOT 排除由门面在融合
    /// 管线候选面后滤承担（召回窗口固定，排除项占槽不补拉——利用率
    /// 降记档于 spec 递延池）。
    pub fn knn_filter(&self) -> crate::backend::KnnFilter {
        let statuses = match &self.status {
            Some(s @ (MemoryStatus::Active | MemoryStatus::Pending)) => vec![s.clone()],
            Some(_) => Vec::new(),
            None => vec![MemoryStatus::Active, MemoryStatus::Pending],
        };
        crate::backend::KnnFilter {
            type_: self.type_.clone(),
            scope: self.scope.clone(),
            statuses,
        }
    }
}

/// tantivy 全文索引器（BM25 + jieba 中文分词）。
pub struct Indexer {
    index: Index,
    /// `IndexWriter::commit` 需要 `&mut self`，而对外接口为 `&self`，故用 Mutex 包裹。
    writer: Mutex<IndexWriter<TantivyDocument>>,
    /// 查询预分词用 jieba 实例（M16：与索引侧 tokenizer 共享同一 Arc——
    /// [`Indexer::tokenize_query`] 与 `JiebaTokenStream` 同源同版本分词器）。
    jieba: Arc<Jieba>,
    id_field: Field,
    type_field: Field,
    scope_field: Field,
    status_field: Field,
    title_field: Field,
    body_field: Field,
}

impl Indexer {
    /// 在 `dir`（不存在则创建）建立索引目录并打开 writer。
    pub fn create(dir: &Path) -> Result<Indexer> {
        std::fs::create_dir_all(dir).with_context(|| format!("create index dir {:?}", dir))?;

        let index = match Index::create_in_dir(dir, Self::schema()) {
            Ok(index) => index,
            Err(tantivy::TantivyError::IndexAlreadyExists) => Index::open_in_dir(dir)?,
            Err(e) => return Err(e.into()),
        };
        Self::from_index(index)
    }

    /// 空的内存索引（门面 `open` 的降级模式）：检索永不报错、无命中，写入仅进内存。
    pub fn create_in_ram() -> Result<Indexer> {
        Self::from_index(Index::create_in_ram(Self::schema()))
    }

    /// jieba 全文 schema：id/type/scope/status 精确项，title/body 全文（含位置索引）。
    fn schema() -> Schema {
        let jieba_indexing = TextFieldIndexing::default()
            .set_tokenizer("jieba")
            .set_index_option(IndexRecordOption::WithFreqsAndPositions);
        let mut builder = Schema::builder();
        builder.add_text_field("id", STRING.set_stored());
        builder.add_text_field("type", STRING);
        builder.add_text_field("scope", STRING);
        builder.add_text_field("status", STRING);
        builder.add_text_field("title", TEXT.set_indexing_options(jieba_indexing.clone()));
        builder.add_text_field(
            "body",
            TEXT.set_indexing_options(jieba_indexing).set_stored(),
        );
        builder.build()
    }

    /// 以既有 tantivy Index 构建 Indexer：注册 jieba 分词、打开 writer。
    /// 字段句柄以该索引自带 schema 为准解析（打开旧目录时即磁盘上的 schema）。
    fn from_index(index: Index) -> Result<Indexer> {
        let tokenizer = JiebaTokenizer::default();
        let jieba = Arc::clone(&tokenizer.jieba);
        index.tokenizers().register("jieba", tokenizer);
        let opened = index.schema();
        let writer = index.writer(WRITER_HEAP_BYTES)?;
        Ok(Indexer {
            id_field: opened.get_field("id")?,
            type_field: opened.get_field("type")?,
            scope_field: opened.get_field("scope")?,
            status_field: opened.get_field("status")?,
            title_field: opened.get_field("title")?,
            body_field: opened.get_field("body")?,
            index,
            writer: Mutex::new(writer),
            jieba,
        })
    }

    /// 全量重建：清空索引后逐条写入并 commit；返回写入条数。
    pub fn rebuild(&self, mems: &[Memory]) -> Result<u64> {
        let mut writer = self.lock_writer()?;
        // tantivy 要求 delete_all_documents 后 commit，否则旧文档仍可检索。
        writer.delete_all_documents()?;
        writer.commit()?;
        for mem in mems {
            writer.add_document(self.doc_for(mem))?;
        }
        writer.commit()?;
        Ok(mems.len() as u64)
    }

    /// 单条写入并 commit。
    pub fn add(&self, m: &Memory) -> Result<()> {
        let mut writer = self.lock_writer()?;
        writer.add_document(self.doc_for(m))?;
        writer.commit()?;
        Ok(())
    }

    /// 单条更新：tantivy 无主键去重，必须先按 id 精确删除旧文档再重新写入
    /// （同一 commit 内按操作序执行：delete 作用于既有段，不影响紧随的 add）。
    /// 供门面在 store 写成功后同步索引（R-M2-4），保证状态/内容变更即时可见。
    pub fn replace(&self, m: &Memory) -> Result<()> {
        let mut writer = self.lock_writer()?;
        writer.delete_term(Term::from_field_text(self.id_field, &m.id));
        writer.add_document(self.doc_for(m))?;
        writer.commit()?;
        Ok(())
    }

    /// 按 memory id 集批量删除索引文档并 commit（M56，spec §4 索引一致性）：
    /// purge 面的删文档原语——本层此前只有 add/replace/全量重建，无「按 id
    /// 只删不补」的路径。删除语义与 [`Self::replace`] 内嵌的 delete 同款
    /// （`delete_term` on id 字段——STRING 精确项，`from_field_text` 形态），
    /// 每 id 一 term 全部入队后**单次 commit** 生效（一次段合并点，批删
    /// 不逐条 commit）。
    ///
    /// id 形态：ULID 字符串（`model::Memory.id`；sqlite/PG `memories.id`
    /// 均 TEXT）——与存储层 purge 定位的 id 集（`Vec<String>`）同币种。
    /// **空 id 集直接 `Ok(())`**（幂等空转：本层无既有空集惯例，跳过
    /// commit 即零副作用）。集成形态（serve purge 编排 = core purge →
    /// 本口 → 响应 counts）归 M56 T4。
    pub fn delete_memory_documents(&self, ids: &[String]) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let mut writer = self.lock_writer()?;
        for id in ids {
            writer.delete_term(Term::from_field_text(self.id_field, id));
        }
        writer.commit()?;
        Ok(())
    }

    /// BM25 检索：`q` 经 jieba 分词后查询 title（×2 权重）与 body，
    /// 与 filter 相交（type/scope 精确 term；scope 带尾星时换前缀匹配
    /// （M11，R-M11-2：RegexQuery 整 term 匹配 `前缀.*`——与列表 SQL 的
    /// substr 逐字节前缀同语义）；status 仅 Active 与 Pending 可见：
    /// 显式给定时用之，否则 must 为 active OR pending），返回前 `limit` 条。
    /// 查询解析为**严格**语义：DSL 语法错误（字段前缀/不成对引号/范围
    /// 括号——见 [`is_query_syntax_error`]）原样上抛（REST 面 400 的
    /// 语义源）。body 原文等不可信查询串走 [`Self::search_lenient`]。
    pub fn search(&self, q: &str, f: &MemFilter, limit: usize) -> Result<Vec<SearchHit>> {
        self.search_impl(q, f, limit, false)
    }

    /// BM25 检索的 DSL 安全口（M45，R-M45-1）：与 [`Self::search`] 同一
    /// 实现，唯一差异在查询解析——严格解析失败（tantivy
    /// `QueryParserError`，M43 实证 209 次 `neighbor retrieval failed`
    /// 的根因：`error:`/`personal:` 字段前缀、`[` 范围语法、不成对引号、
    /// 裸布尔词）时回落 tantivy 自带的 lenient 解析（坏子句摘除为
    /// match-nothing，合法子句原样保留），不再 Err。
    ///
    /// 零漂移边界（R-M45-1「只治炸不换语义」）：能被严格口解析的查询
    /// 走与 [`Self::search`] 完全相同的代码路径（strict-first），命中集
    /// 逐字节一致（直通锁测试锚）；只有本来就会 Err 的查询改变行为
    /// （Err → Ok 空/部分命中，清洗后整体为空 → 低召回可接受）。
    /// 消费面：[`crate::Lingtai::bm25_search`]（dream merge 退化路 /
    /// upgrade 主路的 body 原文相似检索）——REST 检索面继续走严格
    /// [`Self::search`]（用户键入查询的 400 契约不动）。
    pub fn search_lenient(&self, q: &str, f: &MemFilter, limit: usize) -> Result<Vec<SearchHit>> {
        self.search_impl(q, f, limit, true)
    }

    /// 严格/lenient 两口共用的检索实现（M45 收口）：`lenient=false` 时
    /// 解析错误原样上抛（= 既有 [`Self::search`] 行为逐字节保持）；
    /// `lenient=true` 时严格解析 Err 才回落 `parse_query_lenient`
    /// （恒返回查询——错误仅报告不中断），IO/schema 类错误仍原样上抛。
    fn search_impl(
        &self,
        q: &str,
        f: &MemFilter,
        limit: usize,
        lenient: bool,
    ) -> Result<Vec<SearchHit>> {
        // scope 段前缀归一（M11；M62 起逐段独立解析）：任一段纯星
        // （空前缀）在此拒绝（Invalid → REST 400）
        let scope_sels: Option<Vec<crate::backend::ScopeSel>> = match &f.scope {
            Some(segs) => Some(
                segs.iter()
                    .map(|s| crate::backend::ScopeSel::parse(s))
                    .collect::<Result<Vec<_>, _>>()?,
            ),
            None => None,
        };
        // status 规则：conflict/archived 对任何查询不可见（显式过滤也返回空）。
        let status_query: Box<dyn Query> = match &f.status {
            Some(s @ (MemoryStatus::Active | MemoryStatus::Pending)) => {
                Box::new(self.term_query(self.status_field, s.as_str()))
            }
            Some(_) => return Ok(Vec::new()),
            None => Box::new(BooleanQuery::new(vec![
                (
                    Occur::Should,
                    Box::new(self.term_query(self.status_field, MemoryStatus::Active.as_str())),
                ),
                (
                    Occur::Should,
                    Box::new(self.term_query(self.status_field, MemoryStatus::Pending.as_str())),
                ),
            ])),
        };

        let mut parser =
            QueryParser::for_index(&self.index, vec![self.title_field, self.body_field]);
        parser.set_field_boost(self.title_field, 2.0);
        let text_query = match parser.parse_query(q) {
            Ok(query) => query,
            Err(e) if lenient => {
                // M45：DSL 炸 → lenient 挽救（坏子句 match-nothing，合法
                // 子句保留）。debug 级观测：M43 实证坏 body 占比高（209/770），
                // warn 会刷屏；失败语义（消费面单点跳过 warn）不归本层。
                let (salvaged, errs) = parser.parse_query_lenient(q);
                tracing::debug!(
                    query = %q,
                    strict_error = %e,
                    salvaged_errors = errs.len(),
                    "bm25 query salvaged (M45 DSL cure)"
                );
                salvaged
            }
            Err(e) => return Err(e.into()),
        };

        let reader = self.index.reader()?;
        let searcher = reader.searcher();
        // snippet 只用文本查询部分生成高亮（filter 子句不参与）——与
        // text_query 同一解析产物（原实现的两次独立解析结果恒等，收成
        // 单次；lenient 口的 snippet 亦用挽救后的查询，坏子句无 term
        // 即无高亮，不再单独 Err）。
        let snippet_gen =
            SnippetGenerator::create(&searcher, text_query.as_ref(), self.body_field)?;
        let mut clauses: Vec<(Occur, Box<dyn Query>)> = vec![(Occur::Must, text_query)];
        // type 集合过滤（M62，R-M62-4）：字段内 OR——单值保持裸 TermQuery
        // （查询树与 M62 前逐字节同构，零漂移）；多值 BooleanQuery Should
        // 任一命中；空列表 = BooleanQuery 无子句 = 零命中（诚实 IN 语义）
        if let Some(types) = &f.type_ {
            let type_query: Box<dyn Query> = match types.as_slice() {
                [t] => Box::new(self.term_query(self.type_field, t.as_str())),
                _ => Box::new(BooleanQuery::new(
                    types
                        .iter()
                        .map(|t| {
                            (
                                Occur::Should,
                                Box::new(self.term_query(self.type_field, t.as_str()))
                                    as Box<dyn Query>,
                            )
                        })
                        .collect(),
                )),
            };
            clauses.push((Occur::Must, type_query));
        }
        // scope 段列表过滤（M62）：段内语法 M11 沿用（精确 term / 尾星
        // 前缀 RegexQuery）；单段保持裸子查询（零漂移），多段 Should 任一
        // 命中（字段内 OR）
        if let Some(sels) = &scope_sels {
            let scope_query: Box<dyn Query> = match sels.as_slice() {
                [sel] => self.scope_sel_query(sel)?,
                _ => Box::new(BooleanQuery::new(
                    sels.iter()
                        .map(|sel| Ok((Occur::Should, self.scope_sel_query(sel)?)))
                        .collect::<Result<Vec<_>>>()?,
                )),
            };
            clauses.push((Occur::Must, scope_query));
        }
        clauses.push((Occur::Must, status_query));
        let query = BooleanQuery::new(clauses);
        let top = searcher.search(&query, &TopDocs::with_limit(limit))?;
        let mut hits = Vec::with_capacity(top.len());
        for (score, doc_addr) in top {
            let doc: TantivyDocument = searcher.doc(doc_addr)?;
            let id = doc
                .get_first(self.id_field)
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let snippet = snippet_gen.snippet_from_doc(&doc).to_html();
            hits.push(SearchHit {
                id,
                score,
                snippet,
                explain: None,
                // M86 A2：tantivy schema 无 sources 字段（底账列不进索引）
                // ——留空，由门面检索路回填（融合路 by_id / 纯 BM25 路批取）
                sources: Vec::new(),
            });
        }
        Ok(hits)
    }

    fn term_query(&self, field: Field, value: &str) -> TermQuery {
        TermQuery::new(
            Term::from_field_text(field, value),
            IndexRecordOption::Basic,
        )
    }

    /// 单个 scope 段 → 子查询（M11 语义单点，M62 起被单段/多段两形态
    /// 共用）：精确段 = term 等值；尾星段 = 前缀 RegexQuery（整 term
    /// 匹配 `前缀.*`，与列表 SQL 的 substr 逐字节前缀同语义）。解析错
    /// 误原样上抛（与 M62 前单段路径同通道）。
    fn scope_sel_query(&self, sel: &crate::backend::ScopeSel) -> Result<Box<dyn Query>> {
        match sel {
            crate::backend::ScopeSel::Exact(s) => {
                Ok(Box::new(self.term_query(self.scope_field, s)))
            }
            crate::backend::ScopeSel::Prefix(p) => Ok(Box::new(RegexQuery::from_pattern(
                &scope_prefix_pattern(p),
                self.scope_field,
            )?)),
        }
    }

    /// 查询预分词 helper（M16，spec §12.12-4，暴露给门面的
    /// [`crate::Lingtai`] 消费）：`jieba.cut(text, true)` + 空白 token
    /// 过滤——与索引侧 `JiebaTokenStream` 同一实例（共享 Arc）同一函数
    /// 体逻辑。pg_search 通道的 `|||` 查询数组由此构造：与 tantivy 通道
    /// 同源同版本分词器，且预分词数组形式天然规避 pg_search jieba 把
    /// 空格本身作为 token 的污染陷阱（查询串直传 `|||` 会使含空格 body
    /// 全命中）。空串/纯空白 → 空 token 数组（调用方短路为 0 命中——
    /// 与 tantivy 空查询语义对齐）。
    ///
    /// M45（R-M45-1 裁定）：本层**不做** token 清洗——pg_search 通道的
    /// `|||` 数组元素经容器实证（15433）按**字面 term** 匹配（`连*`/
    /// `title:连接`/`"连接"` 均不解释、不报错），无独立查询 DSL 解析面，
    /// DSL 炸只存在于本地 tantivy 严格解析口（[`Self::search_lenient`]
    /// 承接）。字面量语义由 pg.rs 的 DSL token 回归用例锁定。
    pub fn tokenize_query(&self, q: &str) -> Vec<String> {
        jieba_query_tokens(&self.jieba, q)
    }

    fn doc_for(&self, m: &Memory) -> TantivyDocument {
        doc! {
            self.id_field => m.id.as_str(),
            self.type_field => m.type_.as_str(),
            self.scope_field => m.scope.as_str(),
            self.status_field => m.status.as_str(),
            self.title_field => m.title.as_deref().unwrap_or(""),
            self.body_field => m.body.as_str(),
        }
    }

    fn lock_writer(&self) -> Result<std::sync::MutexGuard<'_, IndexWriter<TantivyDocument>>> {
        self.writer
            .lock()
            .map_err(|_| anyhow!("index writer mutex poisoned"))
    }
}

/// 错误链中是否为用户查询语法错误（tantivy `QueryParserError`；`search` 里
/// `parse_query` 的 `?` 直接以该类型为根，不转 `TantivyError`）。
/// 供 API 层把非法 `q`（如孤立的 `"`、裸 `AND`）映射为 400 而非 500。
pub fn is_query_syntax_error(e: &anyhow::Error) -> bool {
    e.chain().any(|c| c.is::<QueryParserError>())
}

// ---- M91 T2：段 BM25 索引（transcripts 一等检索面，spec 2026-11-29 §1.2） ----

/// （M91 T2）进程级共享 jieba 分词实例：pg_search 段内置 BM25 通道
/// （[`crate::pg::PgStore::transcript_bm25_native`]）的查询预分词源。
/// memories 通道（M16）在**门面**预分词（`bm25_channel` 持 [`Indexer`]
/// 实例，token 数组跨 trait 传递）；M91 段通道的 trait 口收**原始查询串**
/// （后端自治，门面零 token 化），PG 侧无索引句柄，经本全局单例取分词器
/// ——jieba-rs 词典静态内嵌且实例初始化后不可变，任一实例的分词结果
/// 恒同，与 [`Indexer::tokenize_query`] 的「同源同版本分词器」前提等价。
/// `OnceLock` 惰性初始化，每进程只加载一次词典。
pub(crate) fn shared_jieba() -> &'static Jieba {
    static J: std::sync::OnceLock<Jieba> = std::sync::OnceLock::new();
    J.get_or_init(Jieba::new)
}

/// jieba 查询预分词公共体（`cut(q, true)` + 空白 token 过滤）：memories
/// 通道（[`Indexer::tokenize_query`]——索引自有 jieba 实例）与段通道
/// （[`tokenize_transcript_query`]——进程级共享单例）的同一函数体单点
/// （M91 T3 顺手 DRY：两处 7 行逐字重复消除；分词器实例不同但
/// jieba-rs 词典静态内嵌且实例不可变，任一实例分词结果恒同——行为
/// 逐位零漂移）。空串/纯空白 → 空 token 数组（调用方 0 命中短路）。
fn jieba_query_tokens(jieba: &Jieba, q: &str) -> Vec<String> {
    let mut out = Vec::new();
    for seg in jieba.cut(q, true) {
        if !seg.trim().is_empty() {
            out.push(seg.to_string());
        }
    }
    out
}

/// （M91 T2）段通道查询预分词：pg_search `|||` 数组由此构造（预分词
/// 数组形式规避 pg_search jieba 把空格本身作为 token 的污染陷阱）；
/// 空串/纯空白 → 空 token 数组（调用方 0 命中短路——与 tantivy 空查询
/// 语义对齐）。
pub(crate) fn tokenize_transcript_query(q: &str) -> Vec<String> {
    jieba_query_tokens(shared_jieba(), q)
}

/// transcripts 段全文索引器（M91 T2，BM25 + jieba——[`Indexer`] 的段面
/// 同构裁剪）：检索单位是段（`-wNNN`），schema 只取 id/owner/content 三
/// 字段（段无 type/scope/status 面）；检索带 `owner` term 过滤（行级
/// 租户隔离在索引内收口，与 PG 侧 `owner = $` 谓词同语义）。
///
/// **索引守卫**（R-M91-3/7，语义单点 = [`Self::indexable`]）：`untrusted`
/// 段与 docs 键域段（`session_id` 含 `-p` 分量，如 PDF 分块 `-pNNN`）
/// 默认不进索引——隔离的是检索召回不是删除（读面/溯源照常）。写入双口
/// （[`Self::add`]/[`Self::rebuild`]）同一守卫；PG 侧 WHERE 守卫
/// （`untrusted = FALSE AND session_id NOT LIKE '%-p%'`）与本纯函数
/// 共用同一语义（[`crate::pg::PgStore::transcript_bm25_native`]）。
pub struct TranscriptIndexer {
    index: Index,
    /// `IndexWriter::commit` 需要 `&mut self`，而对外接口为 `&self`，故用
    /// Mutex 包裹（[`Indexer`] 同款）。
    writer: Mutex<IndexWriter<TantivyDocument>>,
    id_field: Field,
    /// owner 精确项（检索过滤面——段索引的行级租户隔离）。
    owner_field: Field,
    content_field: Field,
}

impl TranscriptIndexer {
    /// 在 `dir`（不存在则创建）建立段索引目录并打开 writer
    /// （`data_dir/transcripts-index`，与 memories 的 `index/` 平级独立目录
    /// ——独立 tantivy 文件锁，互不占用）。
    pub fn create(dir: &Path) -> Result<TranscriptIndexer> {
        std::fs::create_dir_all(dir)
            .with_context(|| format!("create transcript index dir {:?}", dir))?;

        let index = match Index::create_in_dir(dir, Self::schema()) {
            Ok(index) => index,
            Err(tantivy::TantivyError::IndexAlreadyExists) => Index::open_in_dir(dir)?,
            Err(e) => return Err(e.into()),
        };
        Self::from_index(index)
    }

    /// 空的内存段索引（pg_search 形态占位——门面 `assemble` 的降级模式，
    /// [`Indexer::create_in_ram`] 同款语义：检索永不报错、无命中）。
    pub fn create_in_ram() -> Result<TranscriptIndexer> {
        Self::from_index(Index::create_in_ram(Self::schema()))
    }

    /// 段索引 schema（照 [`Indexer::schema`] 字段风格）：id/owner 精确项，
    /// content 全文（jieba + 位置索引，stored——段原文可从索引直读）。
    fn schema() -> Schema {
        let jieba_indexing = TextFieldIndexing::default()
            .set_tokenizer("jieba")
            .set_index_option(IndexRecordOption::WithFreqsAndPositions);
        let mut builder = Schema::builder();
        builder.add_text_field("id", STRING.set_stored());
        builder.add_text_field("owner", STRING);
        builder.add_text_field(
            "content",
            TEXT.set_indexing_options(jieba_indexing).set_stored(),
        );
        builder.build()
    }

    /// 以既有 tantivy Index 构建：注册 jieba 分词、打开 writer（字段句柄以
    /// 该索引自带 schema 为准解析——打开旧目录时即磁盘上的 schema）。
    fn from_index(index: Index) -> Result<TranscriptIndexer> {
        index
            .tokenizers()
            .register("jieba", JiebaTokenizer::default());
        let opened = index.schema();
        let writer = index.writer(WRITER_HEAP_BYTES)?;
        Ok(TranscriptIndexer {
            id_field: opened.get_field("id")?,
            owner_field: opened.get_field("owner")?,
            content_field: opened.get_field("content")?,
            index,
            writer: Mutex::new(writer),
        })
    }

    /// 索引守卫纯函数（R-M91-3/7，双形态与 PG WHERE 共用同一语义）：
    /// `untrusted` 段不进索引（R-M91-3——不可信会话不进**检索召回**，
    /// 隔离面与 encode 门同位但语义独立）；docs 键域段（`session_id` 含
    /// `-p` 分量——PDF 分块 `-pNNN` 键域，R-M91-7）不进索引（docs 检索
    /// 走文档摄取自身的记忆化通道，不占会话段召回）。`contains("-p")`
    /// 与 PG 谓词 `session_id NOT LIKE '%-p%'` 逐字节同义（ASCII 模式，
    /// 子串语义无 collation 差）。
    pub fn indexable(t: &TranscriptRecord) -> bool {
        !t.untrusted && !t.session_id.contains("-p")
    }

    /// 全量重建：清空索引后逐条写入（守卫过滤——非 [`Self::indexable`]
    /// 段静默跳过）并 commit；返回**实际入索引**条数（≠ 输入条数）。
    pub fn rebuild(&self, segs: &[TranscriptRecord]) -> Result<u64> {
        let mut writer = self.lock_writer()?;
        writer.delete_all_documents()?;
        writer.commit()?;
        let mut n = 0u64;
        for seg in segs {
            if !Self::indexable(seg) {
                continue;
            }
            writer.add_document(self.doc_for(seg))?;
            n += 1;
        }
        writer.commit()?;
        Ok(n)
    }

    /// 单段写入并 commit。守卫在入口：非 [`Self::indexable`] 段静默跳过
    /// （`Ok(())` 空转——R-M91-3/7「默认不进索引」的写入面语义，不报错：
    /// 守卫是召回策略不是调用方错误）。
    pub fn add(&self, t: &TranscriptRecord) -> Result<()> {
        if !Self::indexable(t) {
            return Ok(());
        }
        let mut writer = self.lock_writer()?;
        writer.add_document(self.doc_for(t))?;
        writer.commit()?;
        Ok(())
    }

    /// 按段 id 集批量删除索引文档（purge/untrusted 联动的删文档原语，
    /// [`Indexer::delete_memory_documents`] 的段面同构）：每 id 一 term
    /// （`delete_term` on id 字段，STRING 精确项）全部入队后单次 commit。
    /// **best-effort 语义**（签名无 Result，brief 裁定）：段索引是可重建
    /// 缓存，删除失败仅 `warn` 不上抛——权威清理在存储层，索引残留由下次
    /// 全量 rebuild 收敛。空 id 集直接空转（零副作用）。
    pub fn delete(&self, ids: &[&str]) {
        if ids.is_empty() {
            return;
        }
        let Ok(mut writer) = self.lock_writer() else {
            tracing::warn!("transcript index writer mutex poisoned; delete skipped");
            return;
        };
        for id in ids {
            writer.delete_term(Term::from_field_text(self.id_field, id));
        }
        if let Err(e) = writer.commit() {
            tracing::warn!(error = %e, "transcript index delete commit failed (best-effort)");
        }
    }

    /// 段 BM25 检索：`q` 经 jieba 分词后查询 content（严格解析——DSL
    /// 语法错误原样上抛，[`Indexer::search`] 同口径），与 `owner` 精确
    /// term 相交，返回前 `limit` 条 `(段id, BM25 分)`（无 snippet——段
    /// 原文回填在门面 `get_transcripts_by_ids` 收口）。`limit` 钳 ≥1
    /// （tantivy TopDocs 对 0 断言 panic——[`Indexer::search`] 调用侧
    /// `limit.max(1)` 同义的内收口）。
    pub fn search(&self, q: &str, owner: &str, limit: usize) -> Result<Vec<(String, f32)>> {
        let parser = QueryParser::for_index(&self.index, vec![self.content_field]);
        let text_query = parser.parse_query(q)?;
        let owner_query = self.term_query(self.owner_field, owner);
        let query = BooleanQuery::new(vec![
            (Occur::Must, Box::new(text_query)),
            (Occur::Must, Box::new(owner_query)),
        ]);
        let reader = self.index.reader()?;
        let searcher = reader.searcher();
        let top = searcher.search(&query, &TopDocs::with_limit(limit.max(1)))?;
        let mut hits = Vec::with_capacity(top.len());
        for (score, doc_addr) in top {
            let doc: TantivyDocument = searcher.doc(doc_addr)?;
            let id = doc
                .get_first(self.id_field)
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            hits.push((id, score));
        }
        Ok(hits)
    }

    fn term_query(&self, field: Field, value: &str) -> TermQuery {
        TermQuery::new(
            Term::from_field_text(field, value),
            IndexRecordOption::Basic,
        )
    }

    fn doc_for(&self, t: &TranscriptRecord) -> TantivyDocument {
        doc! {
            self.id_field => t.id.as_str(),
            self.owner_field => t.owner.as_str(),
            self.content_field => t.content.as_str(),
        }
    }

    fn lock_writer(&self) -> Result<std::sync::MutexGuard<'_, IndexWriter<TantivyDocument>>> {
        self.writer
            .lock()
            .map_err(|_| anyhow!("transcript index writer mutex poisoned"))
    }
}

/// scope 前缀 → tantivy RegexQuery 的整 term 匹配模式（M11，R-M11-2）：
/// 前缀逐字符转义（`:._-` 等 regex 元字符按字面量）+ `.*` 吃掉余下任意
/// 字节——term 整体匹配 = 逐字节前缀语义，与列表 SQL 的 substr 版同口径
/// （大小写敏感，无 LIKE 通配解释）。
fn scope_prefix_pattern(prefix: &str) -> String {
    let mut out = String::with_capacity(prefix.len() + 2);
    for c in prefix.chars() {
        if c.is_ascii_alphanumeric() || !c.is_ascii() {
            out.push(c);
        } else {
            out.push('\\');
            out.push(c);
        }
    }
    out.push_str(".*");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(id: &str, body: &str, type_: MemoryType, status: MemoryStatus) -> Memory {
        Memory {
            id: id.into(),
            type_,
            scope: "personal:hjx".into(),
            title: Some("规则".into()),
            body: body.into(),
            confidence: 0.8,
            status,
            tags: vec![],
            sources: vec![],
            created_at: "2026-11-15T00:00:00.000000000Z".into(),
            modified_at: "2026-11-15T00:00:00.000000000Z".into(),
            last_accessed_at: None,
            expires_at: None,
            trigger_at: None,
            fired_at: None,
        }
    }

    #[test]
    fn chinese_search_hits() {
        let dir = tempfile::tempdir().unwrap();
        let ix = Indexer::create(dir.path()).unwrap();
        ix.rebuild(&[
            m(
                "01",
                "灵台负责让记忆与上下文清明有序",
                MemoryType::Semantic,
                MemoryStatus::Active,
            ),
            m(
                "02",
                "部署 Jenkins 流水线时先装 agent",
                MemoryType::Procedural,
                MemoryStatus::Active,
            ),
        ])
        .unwrap();
        let hits = ix.search("记忆 清明", &MemFilter::default(), 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "01");
        assert!(!hits[0].snippet.is_empty());
    }

    #[test]
    fn filter_by_type_and_status() {
        // 条目：a1=Semantic+Active、b2=Episodic+Pending、c3=Semantic+Conflict、
        // d4=Semantic+Archived、e5=Procedural+Active（scope=team:eng）。
        let mut e5 = m(
            "e5",
            "团队共享的部署经验",
            MemoryType::Procedural,
            MemoryStatus::Active,
        );
        e5.scope = "team:eng".into();
        let mems = [
            m(
                "a1",
                "灵台负责让记忆与上下文清明有序",
                MemoryType::Semantic,
                MemoryStatus::Active,
            ),
            m(
                "b2",
                "部署 Jenkins 流水线时先装 agent，避免记忆混乱",
                MemoryType::Episodic,
                MemoryStatus::Pending,
            ),
            m(
                "c3",
                "记忆冲突待人工裁决的条目",
                MemoryType::Semantic,
                MemoryStatus::Conflict,
            ),
            m(
                "d4",
                "已归档的历史记忆",
                MemoryType::Semantic,
                MemoryStatus::Archived,
            ),
            e5,
        ];
        let dir = tempfile::tempdir().unwrap();
        let ix = Indexer::create(dir.path()).unwrap();
        ix.rebuild(&mems).unwrap();

        // 默认 filter：仅 Active 与 Pending 可见（c3/d4 不可见）。
        let hits = ix.search("记忆", &MemFilter::default(), 10).unwrap();
        let mut ids: Vec<&str> = hits.iter().map(|h| h.id.as_str()).collect();
        ids.sort_unstable();
        assert_eq!(ids, vec!["a1", "b2"]);

        // filter type=Episodic → 只命中 b2。
        let f = MemFilter {
            type_: Some(vec![MemoryType::Episodic]),
            ..MemFilter::default()
        };
        let hits = ix.search("记忆", &f, 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "b2");

        // filter status=Active → 只命中 a1（b2 为 Pending）。
        let f = MemFilter {
            status: Some(MemoryStatus::Active),
            ..MemFilter::default()
        };
        let hits = ix.search("记忆", &f, 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "a1");

        // filter status=Pending 显式给定 → 只命中 b2。
        let f = MemFilter {
            status: Some(MemoryStatus::Pending),
            ..MemFilter::default()
        };
        let hits = ix.search("记忆", &f, 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "b2");

        // filter scope=team:eng → "部署" 命中 b2/e5，限 scope 后仅 e5。
        let f = MemFilter {
            scope: Some(vec!["team:eng".into()]),
            ..MemFilter::default()
        };
        let hits = ix.search("部署", &f, 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "e5");

        // conflict/archived 状态的条目对任何查询不可见（专属词直接 0 命中）。
        assert!(
            ix.search("裁决", &MemFilter::default(), 10)
                .unwrap()
                .is_empty()
        );
        assert!(
            ix.search("归档", &MemFilter::default(), 10)
                .unwrap()
                .is_empty()
        );
        // 显式 filter status=Conflict 同样不可见。
        let f = MemFilter {
            status: Some(MemoryStatus::Conflict),
            ..MemFilter::default()
        };
        assert!(ix.search("记忆", &f, 10).unwrap().is_empty());
    }

    #[test]
    fn rebuild_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let ix = Indexer::create(dir.path()).unwrap();
        let mems = [
            m(
                "01",
                "灵台负责让记忆与上下文清明有序",
                MemoryType::Semantic,
                MemoryStatus::Active,
            ),
            m(
                "02",
                "部署 Jenkins 流水线时先装 agent",
                MemoryType::Procedural,
                MemoryStatus::Active,
            ),
        ];
        let n = ix.rebuild(&mems).unwrap();
        assert_eq!(n, 2);
        ix.rebuild(&mems).unwrap();
        let hits = ix.search("记忆", &MemFilter::default(), 10).unwrap();
        assert_eq!(hits.len(), 1); // 同数据 rebuild 两次，结果不重复
        assert_eq!(hits[0].id, "01");
    }

    // ---- M11（R-M11-2）：scope 尾星前缀检索 ----

    /// 跨 scope 语料：team:eng（父）、team:eng:be（子）、team:ops（兄弟）、
    /// personal:hjx、global——全部命中同一查询锚点词。
    #[test]
    fn scope_prefix_hits_subtree_and_rejects_pure_star() {
        let scopes = [
            "team:eng",
            "team:eng:be",
            "team:eng:fe",
            "team:ops",
            "personal:hjx",
            "global",
        ];
        let mems: Vec<Memory> = scopes
            .iter()
            .enumerate()
            .map(|(i, sc)| {
                let mut mem = m(
                    &format!("p{i}"),
                    &format!("前缀锚点正文编号{i}，内容互异"),
                    MemoryType::Semantic,
                    MemoryStatus::Active,
                );
                mem.scope = (*sc).into();
                mem
            })
            .collect();
        let dir = tempfile::tempdir().unwrap();
        let ix = Indexer::create(dir.path()).unwrap();
        ix.rebuild(&mems).unwrap();

        // 前缀 `team:eng*`：命中父 + 全部子树，兄弟/global 不命中
        let f = MemFilter {
            scope: Some(vec!["team:eng*".into()]),
            ..MemFilter::default()
        };
        let hits = ix.search("前缀 锚点", &f, 10).unwrap();
        let mut got: Vec<&str> = mems
            .iter()
            .filter(|mem| hits.iter().any(|h| h.id == mem.id))
            .map(|mem| mem.scope.as_str())
            .collect();
        got.sort_unstable();
        assert_eq!(got, vec!["team:eng", "team:eng:be", "team:eng:fe"]);

        // 精确（无星）行为零漂移：只命中 team:eng 本身
        let f = MemFilter {
            scope: Some(vec!["team:eng".into()]),
            ..MemFilter::default()
        };
        let hits = ix.search("前缀 锚点", &f, 10).unwrap();
        assert_eq!(hits.len(), 1);

        // 纯星（空前缀）→ Invalid（REST 400 语义源）
        let f = MemFilter {
            scope: Some(vec!["*".into()]),
            ..MemFilter::default()
        };
        let err = ix.search("前缀", &f, 10).unwrap_err();
        assert!(
            err.downcast_ref::<crate::model::CoreError>().is_some(),
            "纯星应为 CoreError（Invalid）：{err:#}"
        );

        // 大小写逐字节（非 LIKE 宽容）：`Team:*` 不命中 team:*
        let f = MemFilter {
            scope: Some(vec!["Team:*".into()]),
            ..MemFilter::default()
        };
        assert!(ix.search("前缀 锚点", &f, 10).unwrap().is_empty());
    }

    // ---- M2-6：单条 replace（delete 后 add，供门面状态变更同步索引） ----

    #[test]
    fn replace_deletes_old_doc_before_add() {
        let dir = tempfile::tempdir().unwrap();
        let ix = Indexer::create(dir.path()).unwrap();
        let mut mem = m(
            "01",
            "正文包含 pnpm 关键词",
            MemoryType::Semantic,
            MemoryStatus::Active,
        );
        ix.add(&mem).unwrap();
        assert_eq!(
            ix.search("pnpm", &MemFilter::default(), 10).unwrap().len(),
            1
        );

        // 同 id 新内容 + 新状态：旧文档必须消失，新文档恰好一条（tantivy 无主键去重）
        mem.body = "正文改为 bun 关键词".into();
        mem.status = MemoryStatus::Pending;
        ix.replace(&mem).unwrap();

        assert!(
            ix.search("pnpm", &MemFilter::default(), 10)
                .unwrap()
                .is_empty(),
            "旧文档应被 replace 删除"
        );
        let hits = ix.search("bun", &MemFilter::default(), 10).unwrap();
        assert_eq!(hits.len(), 1, "新文档恰好一条（不得重复）");
        assert_eq!(hits[0].id, "01");
    }

    // ---- M56（spec §4）：按 id 删索引文档 delete_memory_documents ----

    /// purge 索引一致性原语（M56，spec §4）：按 memory id 集删除 tantivy
    /// 文档——目标 id 的原 body 关键词不再命中，其余文档命中照旧。
    /// id 是 ULID 字符串（`model::Memory.id`，与 [`Indexer::replace`] 的
    /// `delete_term` 同一字段同一 `from_field_text` 形态）。
    #[test]
    fn delete_memory_documents_removes_only_target_ids() {
        let dir = tempfile::tempdir().unwrap();
        let ix = Indexer::create(dir.path()).unwrap();
        for mem in [
            m(
                "01",
                "正文包含 alpha 关键词",
                MemoryType::Semantic,
                MemoryStatus::Active,
            ),
            m(
                "02",
                "正文包含 beta 关键词",
                MemoryType::Semantic,
                MemoryStatus::Active,
            ),
            m(
                "03",
                "正文包含 gamma 关键词",
                MemoryType::Semantic,
                MemoryStatus::Active,
            ),
        ] {
            ix.add(&mem).unwrap();
        }
        // 前置锚：删除前三关键词各自恰命中一条（样本有效性）
        for kw in ["alpha", "beta", "gamma"] {
            assert_eq!(
                ix.search(kw, &MemFilter::default(), 10).unwrap().len(),
                1,
                "删除前 {kw} 应恰命中一条"
            );
        }

        ix.delete_memory_documents(&["02".to_string()]).unwrap();

        assert!(
            ix.search("beta", &MemFilter::default(), 10)
                .unwrap()
                .is_empty(),
            "已删 id 的原关键词不得再命中"
        );
        assert_eq!(
            ix.search("alpha", &MemFilter::default(), 10).unwrap().len(),
            1,
            "未删文档命中照旧"
        );
        assert_eq!(
            ix.search("gamma", &MemFilter::default(), 10).unwrap().len(),
            1,
            "未删文档命中照旧"
        );
    }

    /// 空 id 集：幂等空转——不炸、索引状态不变（本层无既有空集惯例，
    /// 裁定 = 空 set 直接 `Ok(())` 跳过 commit）。
    #[test]
    fn delete_memory_documents_empty_ids_is_noop() {
        let dir = tempfile::tempdir().unwrap();
        let ix = Indexer::create(dir.path()).unwrap();
        ix.add(&m(
            "01",
            "正文包含 alpha 关键词",
            MemoryType::Semantic,
            MemoryStatus::Active,
        ))
        .unwrap();

        ix.delete_memory_documents(&[]).unwrap();

        assert_eq!(
            ix.search("alpha", &MemFilter::default(), 10).unwrap().len(),
            1,
            "空 id 集调用后索引状态不变"
        );
    }

    // ---- M16（spec §12.12-4）：查询预分词（pg_search 通道的 token 数组源） ----

    /// 与索引侧 `JiebaTokenStream` 同一函数体逻辑（共享 jieba 实例）：
    /// 空白/纯空白 token 剔除、中英混合切分、空串/纯空白 → 空 token 数组
    ///（调用方 0 命中短路的语义源）；结果不含任何纯空白项。
    #[test]
    fn tokenize_query_matches_index_stream_semantics() {
        let dir = tempfile::tempdir().unwrap();
        let ix = Indexer::create(dir.path()).unwrap();
        // 与 token_stream（索引侧分词）逐 token 一致（同一逻辑的两侧）
        for q in [
            "连接 经常 耗尽",
            "pnpm 依赖",
            "统一使用 pnpm 安装依赖",
            "南京市长江大桥",
            "mixed 中英 English 混排",
            ",.。!？  ",
        ] {
            let mut stream = JiebaTokenizer::default().token_stream(q);
            let mut indexed: Vec<String> = Vec::new();
            while stream.advance() {
                indexed.push(stream.token().text.to_string());
            }
            assert_eq!(
                ix.tokenize_query(q),
                indexed,
                "tokenize_query 与索引侧分词须逐 token 一致：{q:?}"
            );
        }
        // 空白 token 剔除：词间空格不产生 token（pg_search 空格污染陷阱的规避源）
        let tokens = ix.tokenize_query("pnpm 依赖");
        assert_eq!(tokens, vec!["pnpm".to_string(), "依赖".to_string()]);
        assert!(
            !tokens.iter().any(|t| t.trim().is_empty()),
            "不得输出空白 token"
        );
        // 空串/纯空白/纯标点切空 → 空 token 数组（0 命中短路的语义源）
        for q in ["", "   ", "\t\n"] {
            assert!(ix.tokenize_query(q).is_empty(), "{q:?} 应切空");
        }
        // 切非空（纯标点经 HMM 可能保留标点 token，但空白串恒空——只锚定后者）
        assert!(!ix.tokenize_query("记忆").is_empty());
    }

    // ---- M45（R-M45-1）：DSL 炸样本的安全检索口 search_lenient ----

    /// M43 实证错误样本（209 次 neighbor retrieval failed 的根因锚）：
    /// 严格 [`Indexer::search`] 对字段前缀（`error:`/`personal:`/`team:`/
    /// 未注册字段）、范围括号 `[`、不成对引号、裸布尔词一律 Err；
    /// [`Indexer::search_lenient`] 同串不再 Err（Ok 空/部分命中）。
    #[test]
    fn search_lenient_cures_dsl_breakage_samples() {
        let dir = tempfile::tempdir().unwrap();
        let ix = Indexer::create(dir.path()).unwrap();
        ix.rebuild(&[
            m(
                "01",
                "统一使用 pnpm 安装依赖",
                MemoryType::Semantic,
                MemoryStatus::Active,
            ),
            m(
                "02",
                "连接失败时的重试手册",
                MemoryType::Procedural,
                MemoryStatus::Active,
            ),
        ])
        .unwrap();
        let samples = [
            "error: 连接失败",        // M43 实证：FieldDoesNotExist
            "personal:hjx",           // M43 实证：字段语法
            "team:eng 前缀词",        // M43 实证：字段语法（词间有空格）
            "[bracket 范围语法",      // M43 实证：Range query need field
            "say \"hello 不成对引号", // 不成对引号
            "\"",                     // 孤立引号（REST 400 样本）
            "AND",                    // 裸布尔词（REST 400 样本）
            "nonexistent:foo",        // 未注册字段（M43 实证 FieldDoesNotExist 形态）
        ];
        for q in samples {
            assert!(
                ix.search(q, &MemFilter::default(), 10).is_err(),
                "严格口对本样本应 Err（M43 根因锚，防止样本失效）：{q:?}"
            );
            let hits = ix
                .search_lenient(q, &MemFilter::default(), 10)
                .unwrap_or_else(|e| panic!("lenient 口不得 Err：{q:?} -> {e:#}"));
            assert!(hits.len() <= 2, "命中数不得超过索引规模：{q:?}");
        }
        // 部分召回锚：坏片段（personal:hjx）旁的合法词（pnpm）仍命中——
        // lenient 挽救只摘除炸的子句，不拖垮整查询
        let hits = ix
            .search_lenient("pnpm personal:hjx", &MemFilter::default(), 10)
            .unwrap();
        assert!(
            hits.iter().any(|h| h.id == "01"),
            "坏字段片段不得拖垮合法词召回：{:?}",
            hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>()
        );
        // 全坏查询（只剩炸片段）→ Ok 空（低召回可接受，R-M45-1）
        assert!(
            ix.search_lenient("personal:hjx", &MemFilter::default(), 10)
                .unwrap()
                .is_empty()
        );
    }

    /// R-M45-1 直通锁：合法查询（能被严格口解析的）在 lenient 口命中集
    /// 逐字节一致（id/score/snippet 全等）——strict-first 形态保证零漂移。
    #[test]
    fn search_lenient_zero_drift_on_valid_queries() {
        let dir = tempfile::tempdir().unwrap();
        let ix = Indexer::create(dir.path()).unwrap();
        ix.rebuild(&[
            m(
                "01",
                "统一使用 pnpm 安装依赖",
                MemoryType::Semantic,
                MemoryStatus::Active,
            ),
            m(
                "02",
                "连接失败时的重试手册",
                MemoryType::Procedural,
                MemoryStatus::Active,
            ),
        ])
        .unwrap();
        // 覆盖：中英混排 / 无空格多词（短语查询走位置索引）/ 引号短语 /
        // 显式布尔 DSL / 字段限定 DSL（title 为已注册字段——合法，
        // 与未注册字段的炸形态相对）
        for q in [
            "pnpm 依赖",
            "安装依赖",
            "连接 失败",
            "\"安装依赖\"",
            "pnpm AND 依赖",
            "重试手册",
            "title:规则",
        ] {
            let strict = ix.search(q, &MemFilter::default(), 10).unwrap();
            let lenient = ix.search_lenient(q, &MemFilter::default(), 10).unwrap();
            let shape = |hs: &[SearchHit]| {
                hs.iter()
                    .map(|h| (h.id.clone(), h.score.to_bits(), h.snippet.clone()))
                    .collect::<Vec<_>>()
            };
            assert_eq!(
                shape(&strict),
                shape(&lenient),
                "合法查询两口须逐字节一致（R-M45-1 直通锁）：{q:?}"
            );
            assert!(
                !strict.is_empty(),
                "样本本身应有命中（锁样本有效性）：{q:?}"
            );
        }
    }

    /// A2（M86 T6）：`SearchHit.sources` 序列化形状——空数组键不出现
    /// （additive 零漂移铁则）、非空呈现指针列表；`explain` None 同构
    /// 键不出现（R-M11-3 的 wire 语义在 SearchHit 原生序列化面成立）。
    #[test]
    fn search_hit_sources_serde_shape() {
        let hit = SearchHit {
            id: "01".into(),
            score: 1.5,
            snippet: "高亮".into(),
            explain: None,
            sources: vec![],
        };
        let v = serde_json::to_value(&hit).unwrap();
        assert_eq!(v["id"], "01", "基础键恒在场");
        assert!(v.get("sources").is_none(), "空 sources 键不出现（零漂移）");
        assert!(v.get("explain").is_none(), "explain None 键不出现");

        let hit = SearchHit {
            sources: vec!["lt:t:m1/sess/0001".into(), "lt:e:8f2c".into()],
            explain: Some(HitExplain {
                bm25_rank: Some(1),
                vec_rank: None,
                rrf: 0.5,
                recency_boost: None,
                confidence_w: 0.0,
                type_w: None,
                pre_mmr_rank: None,
                final_score: 0.5,
            }),
            ..hit
        };
        let v = serde_json::to_value(&hit).unwrap();
        assert_eq!(
            v["sources"],
            serde_json::json!(["lt:t:m1/sess/0001", "lt:e:8f2c"]),
            "非空 sources 呈现指针列表"
        );
        assert!(v["explain"].is_object(), "explain 在场时呈现分解");
    }

    // ---- M91 T2：段 BM25 索引 TranscriptIndexer（R-M91-3/7 索引守卫） ----

    #[test]
    fn transcript_indexer_filters_untrusted_and_docs_segments() {
        let ix = TranscriptIndexer::create_in_ram().unwrap();
        let base = |sid: &str, untrusted: bool| TranscriptRecord {
            id: format!("id-{sid}"),
            at: "2026-01-01T00:00:00Z".into(),
            owner: "o".into(),
            machine: "m".into(),
            project: "p".into(),
            session_id: sid.into(),
            agent: "a".into(),
            content: "重构了向量检索通道的融合权重".into(),
            purged_at: None,
            untrusted,
        };
        assert!(TranscriptIndexer::indexable(&base("s-w001", false)));
        assert!(
            !TranscriptIndexer::indexable(&base("s-w001", true)),
            "R-M91-3"
        );
        assert!(
            !TranscriptIndexer::indexable(&base("docs-p001", false)),
            "R-M91-7"
        );
        ix.add(&base("s-w001", false)).unwrap();
        let hits = ix.search("向量检索", "o", 5).unwrap();
        assert_eq!(hits.len(), 1);
        let none = ix.search("向量检索", "other", 5).unwrap();
        assert!(none.is_empty(), "owner 过滤生效");
    }

    /// rebuild 段面守卫 + delete 按 id 删文档：非 indexable 段不进索引
    /// （返回写入条数 = 实际入索引数），delete 只摘目标 id 的文档。
    #[test]
    fn transcript_indexer_rebuild_guards_and_delete_removes_target() {
        let base = |id: &str, sid: &str| TranscriptRecord {
            id: id.into(),
            at: "2026-01-01T00:00:00Z".into(),
            owner: "o".into(),
            machine: "m".into(),
            project: "p".into(),
            session_id: sid.into(),
            agent: "a".into(),
            content: "段正文包含蓝绿发布关键词".into(),
            purged_at: None,
            untrusted: false,
        };
        let segs = vec![
            base("id-a", "s-w001"),
            // R-M91-3：untrusted 行
            TranscriptRecord {
                untrusted: true,
                ..base("id-b", "s-w002")
            },
            // R-M91-7：docs 键域（-p 分量）
            base("id-c", "docs-readme-p001-w001"),
        ];
        let ix = TranscriptIndexer::create_in_ram().unwrap();
        let n = ix.rebuild(&segs).unwrap();
        assert_eq!(n, 1, "rebuild 返回实际入索引条数（守卫过滤后）");
        let hits = ix.search("蓝绿发布", "o", 5).unwrap();
        assert_eq!(hits.len(), 1, "只有 indexable 段可检索");
        assert_eq!(hits[0].0, "id-a");

        ix.delete(&["id-a"]);
        assert!(
            ix.search("蓝绿发布", "o", 5).unwrap().is_empty(),
            "delete 后目标段不再命中"
        );
        // 空 id 集幂等空转
        ix.delete(&[]);
    }
}
