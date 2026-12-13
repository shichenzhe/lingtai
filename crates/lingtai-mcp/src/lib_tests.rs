//! lib.rs 内嵌测试整块外迁（8 个 cfg(test) mod 保壳；展平与精简归批 14 T5）。
#![allow(clippy::module_inception)]

use super::*;
use crate::source_view::{SOURCE_MAX_CHARS, truncate_content};

#[cfg(test)]
mod tests {
    use super::*;

    fn srcs(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| s.to_string()).collect()
    }

    /// owner 反解（前缀切分）：personal:<owner> → owner 段；team:/无前缀/
    /// 空段 → None（R-M31-5 递延面）。
    #[test]
    fn owner_of_scope_strips_personal_prefix() {
        assert_eq!(owner_of_scope("personal:default"), Some("default"));
        assert_eq!(owner_of_scope("personal:alice"), Some("alice"));
        assert_eq!(owner_of_scope("team:eng"), None);
        assert_eq!(owner_of_scope("personal:"), None, "空 owner 段 → None");
        assert_eq!(owner_of_scope(""), None);
        // M32: 项目打标（spec §A1-2）——三段子 scope personal:<owner>:<project>
        // 取首段 owner（与 dream owner_of_scope_str 同款语义；取整段会令
        // source_view 回溯查错 owner → 恒 404 退化）
        assert_eq!(
            owner_of_scope("personal:alice:lingtai"),
            Some("alice"),
            "三段取首段 owner"
        );
        assert_eq!(owner_of_scope("personal::proj"), None, "空首段 → None");
    }

    /// sources_readable 判定三态（R-M34-5；M44 三前缀族，R-M44-8；M51
    /// 提案两族）：`lt:t:` 在场 → true；仅记忆指针族（`lt:e:` 簇 /
    /// `lt:promote:` 晋升 / `lt:generalize:` 泛化）在场 → true（单族指针
    /// 亦如实提示可下钻——与 source_view 回溯范围同判定）；M51 起提案指针
    /// `lt:edit:`/`lt:deprecate:` 在场 → true（提案行经 memory_get 即得
    /// 可回溯提示，配 source_view 回溯目标行）；各族皆无（lt:file:/
    /// chat:/空）→ false。
    #[test]
    fn has_drilldown_pointer_recognizes_both_pointer_kinds() {
        assert!(has_drilldown_pointer(&srcs(&[
            "lt:t:mac:s:0123456789abcdef"
        ])));
        assert!(has_drilldown_pointer(&srcs(&[
            "chat:42",
            "lt:t:mac:s:0123456789abcdef"
        ])));
        // 仅 lt:e:（无 lt:t:）→ true：M34 起两类指针任一在场即提示可下钻
        assert!(has_drilldown_pointer(&srcs(&[
            "lt:e:01ORIGORIGORIGORIGORIGORIG"
        ])));
        assert!(has_drilldown_pointer(&srcs(&[
            "lt:file:x.md",
            "lt:e:01ORIGORIGORIGORIGORIGORIG"
        ])));
        // M44 单族指针：lt:promote:（L1 晋升件→个人原件）/
        // lt:generalize:（L2 泛化件→项目原件）任一在场 → true
        assert!(has_drilldown_pointer(&srcs(&[
            "lt:promote:01PROMPROMPROMPROMPROM01"
        ])));
        assert!(has_drilldown_pointer(&srcs(&[
            "lt:file:x.md",
            "lt:generalize:01GENGENGENGENGENGEN01"
        ])));
        // M51 提案两族：lt:edit:/lt:deprecate: 任一在场 → true（提案行
        // 单族指针即提示可下钻——Agent 据此 source_view 回溯目标行）
        assert!(has_drilldown_pointer(&srcs(&[
            "lt:edit:01EDITEDITEDITEDITEDIT01"
        ])));
        assert!(has_drilldown_pointer(&srcs(&[
            "lt:file:x.md",
            "lt:deprecate:01DEPRDEPRDEPRDEPRDEPR01"
        ])));
        assert!(!has_drilldown_pointer(&srcs(&["lt:file:x.md", "chat:42"])));
        assert!(!has_drilldown_pointer(&srcs(&[])));
    }

    /// （M44，R-M44-8；M51 扩五族）memory_pointer_id 五前缀族剥离：
    /// `lt:e:` / `lt:promote:` / `lt:generalize:` / `lt:edit:`（M51 提案）/
    /// `lt:deprecate:`（M51 提案）均出 id；空 id 残形 → None（五前缀
    /// 同款，调用方 continue 跳过不进聚合）；非记忆指针（lt:t:/lt:file:/
    /// chat:/裸串）→ None；近前缀 typo（lt:promot:/lt:generaliz:）→ None
    /// （不得误剥成半截 id 出查询）。
    #[test]
    fn memory_pointer_id_strips_five_prefix_families() {
        assert_eq!(
            memory_pointer_id("lt:e:01ORIGORIGORIGORIGORIGORIG"),
            Some("01ORIGORIGORIGORIGORIGORIG")
        );
        assert_eq!(
            memory_pointer_id("lt:promote:01PROMPROMPROMPROMPROM01"),
            Some("01PROMPROMPROMPROMPROM01")
        );
        assert_eq!(
            memory_pointer_id("lt:generalize:01GENGENGENGENGENGEN01"),
            Some("01GENGENGENGENGENGEN01")
        );
        // M51 提案两族：出目标 id
        assert_eq!(
            memory_pointer_id("lt:edit:01EDITEDITEDITEDITEDIT01"),
            Some("01EDITEDITEDITEDITEDIT01")
        );
        assert_eq!(
            memory_pointer_id("lt:deprecate:01DEPRDEPRDEPRDEPRDEPR01"),
            Some("01DEPRDEPRDEPRDEPRDEPR01")
        );
        // 空 id 残形 → None
        assert_eq!(memory_pointer_id("lt:e:"), None);
        assert_eq!(memory_pointer_id("lt:promote:"), None);
        assert_eq!(memory_pointer_id("lt:generalize:"), None);
        assert_eq!(memory_pointer_id("lt:edit:"), None);
        assert_eq!(memory_pointer_id("lt:deprecate:"), None);
        // 非记忆指针 → None
        assert_eq!(memory_pointer_id("lt:t:mac-1:s-1:0123456789abcdef"), None);
        assert_eq!(memory_pointer_id("lt:file:x.md"), None);
        assert_eq!(memory_pointer_id("chat:42"), None);
        assert_eq!(memory_pointer_id(""), None);
        // 近前缀 typo → None（误剥半截 id 会出幽灵查询）
        assert_eq!(memory_pointer_id("lt:promot:01XX"), None);
        assert_eq!(memory_pointer_id("lt:generaliz:01XX"), None);
    }

    /// （M51）提案前缀两族进 memory_pointer_id：出 target id；空 id 残形
    /// → None；近 typo（lt:edits:/lt:deprecation:）→ None。
    #[test]
    fn memory_pointer_id_strips_proposal_families() {
        assert_eq!(
            memory_pointer_id("lt:edit:01EDITEDITEDITEDITEDIT01"),
            Some("01EDITEDITEDITEDITEDIT01")
        );
        assert_eq!(
            memory_pointer_id("lt:deprecate:01DEPRDEPRDEPRDEPRDEPR01"),
            Some("01DEPRDEPRDEPRDEPRDEPR01")
        );
        assert_eq!(memory_pointer_id("lt:edit:"), None);
        assert_eq!(memory_pointer_id("lt:edits:01X"), None);
        assert_eq!(memory_pointer_id("lt:deprecation:01X"), None);
    }

    /// 非 personal scope 的 note 分流（team 前缀给 R-M31-5 文案）。
    #[test]
    fn non_personal_note_branches_team() {
        assert!(non_personal_note("team:eng").contains("team scope"));
        assert!(!non_personal_note("weird").contains("team scope"));
    }

    /// 截断语义：不越界原样返回 false；越界按字符截断标 true（UTF-8 边界）。
    #[test]
    fn truncate_content_clamps_at_char_boundaries() {
        assert_eq!(truncate_content("短文"), ("短文".to_string(), false));
        let long: String = "汉".repeat(SOURCE_MAX_CHARS + 5);
        let (cut, truncated) = truncate_content(&long);
        assert!(truncated);
        assert_eq!(cut.chars().count(), SOURCE_MAX_CHARS);
        assert!(cut.chars().all(|c| c == '汉'), "不切碎 UTF-8");
    }

    /// MemoryGetResponse wire：flatten 后 sources_readable 与全量 DTO 键同级
    /// （additive 单键，type 键不漂移）。
    #[test]
    fn memory_get_response_flattens_dto_plus_hint() {
        let dto = MemoryDto {
            id: "01M31M31M31M31M31M31M31M31".into(),
            type_: "episodic".into(),
            scope: "personal:default".into(),
            title: None,
            body: "正文".into(),
            confidence: 0.5,
            status: "pending".into(),
            tags: vec![],
            sources: srcs(&["lt:t:mac:s:0123456789abcdef"]),
            modified_at: "2026-11-22T08:00:00Z".into(),
            occurred_at: "2026-11-22T08:00:00Z".into(),
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            proposal_kind: None,
            proposal_target: None,
            extracted_ids: None,
        };
        let v = serde_json::to_value(MemoryGetResponse {
            sources_readable: true,
            memory: dto,
        })
        .unwrap();
        assert_eq!(v["sources_readable"], true);
        assert_eq!(v["type"], "episodic", "wire 键统一 type");
        assert_eq!(v["id"], "01M31M31M31M31M31M31M31M31");
        assert!(v.get("memory").is_none(), "flatten 不嵌套 memory 键");

        // SourceEntry wire：exact 无 note/pointer_hash 键；missing 无 content 键；
        // 上游 truncated 标记原样透出（REST 面端点已截断的正文不再被本地
        // `> 24k` 重算吞掉标记）
        let v = serde_json::to_value(SourceEntry::exact("lt:t:m:s:h", "原文", true)).unwrap();
        assert_eq!(v["status"], "exact");
        assert_eq!(v["truncated"], true, "上游截断标记透出");
        assert!(v.get("note").is_none() && v.get("pointer_hash").is_none());
        let v = serde_json::to_value(SourceEntry::missing("lt:t:m:s:h", NOTE_MISSING)).unwrap();
        assert_eq!(v["status"], "missing");
        assert!(v.get("content").is_none());
        assert_eq!(v["truncated"], false);
    }

    /// 读键恒在：缺 `occurred_at` 的旧版 wire 可反序列化（回空串——eval 的 mock
    /// 形态），序列化恒带该键。
    #[test]
    fn memory_dto_occurred_at_key_always_serialized() {
        let raw = r#"{"id":"01","type":"semantic","scope":"personal:hjx","title":null,"body":"b","confidence":0.5,"status":"active","tags":[],"sources":[],"modified_at":"2026-11-21T00:00:00Z"}"#;
        let dto: MemoryDto = serde_json::from_str(raw).unwrap();
        assert_eq!(dto.occurred_at, "", "旧版 wire（无该键）回空串");
        let v = serde_json::to_value(&dto).unwrap();
        assert_eq!(v["occurred_at"], "", "序列化恒带键");
    }
}

