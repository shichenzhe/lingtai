//! lingtai 自有面 HTTP client 公共构建点（恒 no_proxy）。
//!
//! 语义边界（铁则）：本模块只覆盖 lingtai **自有面**——serve / local 网关 /
//! REST 转发，地址恒为本机或内网。用户配置的**外部** LLM/embedder 端点
//! （`llm.rs` / `vector.rs`，`[llm.*]` chat/embedding/reranker）不在此面，
//! 保留系统代理（公司网络可能依赖代理出公网）。

/// lingtai 自有面 HTTP client builder：恒 no_proxy——serve/网关地址恒为
/// 本机或内网，系统代理（Clash 等）劫持回环流量只会带来启动停顿与断链
/// 面（2026-11-26 实测：watch 首构建 13-15s 停顿、代理宕机 daemon 断链）。
/// 用户配置的外部 LLM/embedder 端点（llm.rs/vector.rs）不在此面——保留
/// 系统代理（内网出公网依赖）。
pub fn lingtai_client() -> reqwest::ClientBuilder {
    reqwest::Client::builder().no_proxy()
}

#[cfg(test)]
mod tests {
    // TDD 局限说明：reqwest ClientBuilder 不暴露 proxy 配置读取，no_proxy
    // 无法直接断言——测试面 = 构建不 panic + 返回 builder 可建成 client；
    // 行为验证靠构建点覆盖（grep 核查全部自有面构建点走本 helper）。
    #[test]
    fn builds_without_panic_and_produces_client() {
        let builder = super::lingtai_client();
        let _client = builder.build().unwrap();
        let _client2 = super::lingtai_client().build().unwrap();
    }
}
