//! 记忆全文本检索索引：jieba 中文分词 + tantivy BM25。
//!
//! 职责单一：只做索引与检索（写入、过滤、命中与摘要）；
//! 记忆的持久化由 store 负责，门面组合见后续 task。

use std::path::Path;
use std::sync::Mutex;

use anyhow::{Context, Result, anyhow};
use jieba_rs::Jieba;
use tantivy::collector::TopDocs;
use tantivy::query::{BooleanQuery, Occur, Query, QueryParser, QueryParserError, TermQuery};
use tantivy::schema::{Field, IndexRecordOption, STRING, Schema, TEXT, TextFieldIndexing, Value};
use tantivy::snippet::SnippetGenerator;
use tantivy::tokenizer::{Token, TokenStream, Tokenizer};
use tantivy::{Index, IndexWriter, TantivyDocument, Term, doc};

use crate::model::{Memory, MemoryStatus, MemoryType};

/// IndexWriter 内存上限（64MB），控制默认较大的堆占用。
const WRITER_HEAP_BYTES: usize = 64 * 1024 * 1024;

// ---- jieba 分词接入 tantivy ----

#[derive(Default, Clone)]
pub struct JiebaTokenizer {
    jieba: Jieba,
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
#[derive(Debug, Clone)]
pub struct SearchHit {
    pub id: String,
    pub score: f32,
    pub snippet: String,
}

/// 检索过滤条件；`Default` 为全 None（type/status/scope 均不过滤）。
#[derive(Debug, Clone, Default)]
pub struct MemFilter {
    pub type_: Option<MemoryType>,
    pub status: Option<MemoryStatus>,
    pub scope: Option<String>,
}

impl MemFilter {
    /// MemFilter → KNN pre-filter（R-M4-1）：status 归一为可见状态集——
    /// 显式 active/pending → 单状态；未指定 → {active, pending}；
    /// conflict/archived → 空集（对任何检索不可见，与 [`Indexer::search`]
    /// 的状态规则同口径，归一在门面 hybrid_search 的 early-return 之后
    /// 属双保险）。type/scope 原样透传。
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
        index
            .tokenizers()
            .register("jieba", JiebaTokenizer::default());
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

    /// BM25 检索：`q` 经 jieba 分词后查询 title（×2 权重）与 body，
    /// 与 filter 相交（type/scope 精确 term；status 仅 Active 与 Pending 可见：
    /// 显式给定时用之，否则 must 为 active OR pending），返回前 `limit` 条。
    pub fn search(&self, q: &str, f: &MemFilter, limit: usize) -> Result<Vec<SearchHit>> {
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
        let text_query = parser.parse_query(q)?;

        let mut clauses: Vec<(Occur, Box<dyn Query>)> = vec![(Occur::Must, text_query)];
        if let Some(type_) = &f.type_ {
            clauses.push((
                Occur::Must,
                Box::new(self.term_query(self.type_field, type_.as_str())),
            ));
        }
        if let Some(scope) = &f.scope {
            clauses.push((
                Occur::Must,
                Box::new(self.term_query(self.scope_field, scope)),
            ));
        }
        clauses.push((Occur::Must, status_query));
        let query = BooleanQuery::new(clauses);

        let reader = self.index.reader()?;
        let searcher = reader.searcher();
        // snippet 只用文本查询部分生成高亮（filter 子句不参与）。
        let snippet_query = parser.parse_query(q)?;
        let snippet_gen = SnippetGenerator::create(&searcher, &snippet_query, self.body_field)?;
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
            hits.push(SearchHit { id, score, snippet });
        }
        Ok(hits)
    }

    fn term_query(&self, field: Field, value: &str) -> TermQuery {
        TermQuery::new(
            Term::from_field_text(field, value),
            IndexRecordOption::Basic,
        )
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
            type_: Some(MemoryType::Episodic),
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
            scope: Some("team:eng".into()),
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
}