// ---- 身份/提取器/钳制单点测试 ----

#[cfg(test)]
mod m76_identity_tests {
    use super::*;

    fn id(user: &str, is_super: bool) -> IdentityPart {
        IdentityPart(Some(MemIdentity {
            user: user.into(),
            is_super,
        }))
    }

    /// R-M76-3 语义表全矩阵（15 臂 + 第 16 臂）：三身份（非超管
    /// sub=alice / 超管 / None=自由）× 五 requested 态（缺省 /
    /// personal:alice / personal:bob / team:eng / project:x）。
    #[test]
    fn resolve_scope_matrix() {
        const DEFAULT: &str = "personal:default";
        const EXPLICIT: [&str; 4] = ["personal:alice", "personal:bob", "team:eng", "project:x"];

        // ---- 非超管 alice：恒 personal:alice ----
        let alice = id("alice", false);
        // 缺省 → 回填本人库；default 一并不看（非超管会话的 default
        // 不可信——非 personal 形态亦不回填 default）
        assert_eq!(
            resolve_scope(None, DEFAULT, &alice).unwrap(),
            "personal:alice"
        );
        assert_eq!(
            resolve_scope(None, "team:eng", &alice).unwrap(),
            "personal:alice",
            "缺省臂不看 default 值"
        );
        // 本人库精确 → 原值放行
        assert_eq!(
            resolve_scope(Some("personal:alice".into()), DEFAULT, &alice).unwrap(),
            "personal:alice"
        );
        // 他人 personal / team / project → Err：文案含钳制语义、身份与被拒值
        for v in EXPLICIT.iter().skip(1) {
            let err = resolve_scope(Some((*v).to_string()), DEFAULT, &alice).unwrap_err();
            assert!(err.contains("身份钳制"), "钳制语义文案：{err}");
            assert!(
                err.contains("alice") && err.contains(v),
                "身份与被拒值：{err}"
            );
        }
        // 第 16 臂：本人项目库三段 personal:alice:<proj> → 放行原值
        // （前缀 personal:{sub}: 是本人库，M32 项目打标同款分段）
        assert_eq!(
            resolve_scope(Some("personal:alice:lingtai".into()), DEFAULT, &alice).unwrap(),
            "personal:alice:lingtai"
        );
        // 近名负例：personal:alex 非 alice 库（冒号终结前缀防串）
        assert!(resolve_scope(Some("personal:alex".into()), DEFAULT, &alice).is_err());

        // ---- 超管：五态全自由（requested.unwrap_or(default)——现状）----
        let super_user = id("root", true);
        assert_eq!(resolve_scope(None, DEFAULT, &super_user).unwrap(), DEFAULT);
        for v in EXPLICIT {
            assert_eq!(
                resolve_scope(Some(v.into()), DEFAULT, &super_user).unwrap(),
                v
            );
        }

        // ---- None（R-M76-2 无身份=自由）：五态同超管 ----
        let free = IdentityPart(None);
        assert_eq!(resolve_scope(None, DEFAULT, &free).unwrap(), DEFAULT);
        for v in EXPLICIT {
            assert_eq!(resolve_scope(Some(v.into()), DEFAULT, &free).unwrap(), v);
        }
    }

    /// 第 17 臂（T1 审查移交 info 1）：尾星通配——scope 段实际支持尾星
    /// 前缀语法（M11 R-M11-2；smoke_stdio 既有 `team:eng*` 用法），
    /// `personal:{sub}*` 是本人库内前缀搜索。恰一枚尾星结尾且**星前
    /// 部分**满足本人库匹配规则 → 放行原值（本人子树，语义安全）；近名
    /// 负例 `personal:ale*`（星前非本人库）仍拒——通配虽可前缀命中他人
    /// 库，钳制按星前判定不放松。超管/None 星形原样自由（现状透传）。
    #[test]
    fn resolve_scope_tail_star_arm() {
        const DEFAULT: &str = "personal:default";
        let alice = id("alice", false);
        // 放行：本人库尾星 / 本人项目库尾星 / 本人项目子树尾星
        //（`personal:alice:*` 星前=personal:alice: 是本人项目前缀）
        for ok in [
            "personal:alice*",
            "personal:alice:lingtai*",
            "personal:alice:*",
        ] {
            assert_eq!(
                resolve_scope(Some(ok.into()), DEFAULT, &alice).unwrap(),
                ok,
                "{ok} 星前=本人前缀 → 原值放行"
            );
        }
        // 近名负例：星前 personal:ale 非本人库
        let err = resolve_scope(Some("personal:ale*".into()), DEFAULT, &alice).unwrap_err();
        assert!(err.contains("身份钳制"), "近名尾星须拒：{err}");
        // 其余拒形：team 星 / 纯星 / 双星（星前含星非本人前缀）/ 中置星
        for v in ["team:eng*", "*", "personal:alice**", "personal:ali*ce"] {
            assert!(
                resolve_scope(Some(v.into()), DEFAULT, &alice).is_err(),
                "{v} 须拒"
            );
        }
        // 超管/None：星形原样自由（现状透传）
        assert_eq!(
            resolve_scope(Some("team:eng*".into()), DEFAULT, &id("root", true)).unwrap(),
            "team:eng*"
        );
        assert_eq!(
            resolve_scope(Some("personal:bob*".into()), DEFAULT, &IdentityPart(None)).unwrap(),
            "personal:bob*"
        );
    }

    /// R-M76-2 容缺提取器——缺席=自由（恒 Ok）的运行时验证：经 duplex
    /// 双流真分发（与 stdio 同构，无 HTTP 面 → extensions 恒无 Parts）
    /// 调探针工具，断言提取结果 None（不报错——rmcp 原生 Extension 缺失
    /// 即 invalid_params 的对照面）。
    ///
    /// **在场臂进程内不可构造**（brief 授权按可测性裁定）：
    /// `RequestContext` 的 peer 字段无公开构造（rmcp `Peer::new` 为
    /// pub(crate)），带 `http::request::Parts` 的请求上下文只能经 HTTP
    /// 塔层真请求产生——由 T3 serve e2e 盖（auth_mw 插 MemIdentity →
    /// 工具层读得 Some）。
    #[derive(Clone)]
    struct ProbeServer;

    #[tool_router(router = probe_router)]
    impl ProbeServer {
        /// 探针：回显提取到的身份在场性（缺席 → "absent"）。
        #[tool(name = "probe", description = "identity presence probe")]
        async fn probe(&self, identity: IdentityPart) -> Result<String, ErrorData> {
            match identity.0 {
                Some(m) => Ok(format!("{}:{}", m.user, m.is_super)),
                None => Ok("absent".to_string()),
            }
        }
    }

