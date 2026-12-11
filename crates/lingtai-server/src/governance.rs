//! 写入门禁（spec §12.8-3）：`[governance] require_approval` ——
//! scope 前缀匹配列表，命中列表的**新写入**落 pending 进人工审核（防投毒
//! 模式的轻量实现）；缺省空列表 = 现状直通（零漂移铁则）。
//!
//! 收口裁决：门禁在**服务端写路径**收口——
//! - `POST /api/memories/upsert-by-source` 的**新 source 分支**（watch push
//!   的服务端落点）：命中 → pending（本门禁唯一改变落点状态的面——该
//!   路径现状直落 active，是唯一绕过审核队列的写入面）；未命中 → active
//!   （现状）。update 分支与 PATCH 同属"编辑既有"——版本链可回滚，不设门。
//! - REST save（`POST /api/memories`）与 MCP `memory_add`：经
//!   [`crate::AppState.mcp.backend`]（DirectBackend）**恒落 pending**
//!   （既有审核队列语义，早于本门禁），命中与否都进人工审核——门禁
//!   对这两面天然满足，无行为变化（`api_roundtrip` 测试与冻结
//!   accept-m5 §1 锁定该现状）。
//! - UI 无新建表单（只有编辑/裁决/回滚，均为"编辑既有"面）。
//! - watch push 经 REST 上行（`lingtai watch` 只走
//!   `/api/memories/upsert-by-source`，见 CLI watch.rs），服务端收口自然
//!   覆盖——实现者已核实。
//! - **超管同受门**：门禁在身份/ACL 判定之后的写路径上，不区分角色
//!   （治理开关不分身份）；缺省空列表时所有写入与现状逐位一致。

use lingtai_store::backend::ScopeSel;

/// 写入门禁配置（`[governance]` 段，整段可缺省）。
#[derive(Debug, Clone, Default, PartialEq, serde::Deserialize)]
#[serde(default)]
pub struct GovernanceCfg {
    /// 要求审批的 scope 模式列表（前缀匹配语义与检索的 scope 尾星
    /// 一致：`team:*` 命中 `team:eng`；无尾星条目按精确等值）。缺省空 =
    /// 现状直通（所有写入保持各自路径的既有落点，零漂移）。
    pub require_approval: Vec<String>,
    /// 用户写入面自动审：置信度阈值（缺省缺省 = **关**，恒 pending 零
    /// 漂移）。Some(x) 时 DirectBackend 注入 [`AutoReviewPolicy`]——
    /// REST save / MCP memory_add 落 pending 后 confidence ≥ x 自动批
    /// Active（procedural 恒豁免；版本链快照可回滚 + memories.approved
    /// 审计 reason=`auto:confidence≥x`）。
    pub auto_approve_min_confidence: Option<f64>,
    /// 矛盾预检 BM25 floor（配套旋钮，仅随 min_confidence 联动生效）：
    /// 同 scope top-1 分数 ≥ x → 留人审；None = 预检关。BM25 分数未归一，
    /// 经验校准靠 stats 自动批质量三键回流。
    pub auto_approve_conflict_floor: Option<f64>,
    /// 软失效全自动（M101 A5-1，缺省 false 零漂移）：true 时 decay 硬级
    /// 与 feedback 隔离跳过人审直接 Archived（merge/upgrade 全自动
    /// Archived 先例；否决落款/版本链/事件审计三重兜底不变）。
    pub auto_invalidate: bool,
    /// audit contradictory 自动失效置信门槛（M101 A5-2，缺省 None =
    /// 现行为零漂移：contradictory 全自动 Archived 如旧）。Some(θ) 时
    /// LLM 裁决 confidence < θ 的 contradictory 降级 unverifiable 进人审
    ///（M86 阈值模式镜像）。
    pub audit_auto_confidence: Option<f64>,
    /// 写入面原子化抽取主开关（M102 R4-D1，缺省 false 零漂移）：true 且
    /// `[llm.chat]` 在场时 DirectBackend 注入 [`lingtai_mcp::AddExtractor`]
    /// ——memory_add 长文本 LLM 拆 N 条原子事实（拆分非覆盖，全走
    /// pending/auto-approve 门；解析失败/事实 <2 条回退原文单条 fail-open）。
    pub extract_on_add: bool,
    /// 抽取触发下限（body 字符数；None = 200——短文本不值得一次 LLM 调用；
    /// Option 形态避免 usize serde 缺键落 0 的歧义）。
    pub extract_min_chars: Option<usize>,
    /// 单次抽取条目上限（None = 8；生效值钳 [1,32]——LLM 话痨防御）。
    pub extract_max_items: Option<usize>,
    /// 写入面置信度判定（缺省 **开** = None）：true 且 `[llm.chat]` 在场时
    /// DirectBackend 注入 [`lingtai_mcp::ConfidenceJudge`]——REST save /
    /// MCP memory_add 的置信度由模型判定（客户端自报的 `confidence` 恒不
    /// 采信；判定失败留待审不自动批）。无模型或显式 false：置信度取缺省
    /// 0.5。Option 形态避免 bool 缺键落 false 的歧义（extract_min_chars
    /// 同款）。
    pub judge_confidence: Option<bool>,
}

