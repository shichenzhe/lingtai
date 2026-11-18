//! 写入门禁（M12-TB，spec §12.8-3）：`[governance] require_approval` ——
//! scope 前缀匹配列表，命中列表的**新写入**落 pending 进人工审核（防投毒
//! 模式的轻量实现）；缺省空列表 = 现状直通（零漂移铁则）。
//!
//! 收口裁决（R-M12-2）：门禁在**服务端写路径**收口——
//! - `POST /api/memories/upsert-by-source` 的**新 source 分支**（watch push
//!   的服务端落点）：命中 → pending（本门禁唯一改变落点状态的面——该
//!   路径现状直落 active，是唯一绕过审核队列的写入面）；未命中 → active
//!   （现状）。update 分支与 PATCH 同属"编辑既有"——版本链可回滚，不设门。
//! - REST save（`POST /api/memories`）与 MCP `mem_add`：经
//!   [`crate::AppState.mcp.backend`]（DirectBackend）**恒落 pending**
//!   （M1 起的审核队列语义，早于本门禁），命中与否都进人工审核——门禁
//!   对这两面天然满足，无行为变化（`api_roundtrip` 测试与冻结
//!   accept-m5 §1 锁定该现状）。
//! - UI 无新建表单（只有编辑/裁决/回滚，均为"编辑既有"面）。
//! - watch push 经 REST 上行（`lingtai watch` 只走
//!   `/api/memories/upsert-by-source`，见 CLI watch.rs），服务端收口自然
//!   覆盖——实现者已核实。
//! - **超管同受门**：门禁在身份/ACL 判定之后的写路径上，不区分角色
//!   （治理开关不分身份）；缺省空列表时所有写入与现状逐位一致。

use lingtai_core::backend::ScopeSel;

/// 写入门禁配置（`[governance]` 段，M12 新增，整段可缺省）。
#[derive(Debug, Clone, Default, PartialEq, serde::Deserialize)]
#[serde(default)]
pub struct GovernanceCfg {
    /// 要求审批的 scope 模式列表（前缀匹配语义与 M11 检索的 scope 尾星
    /// 一致：`team:*` 命中 `team:eng`；无尾星条目按精确等值）。缺省空 =
    /// 现状直通（所有写入保持各自路径的既有落点，零漂移）。
    pub require_approval: Vec<String>,
}

/// 编译后的门禁：解析好的 scope 选择器集。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GovernanceGate {
    selectors: Vec<ScopeSel>,
}

impl GovernanceGate {
    /// 从配置构建（serve 启动消费）：逐条按 M11 [`ScopeSel`] 语义解析，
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
    /// `starts_with`（与 M11 检索前缀同语义——无分隔符感知，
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
            };
            let msg = format!("{:#}", GovernanceGate::build(&cfg).unwrap_err());
            assert!(msg.contains("[governance]"), "{bad:?}: {msg}");
            assert!(msg.contains("require_approval"), "{bad:?}: {msg}");
        }
    }
}