    #[tool_handler(router = Self::probe_router())]
    impl ServerHandler for ProbeServer {
        // M94-T1：rmcp 3.12 get_info 返回 ServerConfig（主实现同款改法）；
        // Implementation #[non_exhaustive] → new() 构造（同形零漂移）。
        fn get_info(&self) -> ServerConfig {
            ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
                .with_server_info(Implementation::new(
                    "lingtai-identity-probe",
                    env!("CARGO_PKG_VERSION"),
                ))
        }
    }

    #[tokio::test]
    async fn identity_part_absent_is_none() -> anyhow::Result<()> {
        use rmcp::ServiceExt;
        use rmcp::model::CallToolRequestParams;

        let (server_transport, client_transport) = tokio::io::duplex(4096);
        let server_handle = tokio::spawn(async move {
            ProbeServer.serve(server_transport).await?.waiting().await?;
            anyhow::Ok(())
        });
        let client = ().serve(client_transport).await?;

        let got = client
            .call_tool(CallToolRequestParams::new("probe"))
            .await?;
        assert_ne!(got.is_error, Some(true));
        let text = got
            .content
            .first()
            .and_then(|c| c.as_text())
            .map(|t| t.text.as_str())
            .unwrap();
        assert_eq!(text, "absent", "无 HTTP 面 → 提取恒 Ok(None)=自由");

        client.cancel().await?;
        server_handle.await??;
        Ok(())
    }
}

// ---- 八工具身份接线 direct 集成钳制矩阵 ----

/// direct 集成钳制矩阵（brief 法 2）：MemServer + DirectBackend（真实
/// sqlite 底账）**直调工具方法消费面**（`Parameters` + `IdentityPart`
/// 手工构造——测「工具签名 → 钳制 → backend → 底账行」完整消费链）。
/// 法 1（duplex 真分发 + extensions 预插 MemIdentity）不可行系 T1 定案：
/// `RequestContext` 构造依赖 rmcp `Peer::new`（pub(crate)），带 Parts 的
/// 请求上下文只能经 HTTP 塔层真请求产生——在场臂真分发由 T3 serve e2e
/// 盖（auth_mw 插 MemIdentity → /mcp 直连）；缺席臂真分发已由 T1
/// `identity_part_absent_is_none` + smoke_stdio 三件套盖。矩阵每工具
/// 至少钳制（非超管越界 → invalid_params「身份钳制」）+ 自由（超管/
/// 无身份 → 现状行为）两臂。
#[cfg(test)]
mod m76_direct_clamp_tests {
    use super::*;
    use crate::direct::DirectBackend;
    use lingtai_memory::Lingtai;
    use lingtai_types::model::{Memory, MemoryStatus, MemoryType, NewMemory};
    use rmcp::model::ErrorCode;
    use std::sync::Arc;

    fn id(user: &str, is_super: bool) -> IdentityPart {
        IdentityPart(Some(MemIdentity {
            user: user.into(),
            is_super,
        }))
    }

    /// 装配（缺省形态）：MemServer + DirectBackend（default_scope 与配置
    /// owner 均 "default"——serve 未配 `[dream] default_user` 的部署恒等
    /// 形态）。TempDir 随元组返回保活（底账库文件的生存期锚）。
    async fn server() -> (MemServer, Arc<Lingtai>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
        let srv = MemServer::new(
            Arc::new(DirectBackend::with_defaults(lt.clone())),
            "personal:default",
        );
        (srv, lt, dir)
    }

    /// 底账直造 active 行（种子不经被测工具面——矩阵的被测对象是工具层
    /// 钳制，种子走 `lt.add` 单一路径）。
    async fn seed(lt: &Lingtai, scope: &str, body: &str, sources: Vec<String>) -> Memory {
        lt.add(NewMemory {
            type_: MemoryType::Episodic,
            scope: scope.to_string(),
            title: None,
            body: body.to_string(),
            confidence: 0.8,
            status: MemoryStatus::Active,
            tags: vec![],
            sources,
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
        })
        .await
        .unwrap()
    }

    fn add_params(scope: Option<&str>) -> Parameters<MemoryAddParams> {
        Parameters(MemoryAddParams {
            r#type: "episodic".into(),
            body: "钳制矩阵写入的正文样本。".into(),
            title: None,
            scope: scope.map(Into::into),
            tags: None,
            sources: None,
            confidence: None,
            expires_at: None,
            trigger_at: None,
            occurred_at: None,
        })
    }

    /// 越界拒绝断言共用：invalid_params + 「身份钳制」文案（不静默改写）。
    /// Ok 型走 `.err()`（免 Debug 约束——rmcp::Json 无 Debug 实现）。
    fn assert_clamped<T>(res: Result<T, ErrorData>, ctx: &str) {
        let err = res
            .err()
            .unwrap_or_else(|| panic!("{ctx} 须被身份钳制拒绝"));
        assert_eq!(
            err.code,
            ErrorCode::INVALID_PARAMS,
            "{ctx} 须 invalid_params"
        );
        assert!(
            err.message.contains("身份钳制"),
            "{ctx} 文案：{}",
            err.message
        );
    }

    /// 矩阵 1（A 分面）：memory_add 非超管显式越界 → invalid_params；缺省
    /// → 回填本人库 `personal:<sub>`（default 不回填——非超管会话的
    /// default 不可信）；底账行 scope 落本人库。
    #[tokio::test]
    async fn memory_add_identity_clamps_scope() {
        let (srv, lt, _dir) = server().await;
        let bob = id("bob", false);
        // 显式越界：team / 他人 personal 两形
        assert_clamped(
            srv.memory_add(add_params(Some("team:x")), bob.clone())
                .await,
            "team scope",
        );
        assert_clamped(
            srv.memory_add(add_params(Some("personal:alice")), bob.clone())
                .await,
            "他人 personal scope",
        );
        // 缺省 → 回填 personal:bob（default_scope=personal:default 不回填）
        let dto = srv
            .memory_add(add_params(None), bob.clone())
            .await
            .unwrap()
            .0;
        assert_eq!(dto.scope, "personal:bob");
        let row = lt.get(&dto.id).await.unwrap().expect("memory_add 落行");
        assert_eq!(row.scope, "personal:bob", "底账行 scope 落本人库");
        // 尾星存储拒（T2 审查 Nit-1）：第 17 臂是查询语义——存储面放行
        // 会落尾星字面 scope 行，行级门 scope_is_own 不认尾星 → 本人后续
        // get/source/edit/deprecate 全拒的自锁裂缝
        assert_clamped(
            srv.memory_add(add_params(Some("personal:bob*")), bob.clone())
                .await,
            "通配值存储",
        );
        // 超管尾星存储=现状自由（无自锁面——超管行门不走 scope_is_own）
        let sup = id("boss", true);
        let dto = srv
            .memory_add(add_params(Some("personal:boss*")), sup)
            .await
            .unwrap()
            .0;
        assert_eq!(dto.scope, "personal:boss*");
    }

    /// 矩阵 8：memory_search 钳制接线（含第 17 臂尾星）——非超管缺省回填
    /// `personal:<sub>` 精确过滤；尾星 `personal:<sub>*` 放行（本人子树
    /// 前缀搜索命中本人+本人项目库）；近名尾星/显式 team → invalid_params。
    #[tokio::test]
    async fn memory_search_clamp_and_tail_star_wiring() {
        let (srv, lt, _dir) = server().await;
        seed(&lt, "personal:bob", "clampstar 本人库样本", vec![]).await;
        seed(&lt, "personal:bob:proj", "clampstar 本人项目库样本", vec![]).await;
        seed(&lt, "personal:alice", "clampstar 他人库样本", vec![]).await;
        let bob = id("bob", false);
        let search = |scope: Option<&str>| {
            Parameters(MemorySearchParams {
                query: "clampstar".into(),
                type_: None,
                scope: scope.map(Into::into),
                since: None,
                until: None,
            })
        };
        // 缺省 → personal:bob 精确（项目库不计——缺省回填语义）
        let out = srv
            .memory_search(search(None), bob.clone())
            .await
            .unwrap()
            .0;
        assert_eq!(out.hits.len(), 1, "缺省回填 personal:bob 精确过滤");
        // 尾星（第 17 臂）→ 本人子树前缀（本人 + 本人项目库）
        let out = srv
            .memory_search(search(Some("personal:bob*")), bob.clone())
            .await
            .unwrap()
            .0;
        assert_eq!(out.hits.len(), 2, "尾星前缀命中本人两库");
        // 近名尾星 / 显式 team → invalid_params
        assert_clamped(
            srv.memory_search(search(Some("personal:bo*")), bob.clone())
                .await,
            "近名尾星",
        );
        assert_clamped(
            srv.memory_search(search(Some("team:x")), bob).await,
            "team scope",
        );
    }