impl GovernanceCfg {
    /// 置信度判定开关的生效值：未配置 = 开。
    pub fn judge_confidence_enabled(&self) -> bool {
        self.judge_confidence.unwrap_or(true)
    }

    /// 抽取阈值投影（钳制单点）：min_chars 缺省 200、钳 ≥1；max_items
    /// 缺省 8、钳 [1,32]。
    pub fn extract_cfg(&self) -> lingtai_mcp::ExtractCfg {
        lingtai_mcp::ExtractCfg {
            min_chars: self.extract_min_chars.unwrap_or(200).max(1),
            max_items: self.extract_max_items.unwrap_or(8).clamp(1, 32),
        }
    }
}

/// 自动审策略构建（serve 接线单点）：`auto_approve_min_confidence` 是
/// 主开关——None（含 floor-only 形态）恒 None（关）；Some(min) 带 floor
/// 透传。
pub fn auto_review_policy(cfg: &GovernanceCfg) -> Option<lingtai_memory::AutoReviewPolicy> {
    cfg.auto_approve_min_confidence
        .map(|min| lingtai_memory::AutoReviewPolicy {
            min_confidence: min,
            conflict_floor: cfg.auto_approve_conflict_floor,
        })
}

/// 生效策略（装配单点消费）：显式配置优先；无鉴权形态（auth 链
/// 完全不挂——写=批=用）未配置时缺省注入 min=0.5（R-B15-2：恒
/// pending 纯审批税收窄为低置信闸，自报 <0.5 留审）；conflict_floor
/// 缺省不注入。有鉴权形态缺省恒 None（现状零漂移）。
pub fn effective_auto_review_policy(
    cfg: &GovernanceCfg,
    auth_enabled: bool,
) -> Option<lingtai_memory::AutoReviewPolicy> {
    auto_review_policy(cfg).or((!auth_enabled).then_some(lingtai_memory::AutoReviewPolicy {
        min_confidence: 0.5,
        conflict_floor: None,
    }))
}

/// 编译后的门禁：解析好的 scope 选择器集。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GovernanceGate {
    selectors: Vec<ScopeSel>,
}

impl GovernanceGate {
    /// 从配置构建（serve 启动消费）：逐条按 [`ScopeSel`] 语义解析，
    /// 配置错误（空条目/纯星 `*` = 空前缀匹配一切）启动明确报错，不静默
    /// （铁则：配置错误不得静默）。
    pub fn build(cfg: &GovernanceCfg) -> anyhow::Result<Self> {
        let mut selectors = Vec::with_capacity(cfg.require_approval.len());
        for raw in &cfg.require_approval {
            if raw.trim().is_empty() {
                anyhow::bail!(
                    "[governance] require_approval 条目为空串：空条目不匹配任何 scope，\
                     属配置残留——请移除或改为有效模式（如 \"team:*\"）"
                );
            }
            let sel = ScopeSel::parse(raw).map_err(|e| {
                anyhow::anyhow!(
                    "[governance] require_approval 条目 {raw:?} 非法：{e}\
                     （前缀匹配语义与检索 scope 尾星一致——`team:*` 命中 `team:eng`；\
                     纯星匹配一切，与空列表语义冲突，请改为显式模式）"
                )
            })?;
            selectors.push(sel);
        }
        Ok(Self { selectors })
    }