    /// M99（R4-B1）：memory_search additive 时间键——since/until 作用
    /// 发生时间闭区间（缺值回落 created_at；与 REST `/api/search` 同名参数同语义）；
    /// 非法值 → invalid_params（err_data 对 CoreError::Invalid 的
    /// 映射）；不传零漂移（既有行为不回归）。
    #[tokio::test]
    async fn memory_search_since_until_time_filter() {
        let (srv, lt, _dir) = server().await;
        seed(&lt, "personal:default", "时间键过滤样本甲", vec![]).await;
        seed(&lt, "personal:default", "时间键过滤样本乙", vec![]).await;
        let free = id("default", true);
        let search = |since: Option<&str>, until: Option<&str>| {
            Parameters(MemorySearchParams {
                query: "时间键过滤样本".into(),
                type_: None,
                scope: None,
                since: since.map(Into::into),
                until: until.map(Into::into),
            })
        };
        // 零漂移锚：不传 → 全量 2 行
        let out = srv
            .memory_search(search(None, None), free.clone())
            .await
            .unwrap()
            .0;
        assert_eq!(out.hits.len(), 2, "不传时间键零漂移");
        // 宽窗（过去 → 现在）→ 全量命中
        let out = srv
            .memory_search(search(Some("2000-01-01T00:00:00Z"), None), free.clone())
            .await
            .unwrap()
            .0;
        assert_eq!(out.hits.len(), 2, "宽窗全量命中");
        // 上界在过去 → 0 命中（过滤生效实证）
        let out = srv
            .memory_search(search(None, Some("2000-01-01T00:00:00Z")), free.clone())
            .await
            .unwrap()
            .0;
        assert_eq!(out.hits.len(), 0, "过去上界过滤生效");
        // 下界在未来 → 0 命中
        let out = srv
            .memory_search(search(Some("2999-01-01T00:00:00Z"), None), free.clone())
            .await
            .unwrap()
            .0;
        assert_eq!(out.hits.len(), 0, "未来下界过滤生效");
        // 非法值（缺时区）→ invalid_params（与 REST 400 同源）
        let err = srv
            .memory_search(search(Some("2026-01-01T00:00:00"), None), free)
            .await
            .err()
            .expect("非法时间值须 invalid_params 拒绝");
        assert_eq!(err.code, ErrorCode::INVALID_PARAMS, "invalid_params 语义");
        assert!(err.message.contains("since/until"), "文案：{}", err.message);
    }

    /// 矩阵 2（D 分面，R-M76-5）：session_capture 非超管身份 → transcripts
    /// owner 强制 sub（配置 owner 被覆盖）；无身份 → 配置 owner（现状零
    /// 漂移锚）；超管 → 配置 owner 原样。
    #[tokio::test]
    async fn session_capture_owner_forced_to_identity() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
        // 配置 owner=alice（M41 trusted-operator）——非超管会话身份覆盖之
        let srv = MemServer::new(
            Arc::new(DirectBackend::new(
                lt.clone(),
                "personal:default",
                "alice",
                None,
            )),
            "personal:default",
        );
        let tr = |sid: &str| {
            Parameters(SessionCaptureParams {
                kind: "transcript".into(),
                payload: Some(serde_json::json!({
                    "machine": "mac-1", "project": "p", "session_id": sid,
                    "agent": "claude", "content": "钳制矩阵采集正文"
                })),
            })
        };
        // 非超管 bob → 行 owner=bob（不落配置 owner alice 名下）
        srv.session_capture(tr("s-1"), id("bob", false))
            .await
            .unwrap();
        assert!(
            lt.store
                .latest_transcript_for("bob", "mac-1", "s-1")
                .await
                .unwrap()
                .is_some(),
            "owner 强制为会话身份 bob"
        );
        assert!(
            lt.store
                .latest_transcript_for("alice", "mac-1", "s-1")
                .await
                .unwrap()
                .is_none(),
            "不落配置 owner alice 名下"
        );
        // 无身份 → 配置 owner alice（现状零漂移锚）
        srv.session_capture(tr("s-2"), IdentityPart(None))
            .await
            .unwrap();
        assert!(
            lt.store
                .latest_transcript_for("alice", "mac-1", "s-2")
                .await
                .unwrap()
                .is_some()
        );
        // 超管 → 配置 owner 原样（自由）
        srv.session_capture(tr("s-3"), id("root", true))
            .await
            .unwrap();
        assert!(
            lt.store
                .latest_transcript_for("alice", "mac-1", "s-3")
                .await
                .unwrap()
                .is_some()
        );
    }

    /// 矩阵 3+4（B/C 分面）：memory_get/source_view 非超管取他人记忆 → 拒
    /// （direct 面 get/source 原无持有行门——B 核实结论：门缺，工具层补；
    /// C 核实结论：lt:t: 指针 owner 门已在〔解析 owner 取自持有行 scope +
    /// 行级门 missing 同文案〕，缺的是持有行门，随本钳制收口）。行不在场
    /// → memory_get Ok(None) 现状（不泄漏在场性）；本人行正常读/聚合。
    #[tokio::test]
    async fn memory_get_and_source_view_cross_owner_denied() {
        let (srv, lt, _dir) = server().await;
        let alice_mem = seed(&lt, "personal:alice", "alice 的记忆原文。", vec![]).await;
        // 本人行带两类指针：lt:t:（本人域解析）+ 无行残指针
        let mine = seed(
            &lt,
            "personal:bob",
            "bob 的记忆原文。",
            vec!["lt:t:mac-1:s-1:0123456789abcdef".into()],
        )
        .await;
        let bob = id("bob", false);

        // B 分面：他人行 → 拒；不存在 id → Ok(None)（not-found 契约不变）
        assert_clamped(
            srv.memory_get(
                Parameters(MemoryGetParams {
                    id: alice_mem.id.clone(),
                }),
                bob.clone(),
            )
            .await,
            "memory_get 他人行",
        );
        assert!(
            srv.memory_get(
                Parameters(MemoryGetParams {
                    id: "01NOPE".into()
                }),
                bob.clone()
            )
            .await
            .unwrap()
            .0
            .is_none(),
            "not-found → null 现状"
        );
        // 本人行 → 正常读
        let got = srv
            .memory_get(
                Parameters(MemoryGetParams {
                    id: mine.id.clone(),
                }),
                bob.clone(),
            )
            .await
            .unwrap()
            .0
            .expect("本人行可读");
        assert_eq!(got.memory.scope, "personal:bob");

        // C 分面：他人持有行 → 拒（放行即以持有行 scope 反解 owner=alice
        // 域解析 lt:t: 原文——跨租户直读）
        assert_clamped(
            srv.source_view(
                Parameters(SourceViewParams {
                    id: alice_mem.id.clone(),
                }),
                bob.clone(),
            )
            .await,
            "source_view 他人持有行",
        );
        // 本人持有行 → 聚合正常：lt:t: 指针按 owner=bob 域解析（会话无行
        // → missing entry——指针门语义现状，不因身份接线漂移）
        let r = srv
            .source_view(
                Parameters(SourceViewParams {
                    id: mine.id.clone(),
                }),
                bob.clone(),
            )
            .await
            .unwrap()
            .0
            .expect("本人行聚合");
        assert_eq!(r.sources.len(), 1);
        assert_eq!(r.sources[0].status, "missing", "本人域指针解析现状语义");

        // 记忆指针族防植入：本人行 sources 手工带 lt:e:<他人行 id> →
        // 聚合下钻核行拒（direct 面按 id 回表原无身份门——rest 面由 serve
        // reader ACL 403 硬 Err 同构）
        let crafted = seed(
            &lt,
            "personal:bob",
            "植入指针的记忆。",
            vec![format!("lt:e:{}", alice_mem.id)],
        )
        .await;
        assert_clamped(
            srv.source_view(Parameters(SourceViewParams { id: crafted.id }), bob)
                .await,
            "lt:e: 植入他人指针",
        );
    }

    /// 矩阵 5（对照臂）：超管身份 → 现状自由——memory_add 任意 scope 原样
    /// 落、缺省回填 default、memory_get/source_view 他人行自由读。
    #[tokio::test]
    async fn super_identity_free_path() {
        let (srv, lt, _dir) = server().await;
        let root = id("root", true);
        let dto = srv
            .memory_add(add_params(Some("team:eng")), root.clone())
            .await
            .unwrap()
            .0;
        assert_eq!(dto.scope, "team:eng", "超管显式 scope 原样落");
        let dto = srv
            .memory_add(add_params(None), root.clone())
            .await
            .unwrap()
            .0;
        assert_eq!(
            dto.scope, "personal:default",
            "超管缺省回填 default（现状）"
        );
        let alice_mem = seed(&lt, "personal:alice", "alice 的记忆原文。", vec![]).await;
        assert!(
            srv.memory_get(
                Parameters(MemoryGetParams {
                    id: alice_mem.id.clone()
                }),
                root.clone()
            )
            .await
            .unwrap()
            .0
            .is_some(),
            "超管 memory_get 他人行自由"
        );
        assert!(
            srv.source_view(Parameters(SourceViewParams { id: alice_mem.id }), root)
                .await
                .unwrap()
                .0
                .is_some(),
            "超管 source_view 他人行自由"
        );
    }

    /// 矩阵 6（零漂移锚）：IdentityPart(None) → 现状——memory_add 任意 scope
    /// 自由声明、缺省回填 default、memory_get 任意 id 自由（无鉴权/direct
    /// 单测形态全走本臂，R-M76-6）。
    #[tokio::test]
    async fn no_identity_free_zero_drift() {
        let (srv, _lt, _dir) = server().await;
        let free = IdentityPart(None);
        let dto = srv
            .memory_add(add_params(Some("team:x")), free.clone())
            .await
            .unwrap()
            .0;
        assert_eq!(dto.scope, "team:x", "无身份显式 scope 自由（现状）");
        let dto = srv
            .memory_add(add_params(None), free.clone())
            .await
            .unwrap()
            .0;
        assert_eq!(
            dto.scope, "personal:default",
            "无身份缺省回填 default（现状）"
        );
        assert!(
            srv.memory_get(Parameters(MemoryGetParams { id: dto.id }), free)
                .await
                .unwrap()
                .0
                .is_some(),
            "无身份 memory_get 自由"
        );
    }

    /// 矩阵 7（A 分面目标行钳制）：memory_edit/memory_deprecate/memory_feedback
    /// 三工具非超管 + 他人目标行 → invalid_params「身份钳制」；本人目标
    /// 行 → 提案落行/反馈落 events 正常（配置 owner 对齐会话身份的部署
    /// 形态——direct 面 ensure_operator_scope 是配置 owner 自查，与身份
    /// 门正交；超管/None 对配置 owner 域行为不变，既有 tests/direct.rs
    /// M51 组照绿承担）。
    #[tokio::test]
    async fn propose_and_feedback_target_clamps() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
        // 配置 owner=bob（对齐会话身份——本人目标行的正臂走通两道门）
        let srv = MemServer::new(
            Arc::new(DirectBackend::new(
                lt.clone(),
                "personal:default",
                "bob",
                None,
            )),
            "personal:default",
        );
        let alice_mem = seed(&lt, "personal:alice", "alice 目标行。", vec![]).await;
        let mine = seed(&lt, "personal:bob", "bob 目标行。", vec![]).await;
        let bob = id("bob", false);

        // 三工具各一臂：他人目标 → 拒
        assert_clamped(
            srv.memory_edit(
                Parameters(MemoryEditParams {
                    id: alice_mem.id.clone(),
                    body: Some("越权修正。".into()),
                    title: None,
                    tags: None,
                    confidence: None,
                }),
                bob.clone(),
            )
            .await,
            "memory_edit 他人目标",
        );
        assert_clamped(
            srv.memory_deprecate(
                Parameters(MemoryDeprecateParams {
                    id: alice_mem.id.clone(),
                    reason: "越权废弃。".into(),
                }),
                bob.clone(),
            )
            .await,
            "memory_deprecate 他人目标",
        );
        assert_clamped(
            srv.memory_feedback(
                Parameters(MemoryFeedbackParams {
                    memory_id: alice_mem.id.clone(),
                    signal: "adopted".into(),
                    query: None,
                    rank: None,
                    source: None,
                }),
                bob.clone(),
            )
            .await,
            "memory_feedback 他人目标",
        );

        // 正臂：本人目标 → 提案 pending + lt:edit: 指针；反馈落 events
        let prop = srv
            .memory_edit(
                Parameters(MemoryEditParams {
                    id: mine.id.clone(),
                    body: Some("本人修正正文。".into()),
                    title: None,
                    tags: None,
                    confidence: None,
                }),
                bob.clone(),
            )
            .await
            .unwrap()
            .0;
        assert_eq!(prop.status, "pending");
        assert_eq!(prop.sources, vec![format!("lt:edit:{}", mine.id)]);
        srv.memory_feedback(
            Parameters(MemoryFeedbackParams {
                memory_id: mine.id.clone(),
                signal: "adopted".into(),
                query: Some("钳制矩阵查询".into()),
                rank: None,
                source: None,
            }),
            bob,
        )
        .await
        .unwrap();
        let events = lt.store.list_recent_events(10).await.unwrap();
        assert!(
            events.iter().any(|e| e.1 == "memory.feedback"),
            "反馈信号落 events：{events:?}"
        );
        // M80：actor 身份联动——非超管会话的 feedback 事件 actor = 会话
        // 用户名 bob（不再是恒 "agent"；审计可追。四元组 (id, kind,
        // actor, at)——actor 是 .2）
        let fb_ev = events
            .iter()
            .find(|e| e.1 == "memory.feedback")
            .expect("feedback 事件在场");
        assert_eq!(fb_ev.2, "bob", "事件 actor = 会话用户名（M80 联动）");
    }
}

// ---- （spec 2026-11-28）operator 门身份感知——F-1 缺口闭合矩阵 ----

/// direct 集成矩阵（形态同 [`m76_direct_clamp_tests`]：直调工具方法
/// 消费面）：F-1 部署形态（配置 owner="default"——`[dream] default_user`
/// 缺省未与账号对齐）下，非超管会话身份对**本人库**目标行的
/// memory_edit/memory_deprecate/memory_feedback 三工具可用（此前被
/// 配置 owner 自查门拒 "outside operator scope"，「被钳制可用」对
/// 3/8 工具不成立）；他人库仍拒（行级门不变）。现状锚：无
/// 身份/超管仍按配置 owner 域判（配置门原样零漂移——超管只免身份钳制
/// 面，operator 门语义不变）。
#[cfg(test)]
mod m78_operator_gate_tests {
    use super::*;
    use crate::direct::DirectBackend;
    use lingtai_memory::Lingtai;
    use lingtai_types::model::{Memory, MemoryStatus, MemoryType, NewMemory};
    use rmcp::model::ErrorCode;
    use std::sync::Arc;

    fn id(user: &str, is_super: bool) -> IdentityPart {
        IdentityPart(Some(MemIdentity {
            user: user.into(),
            is_super,
        }))
    }

    /// 装配（F-1 部署形态）：`with_defaults`——配置 owner="default"
    /// （serve 未配 `[dream] default_user` 的部署恒等形态，与账号 bob
    /// 不对齐——F-1 缺口正是在该形态下被触发）。
    async fn server() -> (MemServer, Arc<Lingtai>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
        let srv = MemServer::new(
            Arc::new(DirectBackend::with_defaults(lt.clone())),
            "personal:default",
        );
        (srv, lt, dir)
    }

    /// 底账直造 active 目标行（种子不经被测工具面——被测对象是工具层
    /// 接线 + backend operator 门）。
    async fn seed(lt: &Lingtai, scope: &str, body: &str) -> Memory {
        lt.add(NewMemory {
            type_: MemoryType::Episodic,
            scope: scope.to_string(),
            title: None,
            body: body.to_string(),
            confidence: 0.8,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
        })
        .await
        .unwrap()
    }

    /// 越界拒绝断言共用（同 m76 形态）：invalid_params + 「身份钳制」
    /// 文案。Ok 型走 `.err()`（免 Debug 约束——rmcp::Json 无 Debug 实现）。
    fn assert_clamped<T>(res: Result<T, ErrorData>, ctx: &str) {
        let err = res
            .err()
            .unwrap_or_else(|| panic!("{ctx} 须被身份钳制拒绝"));
        assert_eq!(
            err.code,
            ErrorCode::INVALID_PARAMS,
            "{ctx} 须 invalid_params"
        );
        assert!(
            err.message.contains("身份钳制"),
            "{ctx} 文案：{}",
            err.message
        );
    }

    /// 配置 owner 门拒绝断言共用：invalid_params + "outside operator
    /// scope"（backend 面 M51 门文案——现状锚臂用）。
    fn assert_operator_refused<T>(res: Result<T, ErrorData>, ctx: &str) {
        let err = res
            .err()
            .unwrap_or_else(|| panic!("{ctx} 须被配置 owner 门拒绝"));
        assert_eq!(
            err.code,
            ErrorCode::INVALID_PARAMS,
            "{ctx} 须 invalid_params"
        );
        assert!(
            err.message.contains("outside operator scope"),
            "{ctx} 文案：{}",
            err.message
        );
    }