    /// 该 scope 的写入是否要求审批（任一模式命中即门）：前缀条目按
    /// `starts_with`（与检索前缀同语义——无分隔符感知，
    /// `team:*` 同样命中 `team:engops`），精确条目按等值。空门恒 false。
    pub fn requires_approval(&self, scope: &str) -> bool {
        self.selectors.iter().any(|sel| sel.matches(scope))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 解析走完整 [`crate::ServeConfig`]（与运行时同路径——直接反序列化
    /// GovernanceCfg 会把 `[governance]` 表当未知键静默吞掉）。
    fn parse_cfg(toml: &str) -> GovernanceCfg {
        toml::from_str::<crate::ServeConfig>(toml)
            .unwrap()
            .governance
    }

    /// 段缺失/空段 = 空列表（现状直通，零漂移）；显式列表完整解析。
    #[test]
    fn config_governance_defaults_and_parses() {
        assert_eq!(
            GovernanceCfg::default().require_approval,
            Vec::<String>::new()
        );
        assert_eq!(parse_cfg("").require_approval, Vec::<String>::new());
        assert_eq!(
            parse_cfg("[governance]\n").require_approval,
            Vec::<String>::new()
        );
        let cfg = parse_cfg("[governance]\nrequire_approval = [\"team:*\"]\n");
        assert_eq!(cfg.require_approval, vec!["team:*".to_string()]);
        let cfg =
            parse_cfg("[governance]\nrequire_approval = [\"team:eng\", \"personal:alice\"]\n");
        assert_eq!(
            cfg.require_approval,
            vec!["team:eng".to_string(), "personal:alice".to_string()]
        );
    }

    /// 匹配语义（R-M12-2：与 M11 scope 前缀一致）：`team:*` 命中
    /// `team:eng` 与 `team:engops`（无分隔符感知）；无尾星按精确等值；
    /// 空门恒 false；多模式任一命中即门。
    #[test]
    fn gate_matches_prefix_and_exact_semantics() {
        let gate = GovernanceGate::build(&parse_cfg(
            "[governance]\nrequire_approval = [\"team:*\"]\n",
        ))
        .unwrap();
        assert!(gate.requires_approval("team:eng"));
        assert!(gate.requires_approval("team:eng:be"));
        assert!(
            gate.requires_approval("team:engops"),
            "无分隔符感知（M11 同语义）"
        );
        assert!(gate.requires_approval("team:"));
        assert!(!gate.requires_approval("personal:hjx"));
        assert!(!gate.requires_approval("team"));

        let gate = GovernanceGate::build(&parse_cfg(
            "[governance]\nrequire_approval = [\"team:eng\"]\n",
        ))
        .unwrap();
        assert!(gate.requires_approval("team:eng"));
        assert!(!gate.requires_approval("team:eng:be"), "无尾星 = 精确等值");
        assert!(!gate.requires_approval("team:engops"));

        // 多模式并集
        let gate = GovernanceGate::build(&parse_cfg(
            "[governance]\nrequire_approval = [\"team:eng*\", \"personal:alice\"]\n",
        ))
        .unwrap();
        assert!(gate.requires_approval("team:engops"));
        assert!(gate.requires_approval("personal:alice"));
        assert!(!gate.requires_approval("personal:bob"));

        // 空门（缺省）恒 false
        let gate = GovernanceGate::build(&GovernanceCfg::default()).unwrap();
        assert!(!gate.requires_approval("team:eng"));
        assert!(!gate.requires_approval("personal:hjx"));
    }

    /// 配置错误启动明确报错（铁则：不静默）：空串条目、纯星 `*`（空前缀
    /// 匹配一切——与空列表语义冲突）。
    #[test]
    fn gate_build_rejects_bad_entries() {
        for bad in ["", "   ", "*"] {
            let cfg = GovernanceCfg {
                require_approval: vec![bad.to_string()],
                ..Default::default()
            };
            let msg = format!("{:#}", GovernanceGate::build(&cfg).unwrap_err());
            assert!(msg.contains("[governance]"), "{bad:?}: {msg}");
            assert!(msg.contains("require_approval"), "{bad:?}: {msg}");
        }
    }

    // ---- 用户写入面自动审（governance auto_approve）配置面 ----

    /// 两键解析（与运行时同路径 ServeConfig；缺省 None = 关零漂移）。
    #[test]
    fn governance_auto_approve_keys_parse() {
        assert_eq!(
            parse_cfg("[governance]\n").auto_approve_min_confidence,
            None
        );
        let cfg = parse_cfg(
            "[governance]\nauto_approve_min_confidence = 0.8\nauto_approve_conflict_floor = 1.5\n",
        );
        assert_eq!(cfg.auto_approve_min_confidence, Some(0.8));
        assert_eq!(cfg.auto_approve_conflict_floor, Some(1.5));
    }

    // ---- 写入面原子化抽取（M102 R4-D1）配置面 ----

    /// 三键解析与缺省：全缺省 = 关 + None 两阈值（零漂移）；显式值
    /// 透传；extract_cfg 钳制投影（min ≥1 / max [1,32]）。
    #[test]
    fn governance_extract_keys_parse_and_project() {
        let d = parse_cfg("[governance]\n");
        assert!(!d.extract_on_add, "缺省关");
        let ec = d.extract_cfg();
        assert_eq!(ec.min_chars, 200, "None → 200");
        assert_eq!(ec.max_items, 8, "None → 8");
        let cfg = parse_cfg(
            "[governance]\nextract_on_add = true\nextract_min_chars = 50\nextract_max_items = 12\n",
        );
        assert!(cfg.extract_on_add);
        let ec = cfg.extract_cfg();
        assert_eq!(ec.min_chars, 50);
        assert_eq!(ec.max_items, 12);
    }

    /// 写入面置信度判定开关：缺省开（未配置 = 开，需 `[llm.chat]` 在场
    /// 才真正生效）；显式 false 关（回到只取缺省分）。
    #[test]
    fn governance_judge_confidence_defaults_on() {
        let d = parse_cfg("[governance]\n");
        assert!(d.judge_confidence_enabled(), "缺省开");
        let off = parse_cfg("[governance]\njudge_confidence = false\n");
        assert!(!off.judge_confidence_enabled(), "显式 false 关");
    }

    /// 钳制边界：min_chars 0 → 1；max_items 越界钳 [1,32]（话痨防御）。
    #[test]
    fn governance_extract_cfg_clamps() {
        let cfg = parse_cfg("[governance]\nextract_min_chars = 0\nextract_max_items = 99\n");
        let ec = cfg.extract_cfg();
        assert_eq!(ec.min_chars, 1);
        assert_eq!(ec.max_items, 32);
        let cfg = parse_cfg("[governance]\nextract_max_items = 0\n");
        assert_eq!(cfg.extract_cfg().max_items, 1);
    }

    /// 策略构建：min 是主开关（None → None；floor-only 不开门）；
    /// Some(min) 带 floor 透传。
    #[test]
    fn auto_review_policy_builds_only_with_min_confidence() {
        assert_eq!(auto_review_policy(&GovernanceCfg::default()), None);
        let floor_only = GovernanceCfg {
            auto_approve_conflict_floor: Some(1.5),
            ..Default::default()
        };
        assert_eq!(auto_review_policy(&floor_only), None, "floor-only 不开门");
        let both = GovernanceCfg {
            auto_approve_min_confidence: Some(0.8),
            auto_approve_conflict_floor: Some(1.5),
            ..Default::default()
        };
        assert_eq!(
            auto_review_policy(&both),
            Some(lingtai_memory::AutoReviewPolicy {
                min_confidence: 0.8,
                conflict_floor: Some(1.5),
            })
        );
    }

    /// 生效策略三态（R-B15-2）：无鉴权形态缺省注入 min=0.5（写=批=用，
    /// 恒 pending 纯审批税）；显式配置优先；有鉴权形态缺省不变（None）。
    #[test]
    fn effective_auto_review_policy_three_forms() {
        assert_eq!(
            effective_auto_review_policy(&GovernanceCfg::default(), false),
            Some(lingtai_memory::AutoReviewPolicy {
                min_confidence: 0.5,
                conflict_floor: None,
            }),
            "无鉴权 + 未配置 → 缺省自动批 0.5"
        );
        let explicit = GovernanceCfg {
            auto_approve_min_confidence: Some(0.9),
            auto_approve_conflict_floor: Some(1.5),
            ..Default::default()
        };
        assert_eq!(
            effective_auto_review_policy(&explicit, false),
            Some(lingtai_memory::AutoReviewPolicy {
                min_confidence: 0.9,
                conflict_floor: Some(1.5),
            }),
            "无鉴权 + 显式配置 → 显式值优先（floor 一并透传）"
        );
        assert_eq!(
            effective_auto_review_policy(&GovernanceCfg::default(), true),
            None,
            "有鉴权 + 未配置 → None（现状零漂移）"
        );
    }
}