    /// F-1 缺口闭合锚（R-M78-2/3）：配置 owner="default" 未对齐部署下，
    /// 非超管 bob 会话身份对本人库 personal:bob 目标行三工具全 ✓
    /// （operator 门身份感知——effective_owner=会话 bob，不再被配置
    /// owner 自查门拒）；他人库 personal:alice 三工具全拒（工具层行级
    /// 门先于 backend，M76 A 分面不变）。
    #[tokio::test]
    async fn operator_gate_identity_aware() {
        let (srv, lt, _dir) = server().await;
        // 三条本人行：edit/deprecate 各一（提案单开互斥，一目标一行）；
        // feedback 不产提案，独立行保持清晰
        let edit_row = seed(&lt, "personal:bob", "m78 本人 edit 目标行。").await;
        let dep_row = seed(&lt, "personal:bob", "m78 本人 deprecate 目标行。").await;
        let fb_row = seed(&lt, "personal:bob", "m78 本人 feedback 目标行。").await;
        let alice_row = seed(&lt, "personal:alice", "m78 他人目标行。").await;
        let bob = id("bob", false);

        // edit：本人库提案落行（F-1——M78 前此处 "outside operator scope"）
        let prop = srv
            .memory_edit(
                Parameters(MemoryEditParams {
                    id: edit_row.id.clone(),
                    body: Some("m78 身份感知修正正文。".into()),
                    title: None,
                    tags: None,
                    confidence: None,
                }),
                bob.clone(),
            )
            .await
            .unwrap()
            .0;
        assert_eq!(prop.status, "pending");
        assert_eq!(prop.sources, vec![format!("lt:edit:{}", edit_row.id)]);
        // M80：actor 身份联动——非超管会话的提案 actor = 会话用户名
        //（审计可追；库行回查取真实落值非 DTO 投影）
        let row = lt.get(&prop.id).await.unwrap().expect("提案行落库");
        assert_eq!(row.body, "m78 身份感知修正正文。");
        // actor 不在 MemoryDto 面——经 events 流断言（提案落 user 无事件，
        // 以 feedback 事件 actor 断言联动；此处先锁提案行为面）

        // deprecate：本人库提案落行（lt:deprecate: 指针）
        let prop = srv
            .memory_deprecate(
                Parameters(MemoryDeprecateParams {
                    id: dep_row.id.clone(),
                    reason: "m78 身份感知废弃理由。".into(),
                }),
                bob.clone(),
            )
            .await
            .unwrap()
            .0;
        assert_eq!(prop.status, "pending");
        assert_eq!(prop.sources, vec![format!("lt:deprecate:{}", dep_row.id)]);

        // feedback：本人库反馈落 events
        srv.memory_feedback(
            Parameters(MemoryFeedbackParams {
                memory_id: fb_row.id.clone(),
                signal: "adopted".into(),
                query: Some("m78 身份感知查询".into()),
                rank: None,
                source: None,
            }),
            bob.clone(),
        )
        .await
        .unwrap();
        let events = lt.store.list_recent_events(10).await.unwrap();
        assert!(
            events.iter().any(|e| e.1 == "memory.feedback"),
            "反馈信号落 events：{events:?}"
        );

        // 他人库三工具全拒（M76 A 分面行级门——身份钳制文案不变）
        assert_clamped(
            srv.memory_edit(
                Parameters(MemoryEditParams {
                    id: alice_row.id.clone(),
                    body: Some("越权修正。".into()),
                    title: None,
                    tags: None,
                    confidence: None,
                }),
                bob.clone(),
            )
            .await,
            "memory_edit 他人目标",
        );
        assert_clamped(
            srv.memory_deprecate(
                Parameters(MemoryDeprecateParams {
                    id: alice_row.id.clone(),
                    reason: "越权废弃。".into(),
                }),
                bob.clone(),
            )
            .await,
            "memory_deprecate 他人目标",
        );
        assert_clamped(
            srv.memory_feedback(
                Parameters(MemoryFeedbackParams {
                    memory_id: alice_row.id.clone(),
                    signal: "adopted".into(),
                    query: None,
                    rank: None,
                    source: None,
                }),
                bob,
            )
            .await,
            "memory_feedback 他人目标",
        );
    }

    /// 现状锚（R-M78-4 零漂移）：无身份（None）与超管仍按配置 owner
    /// （"default"）域判——配置域内 personal:default 提案 ✓；域外
    /// personal:bob 拒（配置门原样 "outside operator scope"）。超管只免
    /// 身份钳制面（行级门不触发直过），operator 门语义与 None 同（不传
    /// operator——R-M78-3 超管 → None）。
    #[tokio::test]
    async fn operator_gate_none_and_super_config_owner_unchanged() {
        let (srv, lt, _dir) = server().await;
        // 配置域两条（None/超管各一——提案单开互斥）+ 域外一条（拒绝不
        // 落提案，两臂共用）
        let none_row = seed(&lt, "personal:default", "m78 配置域 None 臂目标行。").await;
        let super_row = seed(&lt, "personal:default", "m78 配置域超管臂目标行。").await;
        let bob_row = seed(&lt, "personal:bob", "m78 域外目标行。").await;

        // 无身份：配置域内 ✓（现状）；域外拒（配置门原样）
        let prop = srv
            .memory_edit(
                Parameters(MemoryEditParams {
                    id: none_row.id.clone(),
                    body: Some("配置域修正正文。".into()),
                    title: None,
                    tags: None,
                    confidence: None,
                }),
                IdentityPart(None),
            )
            .await
            .unwrap()
            .0;
        assert_eq!(prop.status, "pending", "无身份配置域提案现状可用");
        assert_operator_refused(
            srv.memory_edit(
                Parameters(MemoryEditParams {
                    id: bob_row.id.clone(),
                    body: Some("越权修正。".into()),
                    title: None,
                    tags: None,
                    confidence: None,
                }),
                IdentityPart(None),
            )
            .await,
            "无身份域外目标",
        );

        // 超管：身份面自由（不经行级钳制），配置 owner 门语义同 None
        let prop = srv
            .memory_edit(
                Parameters(MemoryEditParams {
                    id: super_row.id.clone(),
                    body: Some("超管配置域修正正文。".into()),
                    title: None,
                    tags: None,
                    confidence: None,
                }),
                id("root", true),
            )
            .await
            .unwrap()
            .0;
        assert_eq!(prop.status, "pending", "超管配置域提案现状可用");
        assert_operator_refused(
            srv.memory_edit(
                Parameters(MemoryEditParams {
                    id: bob_row.id.clone(),
                    body: Some("越权修正。".into()),
                    title: None,
                    tags: None,
                    confidence: None,
                }),
                id("root", true),
            )
            .await,
            "超管域外目标（配置门原样）",
        );
    }
}

/// skill 面身份钳制 + TTL 镜像语义（身份钳制同款口径在
/// skill_list/skill_read 两新工具上的接线锁）。
#[cfg(test)]
mod m92_skill_clamp_tests {
    use super::*;
    use crate::direct::DirectBackend;
    use lingtai_memory::Lingtai;
    use lingtai_types::model::{Memory, MemoryStatus, MemoryType, NewMemory};
    use rmcp::model::ErrorCode;
    use std::sync::Arc;

    fn id(user: &str, is_super: bool) -> IdentityPart {
        IdentityPart(Some(MemIdentity {
            user: user.into(),
            is_super,
        }))
    }

    async fn server() -> (MemServer, Arc<Lingtai>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
        let srv = MemServer::new(
            Arc::new(DirectBackend::with_defaults(lt.clone())),
            "personal:default",
        );
        (srv, lt, dir)
    }

    /// 底账直造 active procedural 行（种子不经被测工具面——被测对象是
    /// 工具层钳制与投影，种子走 `lt.add` 单一路径；m76 同款口径）。
    async fn seed_proc(lt: &Lingtai, scope: &str, body: &str, expires_at: Option<&str>) -> Memory {
        lt.add(NewMemory {
            type_: MemoryType::Procedural,
            scope: scope.to_string(),
            title: None,
            body: body.to_string(),
            confidence: 0.8,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: expires_at.map(String::from),
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
        })
        .await
        .unwrap()
    }

    fn list_params(scope: Option<&str>) -> Parameters<SkillListParams> {
        Parameters(SkillListParams {
            limit: None,
            scope: scope.map(Into::into),
        })
    }

    fn read_params(name: &str) -> Parameters<SkillReadParams> {
        Parameters(SkillReadParams { name: name.into() })
    }

    fn assert_clamped<T>(res: Result<T, ErrorData>, ctx: &str) {
        let err = res
            .err()
            .unwrap_or_else(|| panic!("{ctx} 须被身份钳制拒绝"));
        assert_eq!(
            err.code,
            ErrorCode::INVALID_PARAMS,
            "{ctx} 须 invalid_params"
        );
        assert!(
            err.message.contains("身份钳制"),
            "{ctx} 文案：{}",
            err.message
        );
    }

    /// 钳制 1（memory_search 同款双径在 skill_list 的接线）：非超管缺省 →
    /// 回填本人库（目录恰本人行）；显式越界（team/他人库）→ invalid_params。
    #[tokio::test]
    async fn skill_list_identity_clamps_scope() {
        let (srv, lt, _dir) = server().await;
        seed_proc(&lt, "personal:alice", "alice 的发布流程正文样例。", None).await;
        let bob_row = seed_proc(&lt, "personal:bob", "bob 的发布流程正文样例。", None).await;

        let bob = id("bob", false);
        assert_clamped(
            srv.skill_list(list_params(Some("team:eng")), bob.clone())
                .await,
            "team scope",
        );
        assert_clamped(
            srv.skill_list(list_params(Some("personal:alice")), bob.clone())
                .await,
            "他人 personal scope",
        );
        // 缺省 → 回填 personal:bob：目录恰 bob 本人一行（default_scope
        // 不回填——非超管会话的 default 不可信，M76 同裁定）
        let resp = srv.skill_list(list_params(None), bob).await.unwrap().0;
        assert_eq!(resp.skills.len(), 1, "目录恰本人行");
        assert_eq!(resp.skills[0].name, format!("lingtai-{}", bob_row.id));
        assert_eq!(resp.skills[0].scope, "personal:bob");
    }

    /// 钳制 2（B 分面同款在 skill_read 的接线）：非超管跨库行 →
    /// invalid_params；本人行 → ok（全前缀名直读成功）。
    #[tokio::test]
    async fn skill_read_identity_row_gate() {
        let (srv, lt, _dir) = server().await;
        let alice_row = seed_proc(&lt, "personal:alice", "alice 的部署流程正文样例。", None).await;
        let bob_row = seed_proc(&lt, "personal:bob", "bob 的部署流程正文样例。", None).await;

        assert_clamped(
            srv.skill_read(read_params(&alice_row.id), id("bob", false))
                .await,
            "跨库持有行",
        );
        let ok = srv
            .skill_read(
                read_params(&format!("lingtai-{}", bob_row.id)),
                id("bob", false),
            )
            .await
            .unwrap()
            .0
            .expect("本人行可读");
        assert_eq!(ok.name, format!("lingtai-{}", bob_row.id));
        assert!(
            ok.content
                .starts_with(&format!("---\nname: lingtai-{}", bob_row.id)),
            "content 是 SKILL.md 全文"
        );
    }

    /// TTL 镜像：过期 active procedural 行 skill_read → null（get 单条
    /// 直取不滤过期，本门与目录面缺省隐身〔R-M85-2〕互为镜像）。
    #[tokio::test]
    async fn skill_read_expired_row_is_null() {
        let (srv, lt, _dir) = server().await;
        let exp = seed_proc(
            &lt,
            "personal:default",
            "已过期的流程正文样例一条。",
            Some("2020-01-01T00:00:00Z"),
        )
        .await;
        let got = srv
            .skill_read(read_params(&exp.id), id("default", true))
            .await
            .unwrap()
            .0;
        assert!(got.is_none(), "过期行不是可用 skill → null");
    }

    // ---- 用户写入面自动审：DirectBackend 接线（governance auto_approve）----

    /// DirectBackend 注入 policy 后 add 走自动审：缺省置信度 0.5 过阈
    /// → Active + memories.approved（actor=auto）；客户端自报 confidence
    /// 不采信（judge 同款用例见 tests/judge.rs）；对照臂 with_defaults
    /// （无策略）→ 恒 pending 零漂移。
    #[tokio::test]
    async fn direct_backend_add_applies_auto_review_policy() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
        let backend = DirectBackend::new(
            lt.clone(),
            "personal:hjx",
            "hjx",
            Some(lingtai_memory::AutoReviewPolicy {
                min_confidence: 0.4,
                conflict_floor: None,
            }),
        );
        let req = MemoryAddRequest {
            type_: "semantic".into(),
            body: "直连面自动批过阈值的记忆正文样本".into(),
            title: None,
            scope: None,
            tags: vec![],
            sources: vec![],
            confidence: Some(0.9),
            expires_at: None,
            trigger_at: None,
            occurred_at: None,
        };
        let m = backend.add(req).await.unwrap();
        assert_eq!(m.status, "active", "注入策略后过阈值自动批");
        let evs = lt
            .store
            .list_events_by_kind("memories.approved", 10)
            .await
            .unwrap();
        assert_eq!(evs.len(), 1, "approved 审计恰一条");
        assert_eq!(evs[0].actor, "auto");

        // 对照臂：with_defaults（无策略）→ 恒 pending 零漂移
        let lt2 = Arc::new(Lingtai::open_with_dims(&dir.path().join("b"), 2).unwrap());
        let backend2 = DirectBackend::with_defaults(lt2.clone());
        let req2 = MemoryAddRequest {
            type_: "semantic".into(),
            body: "无策略构造恒留待审的对照正文样本".into(),
            title: None,
            scope: None,
            tags: vec![],
            sources: vec![],
            confidence: Some(0.99),
            expires_at: None,
            trigger_at: None,
            occurred_at: None,
        };
        let m2 = backend2.add(req2).await.unwrap();
        assert_eq!(m2.status, "pending", "无策略零漂移");
        let added = lt2
            .store
            .list_events_by_kind("memories.added", 10)
            .await
            .unwrap();
        assert_eq!(added.len(), 1, "无策略落 added 介入信号");
    }
}

/// skill 目录行渲染（hooks 会话注入的目录面——与 SKILL.md
/// frontmatter 同源的 name+description 对，每行一条）。
#[cfg(test)]
mod m92_skill_catalog_tests {
    use super::*;

    fn dto(id: &str, title: Option<&str>, body: &str) -> MemoryDto {
        MemoryDto {
            id: id.into(),
            type_: "procedural".into(),
            scope: "personal:default".into(),
            title: title.map(String::from),
            body: body.into(),
            confidence: 0.8,
            status: "active".into(),
            tags: vec![],
            sources: vec![],
            modified_at: "2026-11-29T00:00:00Z".into(),
            occurred_at: "2026-11-29T00:00:00Z".into(),
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            proposal_kind: None,
            proposal_target: None,
            extracted_ids: None,
        }
    }

    #[test]
    fn skill_catalog_lines_are_name_description_pairs() {
        let cat = render_skill_catalog(&[
            dto("01a", Some("发布流程"), "发布前跑 export 校验"),
            dto("01b", None, "部署前先备份再迁移数据"),
        ]);
        let lines: Vec<&str> = cat.lines().collect();
        assert_eq!(lines.len(), 2, "每条 skill 一行：{cat:?}");
        assert!(
            lines[0].starts_with("lingtai-01a："),
            "行首是 skill name：{lines:?}"
        );
        assert!(lines[0].contains("发布流程"), "title 优先为 description 源");
        assert!(lines[1].starts_with("lingtai-01b："));
        assert!(lines[1].contains("部署前先备份"), "body 首行兜底");
        assert!(!cat.ends_with('\n'), "末行不带换行（index 原文契约同款）");
    }

    #[test]
    fn skill_catalog_empty_is_empty_string() {
        assert_eq!(render_skill_catalog(&[]), "");
    }
}

/// 到期目录行渲染（hooks 会话注入的目录面——body 首行 + due
/// 时间戳，每条一行；与 [`render_skill_catalog`] 同文件同风格的消费面
/// 渲染单源）。
#[cfg(test)]
mod m96_due_catalog_tests {
    use super::*;

    fn due_dto(id: &str, body: &str, trigger_at: &str) -> MemoryDto {
        MemoryDto {
            id: id.into(),
            type_: "semantic".into(),
            scope: "personal:default".into(),
            title: Some("标题不进到期目录".into()),
            body: body.into(),
            confidence: 0.6,
            status: "active".into(),
            tags: vec![],
            sources: vec![],
            modified_at: "2026-12-01T00:00:00Z".into(),
            occurred_at: "2026-12-01T00:00:00Z".into(),
            expires_at: None,
            proposal_kind: None,
            proposal_target: None,
            extracted_ids: None,
            trigger_at: Some(trigger_at.into()),
            fired_at: Some("2026-12-02T00:00:00Z".into()),
        }
    }

    /// ①渲染格式（brief Step 1）：每条一行
    /// `lingtai-<id>：<body 首行>（due <trigger_at>）`——body 首行（spec
    /// §六原文，与 skill 目录的 title 优先不同）、多行 body 截首行、
    /// 行序保持输入序；末行不带换行（index 视图原文契约同款）。
    #[test]
    fn due_catalog_lines_are_body_head_with_due_stamp() {
        let cat = render_due_catalog(&[
            due_dto(
                "01a",
                "十二月五号和小王复盘项目\n第二行不进目录",
                "2026-12-05T00:00:00.000000000Z",
            ),
            due_dto("01b", "归还图书馆的书", "2026-12-01T00:00:00.000000000Z"),
        ]);
        let lines: Vec<&str> = cat.lines().collect();
        assert_eq!(lines.len(), 2, "每条提醒一行：{cat:?}");
        assert_eq!(
            lines[0], "lingtai-01a：十二月五号和小王复盘项目（due 2026-12-05T00:00:00.000000000Z）",
            "行形态 = name：body 首行（due trigger_at）：{lines:?}"
        );
        assert_eq!(
            lines[1], "lingtai-01b：归还图书馆的书（due 2026-12-01T00:00:00.000000000Z）",
            "行序保持输入序"
        );
        assert!(!cat.ends_with('\n'), "末行不带换行（index 原文契约同款）");
        // 多行 body 截首行：第二行不得泄入
        assert!(!cat.contains("第二行"), "多行 body 截首行：{cat:?}");
        // title 不进到期目录（spec §六：body 首行——与 skill 目录 title
        // 优先的口径差异）
        assert!(!cat.contains("标题不进到期目录"), "title 不参与：{cat:?}");
    }

    /// ②空 Vec → 空串（hook 契约零噪音——`[ -n "$due_list" ]` 门恒关）。
    #[test]
    fn due_catalog_empty_is_empty_string() {
        assert_eq!(render_due_catalog(&[]), "");
    }
}

/// reminder_ack 身份钳制 + 事件 actor 联动（行级门 +
/// operator 门 / actor 联动在第十一件工具上的接线锁——直调
/// 工具方法消费面，形态同 [`m76_direct_clamp_tests`]：wire 真分发无
/// HTTP 塔层恒无身份，在场臂经 IdentityPart 手工构造）。
#[cfg(test)]
mod m96_reminder_ack_tests {
    use super::*;
    use crate::direct::DirectBackend;
    use lingtai_memory::Lingtai;
    use lingtai_types::model::{Memory, MemoryStatus, MemoryType, NewMemory};
    use rmcp::model::ErrorCode;
    use std::sync::Arc;

    fn id(user: &str, is_super: bool) -> IdentityPart {
        IdentityPart(Some(MemIdentity {
            user: user.into(),
            is_super,
        }))
    }

    /// 装配（缺省形态——配置 owner="default"，serve 未配 `[dream]
    /// default_user` 的部署恒等形态；m76/m78 同款）。
    async fn server() -> (MemServer, Arc<Lingtai>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
        let srv = MemServer::new(
            Arc::new(DirectBackend::with_defaults(lt.clone())),
            "personal:default",
        );
        (srv, lt, dir)
    }

    /// 底账直造挂账 active 行 + fire（fired_at 落账——消费确认的观察
    /// 前提；种子不经被测工具面）。
    async fn seed_due_fired(lt: &Lingtai, scope: &str, body: &str) -> Memory {
        let m = lt
            .add(NewMemory {
                type_: MemoryType::Semantic,
                scope: scope.into(),
                title: None,
                body: body.into(),
                confidence: 0.6,
                status: MemoryStatus::Active,
                tags: vec![],
                sources: vec![],
                expires_at: None,
                trigger_at: Some("2020-01-01T00:00:00Z".into()),
                fired_at: None,
                occurred_at: None,
            })
            .await
            .unwrap();
        lt.store
            .fire_due_triggers(
                std::slice::from_ref(&m.id),
                &chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
            )
            .await
            .unwrap();
        m
    }

    fn ack_params(id: &str) -> Parameters<ReminderAckParams> {
        Parameters(ReminderAckParams { id: id.into() })
    }

    /// 越界拒绝断言共用（m76 同款形态）：invalid_params + 「身份钳制」文案。
    fn assert_clamped<T>(res: Result<T, ErrorData>, ctx: &str) {
        let err = res
            .err()
            .unwrap_or_else(|| panic!("{ctx} 须被身份钳制拒绝"));
        assert_eq!(
            err.code,
            ErrorCode::INVALID_PARAMS,
            "{ctx} 须 invalid_params"
        );
        assert!(
            err.message.contains("身份钳制"),
            "{ctx} 文案：{}",
            err.message
        );
    }

    /// ⑤ owner 钳制 + ack 事件 actor 联动（R-M96-T4b 核心）：非超管 bob
    /// 本人库 ack → 归零 + memory.ack 事件 actor=bob（「谁 ack 的」审计
    /// 可辨——不再是恒系统常量）；他人库 → invalid_params 身份钳制（行
    /// 不动 fail-closed）；fire 事件 actor 恒 "prospective"（系统行为
    /// ——与 ack 的人机确认口径分流，不随联动漂移）。
    #[tokio::test]
    async fn reminder_ack_clamps_owner_and_links_actor() {
        let (srv, lt, _dir) = server().await;
        let alice_row = seed_due_fired(&lt, "personal:alice", "alice 的到期事项正文。").await;
        let bob_row = seed_due_fired(&lt, "personal:bob", "bob 的到期事项正文。").await;
        let bob = id("bob", false);

        // 他人库 → 拒（行不动——fail-closed）
        assert_clamped(
            srv.reminder_ack(ack_params(&alice_row.id), bob.clone())
                .await,
            "reminder_ack 他人目标",
        );
        let row = lt.get(&alice_row.id).await.unwrap().unwrap();
        assert!(
            row.trigger_at.is_some() && row.fired_at.is_some(),
            "被拒面不得动行"
        );

        // 本人库 → 归零 + 事件 actor=会话用户名（M80 联动同款）
        let resp = srv
            .reminder_ack(ack_params(&bob_row.id), bob)
            .await
            .unwrap()
            .0;
        assert_eq!(resp.acked, 1, "本人库归零一行");
        let row = lt.get(&bob_row.id).await.unwrap().unwrap();
        assert!(row.trigger_at.is_none() && row.fired_at.is_none());
        let acks = lt
            .store
            .list_events_by_kind(lingtai_memory::events::EVENT_MEMORY_ACK, 10)
            .await
            .unwrap();
        assert_eq!(acks.len(), 1, "memory.ack 事件恰一条");
        assert_eq!(
            acks[0].actor, "bob",
            "ack 事件 actor = 会话用户名（谁 ack 的可辨，R-M96-T4b）"
        );
        // fire 事件 actor 恒系统常量（两条种子行各 fire 一次）
        let dues = lt
            .store
            .list_events_by_kind(lingtai_memory::events::EVENT_MEMORY_DUE, 10)
            .await
            .unwrap();
        assert_eq!(dues.len(), 2);
        assert!(
            dues.iter().all(|e| e.actor == "prospective"),
            "fire actor 恒 prospective（系统行为，不随 ack 联动漂移）"
        );
    }

    /// 现状锚（M78 operator 门语义同款）：无身份/超管走配置 owner
    /// （"default"）域判——配置域内可用（actor "agent" 缺省）；域外拒
    /// "outside operator scope"（超管只免身份钳制面，配置门原样）。
    #[tokio::test]
    async fn reminder_ack_none_and_super_config_owner_domain() {
        let (srv, lt, _dir) = server().await;
        let mine = seed_due_fired(&lt, "personal:default", "配置域内的到期事项正文。").await;
        let other = seed_due_fired(&lt, "personal:bob", "配置域外的到期事项正文。").await;

        // 无身份：配置域内可用（现状零漂移锚——actor 缺省 "agent"）
        let resp = srv
            .reminder_ack(ack_params(&mine.id), IdentityPart(None))
            .await
            .unwrap()
            .0;
        assert_eq!(resp.acked, 1, "无身份配置域内可用");
        let acks = lt
            .store
            .list_events_by_kind(lingtai_memory::events::EVENT_MEMORY_ACK, 10)
            .await
            .unwrap();
        assert_eq!(acks.len(), 1);
        assert_eq!(acks[0].actor, "agent", "无身份缺省 agent");

        // 超管：身份面自由（不经行级钳制），配置 owner 门语义同 None——
        // 域外行拒（配置门原样 "outside operator scope"）
        let err = srv
            .reminder_ack(ack_params(&other.id), id("root", true))
            .await
            .err()
            .expect("超管域外目标须被配置 owner 门拒");
        assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
        assert!(
            err.message.contains("outside operator scope"),
            "配置门原样: {}",
            err.message
        );
        // 被拒面行不动
        let row = lt.get(&other.id).await.unwrap().unwrap();
        assert!(row.trigger_at.is_some(), "域外行不动");
    }
}

// ---- 订阅轮询的失败退避（纯状态机）----

use crate::subscription::PollBackoff;

/// 连续失败逐跳翻倍，60 秒封顶后不再增长。
#[test]
fn poll_backoff_doubles_per_failure_and_caps_at_60s() {
    let mut b = PollBackoff::new();
    assert_eq!(
        b.delay(),
        std::time::Duration::from_secs(1),
        "起始间隔 1 秒"
    );
    for want in [2u64, 4, 8, 16, 32, 60, 60, 60] {
        b.fail();
        assert_eq!(
            b.delay(),
            std::time::Duration::from_secs(want),
            "失败后间隔 {want} 秒"
        );
    }
}

/// 成功一跳即归位 1 秒，之后的失败重新从 2 秒翻起。
#[test]
fn poll_backoff_resets_to_base_after_success() {
    let mut b = PollBackoff::new();
    for _ in 0..4 {
        b.fail();
    }
    assert_eq!(b.delay(), std::time::Duration::from_secs(16));
    b.reset();
    assert_eq!(
        b.delay(),
        std::time::Duration::from_secs(1),
        "成功后归位 1 秒"
    );
    b.fail();
    assert_eq!(
        b.delay(),
        std::time::Duration::from_secs(2),
        "归位后重新从 2 秒翻起"
    );
}
