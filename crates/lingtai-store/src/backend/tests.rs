//! backend 契约纯函数单测（原 backend.rs 内嵌 mod tests 整块迁入；保 mod 包装为行字节恒等）。
#![allow(clippy::module_inception)]

use super::*;

#[cfg(test)]
mod tests {
    use super::*;

    /// retention_days 巨值不 panic：chrono 直减
    /// 越界（≳95M 天）曾 panic 且调度任务静默死；checked 回退 epoch 后
    /// cutoff = 1970——现实库无 `at < 1970` 行 → 恒零候选（保留期视为
    /// 无穷不清）。正常量级路径同测锁定（30 天 = 减法正确性）。
    #[test]
    fn retention_cutoff_huge_days_no_panic() {
        let now = "2026-11-28T00:00:00Z";
        let huge = retention_cutoff(now, u32::MAX).expect("巨值不 panic");
        assert_eq!(
            huge, "1970-01-01T00:00:00.000000000Z",
            "越界回退 epoch（语义 = 无候选）"
        );
        let normal = retention_cutoff(now, 30).expect("正常量级");
        assert_eq!(normal, "2026-10-29T00:00:00.000000000Z", "30 天减法正确");
    }

    // ---- 无向边 canonical 存储序 ----

    /// 字典序小者恒 src（与参数序无关——写入侧与查询侧共用防双向重复）；
    /// 相等如实返回（自环由 [`ensure_edge_input`] 在写入面拒绝）；比较
    /// 为 UTF-8 字节序（ULID 恒 ASCII，`01A` < `01z`）。存储层双后端
    /// 等价由 pg.rs dual_tests 的 edges 用例锁定。
    #[test]
    fn canonical_edge_orders_lexicographically() {
        let (s, d) = canonical_edge("01b", "01a");
        assert_eq!((s.as_str(), d.as_str()), ("01a", "01b"), "字典序小者为 src");
        let (s, d) = canonical_edge("01a", "01b");
        assert_eq!(
            (s.as_str(), d.as_str()),
            ("01a", "01b"),
            "参数序不影响 canonical 序（无向语义）"
        );
        // 相等：纯函数如实返回（幂等）；自环拒绝在 replace_edges 写入面
        let (s, d) = canonical_edge("01a", "01a");
        assert_eq!((s.as_str(), d.as_str()), ("01a", "01a"));
        // 字节序：大写 ASCII < 小写（非 locale 宽容比较）
        let (s, _) = canonical_edge("01z", "01A");
        assert_eq!(s, "01A", "比较须逐字节（大写 < 小写）");
        // 多字节按 UTF-8 字节序（与两后端 TEXT/BINARY 列序同口径）
        let (s, _) = canonical_edge("记忆乙", "记忆甲");
        assert_eq!(s, "记忆乙", "UTF-8 字节序（乙 < 甲）");
        // 返回 owned（防调用方误持借用跨 await）
        let pair = canonical_edge("01a", "01b");
        assert_eq!(pair, ("01a".to_string(), "01b".to_string()));
    }

    /// 写入入参域校验：weight 越界（0 / 负 / >1）拒绝且文案含两端 id
    /// 与 (0,1] 口径；边界值 1.0 与极小正数放行；自环拒绝；批内重复
    /// dst 拒绝（双后端 DAO 开头的共用守卫，行为由 dual_tests 间接锁定）。
    #[test]
    fn ensure_edge_input_validates_weight_selfloop_dup() {
        let ne = |dst: &str, w: f64| NewEdge {
            dst_id: dst.into(),
            weight: w,
            reason: "rule:knn".into(),
        };
        // 合法批：边界 1.0 与极小正数
        assert!(ensure_edge_input("01a", &[ne("01b", 1.0), ne("01c", 0.000_1)]).is_ok());
        assert!(
            ensure_edge_input("01a", &[]).is_ok(),
            "空批合法（全换空集）"
        );
        // weight 越界：0 / 负 / >1，文案含「(0,1]」与两端 id
        for bad in [0.0, -0.5, 1.5, f64::NAN] {
            let err = ensure_edge_input("01a", &[ne("01b", bad)]).unwrap_err();
            assert!(
                matches!(err, CoreError::Invalid(_)),
                "{bad:?} 应 Invalid：{err:?}"
            );
            let msg = err.to_string();
            assert!(msg.contains("(0,1]"), "文案含统一口径：{msg}");
            assert!(msg.contains("01b"), "文案含 dst 端点：{msg}");
        }
        // 自环拒绝
        let err = ensure_edge_input("01a", &[ne("01a", 0.5)]).unwrap_err();
        assert!(err.to_string().contains("self-loop"), "{err}");
        // 批内重复 dst 拒绝
        let err = ensure_edge_input("01a", &[ne("01b", 0.5), ne("01b", 0.6)]).unwrap_err();
        assert!(err.to_string().contains("重复"), "{err}");
    }

    /// hops 域校验：1/2 放行，0/3/99 明确报错（文案含须为 1..=2 与
    /// 钳制依据——dual_tests 的 edges_for 用例经 DAO 间接锁定
    /// 本守卫在两后端同触发）。
    #[test]
    fn ensure_edge_hops_bounds() {
        assert!(ensure_edge_hops(1).is_ok());
        assert!(ensure_edge_hops(2).is_ok());
        for bad in [0, 3, 99] {
            let err = ensure_edge_hops(bad).unwrap_err();
            assert!(
                matches!(err, CoreError::Invalid(_)),
                "{bad} 应 Invalid：{err:?}"
            );
            let msg = err.to_string();
            assert!(msg.contains("1..=2"), "文案含 hops 域：{msg}");
            assert!(msg.contains(&bad.to_string()), "文案含实际值 {bad}：{msg}");
        }
    }

    /// scope 一致性校验（租户口径）：两端同 scope 放行；不一致拒绝且
    /// 文案含**两端 scope 值**；任一端点缺失（悬空边）拒绝。
    #[test]
    fn ensure_edge_scopes_rejects_cross_scope_and_dangling() {
        let mut scopes = std::collections::HashMap::new();
        scopes.insert("01a".to_string(), "personal:hjx".to_string());
        scopes.insert("01b".to_string(), "personal:hjx".to_string());
        scopes.insert("01t".to_string(), "team:eng".to_string());
        let lookup = |id: &str| scopes.get(id).cloned();
        let ne = |dst: &str| NewEdge {
            dst_id: dst.into(),
            weight: 0.5,
            reason: String::new(),
        };
        assert!(ensure_edge_scopes("01a", &[ne("01b")], lookup).is_ok());
        // 跨 scope：文案含两端 scope（租户口径）
        let err = ensure_edge_scopes("01a", &[ne("01t")], lookup).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("personal:hjx") && msg.contains("team:eng"),
            "{msg}"
        );
        assert!(msg.contains("跨 scope"), "{msg}");
        // 悬空端点：src 缺失 / dst 缺失均拒绝
        let err = ensure_edge_scopes("01nope", &[ne("01b")], lookup).unwrap_err();
        assert!(err.to_string().contains("不存在"), "{err}");
        let err = ensure_edge_scopes("01a", &[ne("01nope")], lookup).unwrap_err();
        assert!(err.to_string().contains("不存在"), "{err}");
    }

    // ---- 实体图谱：规范化与校验纯函数 ----

    /// 规范化 = 大小写折叠（Unicode `to_lowercase`）：ASCII 折叠、带音符
    /// 折叠、CJK 恒等；**不触空白**（trim/空白折叠递延——归一起步口径）；入参不可变（新分配返回）。双后端 DAO 行为等价由
    /// pg.rs dual_tests 的 entity 用例锁定（写入/查询共用本源）。
    #[test]
    fn normalize_entity_name_folds_case_only() {
        assert_eq!(normalize_entity_name("PostgreSQL"), "postgresql");
        assert_eq!(normalize_entity_name("ALICE"), "alice");
        assert_eq!(normalize_entity_name("Alice"), "alice");
        assert_eq!(normalize_entity_name("Café"), "café", "带音符折叠");
        assert_eq!(
            normalize_entity_name("张三"),
            "张三",
            "CJK 恒等（无大小写）"
        );
        // 只折叠不改空白：前后空白保留（归一面递延，空白形态是不同名）
        assert_eq!(normalize_entity_name(" spaced "), " spaced ");
        assert_eq!(normalize_entity_name(""), "");
    }

    /// ensure_entity_input / ensure_scope_input 域：空白名（含纯空白——
    /// 折叠不动空白）与空白 scope 拒绝；合法（含 CJK/带空白名）放行。
    #[test]
    fn ensure_entity_and_scope_input_domain() {
        assert!(ensure_entity_input("postgresql", "personal:hjx").is_ok());
        assert!(ensure_entity_input("张三", "team:eng").is_ok());
        assert!(ensure_entity_input(" spaced ", "personal:hjx").is_ok());
        for bad_name in ["", "  ", "\t"] {
            let err = ensure_entity_input(bad_name, "personal:hjx").unwrap_err();
            assert!(
                matches!(err, CoreError::Invalid(_)),
                "{bad_name:?} 应 Invalid：{err:?}"
            );
            assert!(
                err.to_string().contains("entity name"),
                "文案点名 entity name：{err}"
            );
        }
        for bad_scope in ["", "  "] {
            let err = ensure_entity_input("x", bad_scope).unwrap_err();
            assert!(
                matches!(err, CoreError::Invalid(_)),
                "{bad_scope:?} 应 Invalid：{err:?}"
            );
            assert!(err.to_string().contains("scope"), "文案点名 scope：{err}");
        }
        // 读面共用同源：空白 scope 同口径拒绝
        assert!(ensure_scope_input("personal:hjx").is_ok());
        assert!(ensure_scope_input(" ").is_err());
    }

    /// ensure_relation_input 域：自环拒绝（文案 self-loop）；空/纯空白
    /// predicate 拒绝（文案 predicate）；合法（两端不同 + 非空谓词）放行。
    #[test]
    fn ensure_relation_input_domain() {
        assert!(ensure_relation_input("01a", "01b", "负责").is_ok());
        assert!(ensure_relation_input("01a", "01b", "  works on  ").is_ok());
        let err = ensure_relation_input("01a", "01a", "负责").unwrap_err();
        assert!(matches!(err, CoreError::Invalid(_)), "{err:?}");
        assert!(err.to_string().contains("self-loop"), "{err}");
        for bad_pred in ["", "  "] {
            let err = ensure_relation_input("01a", "01b", bad_pred).unwrap_err();
            assert!(
                matches!(err, CoreError::Invalid(_)),
                "{bad_pred:?} 应 Invalid：{err:?}"
            );
            assert!(
                err.to_string().contains("predicate"),
                "文案点名 predicate：{err}"
            );
        }
    }

    /// 三方 scope 校验全矩阵：两端实体 + 溯源记忆同 scope
    /// 放行；任一实体缺失 → 不存在；任一实体跨 scope → 拒绝且文案含
    /// 两侧 scope；溯源缺失/跨 scope 同口径（文案点名溯源）。
    #[test]
    fn ensure_relation_scopes_matrix() {
        let mut entities = std::collections::HashMap::new();
        entities.insert("e1".to_string(), "personal:hjx".to_string());
        entities.insert("e2".to_string(), "personal:hjx".to_string());
        entities.insert("e9".to_string(), "team:eng".to_string());
        let entity_scope = |id: &str| entities.get(id).cloned();
        let mut memories = std::collections::HashMap::new();
        memories.insert("m1".to_string(), "personal:hjx".to_string());
        memories.insert("m9".to_string(), "team:eng".to_string());
        let memory_scope = |id: &str| memories.get(id).cloned();

        // 合法：三方同 scope
        assert!(
            ensure_relation_scopes("e1", "e2", "m1", "personal:hjx", entity_scope, memory_scope)
                .is_ok()
        );
        // 悬空端点：src / dst 缺失
        for (src, dst) in [("nope", "e2"), ("e1", "nope")] {
            let err =
                ensure_relation_scopes(src, dst, "m1", "personal:hjx", entity_scope, memory_scope)
                    .unwrap_err();
            assert!(matches!(err, CoreError::Invalid(_)), "{err:?}");
            assert!(err.to_string().contains("不存在"), "{err}");
        }
        // 跨 scope 端点：文案含两侧 scope（租户口径）
        for (src, dst) in [("e1", "e9"), ("e9", "e1")] {
            let err =
                ensure_relation_scopes(src, dst, "m1", "personal:hjx", entity_scope, memory_scope)
                    .unwrap_err();
            let msg = err.to_string();
            assert!(msg.contains("跨 scope"), "{msg}");
            assert!(
                msg.contains("personal:hjx") && msg.contains("team:eng"),
                "文案含两侧 scope：{msg}"
            );
        }
        // 溯源缺失
        let err = ensure_relation_scopes(
            "e1",
            "e2",
            "nope",
            "personal:hjx",
            entity_scope,
            memory_scope,
        )
        .unwrap_err();
        assert!(err.to_string().contains("不存在"), "{err}");
        // 溯源跨 scope：文案点名溯源 + 两侧 scope
        let err =
            ensure_relation_scopes("e1", "e2", "m9", "personal:hjx", entity_scope, memory_scope)
                .unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("溯源"), "文案点名溯源面：{msg}");
        assert!(
            msg.contains("personal:hjx") && msg.contains("team:eng"),
            "文案含两侧 scope：{msg}"
        );
    }

    // ---- 替换三态纯字节判定 ----

    /// 判定矩阵：等值 = Unchanged（同串也是前缀，等值优先）；恰含前缀 =
    /// Growth；差一字节/收缩/中插/分叉 = Rewrite。双后端行为等价由
    /// upsert_transcript_tristate_timed 参数化测试锁定（sqlite.rs / pg.rs）。
    #[test]
    fn replace_kind_classify_byte_exact() {
        // 逐字节相同 → Unchanged
        assert_eq!(ReplaceKind::classify("abc", "abc"), ReplaceKind::Unchanged);
        assert_eq!(ReplaceKind::classify("", ""), ReplaceKind::Unchanged);
        assert_eq!(
            ReplaceKind::classify("会话", "会话"),
            ReplaceKind::Unchanged
        );
        // new 恰以 old 为前缀 → Growth（续写；空旧串是新串前缀同理）
        assert_eq!(ReplaceKind::classify("abc", "abcdef"), ReplaceKind::Growth);
        assert_eq!(ReplaceKind::classify("", "x"), ReplaceKind::Growth);
        assert_eq!(
            ReplaceKind::classify("会话", "会话续写"),
            ReplaceKind::Growth
        );
        // 其余一切 → Rewrite：差一字节
        assert_eq!(
            ReplaceKind::classify("abcdef", "abcdeX"),
            ReplaceKind::Rewrite
        );
        // 收缩（回退）：old 不再是 new 的前缀
        assert_eq!(ReplaceKind::classify("abcdef", "abc"), ReplaceKind::Rewrite);
        // 中插（前缀关系断裂）
        assert_eq!(
            ReplaceKind::classify("abcdef", "abcXdef"),
            ReplaceKind::Rewrite
        );
        // 多字节字符集下同口径（字节前缀 = 字符前缀）
        assert_eq!(
            ReplaceKind::classify("会话甲", "会话乙"),
            ReplaceKind::Rewrite
        );
        // 大小写敏感（逐字节，非 ASCII 大小写宽容）
        assert_eq!(ReplaceKind::classify("Abc", "abc"), ReplaceKind::Rewrite);
    }

    /// 尾星 → 前缀；纯星/空前缀 → Invalid；无星 → 精确。
    /// matches 与三面（SQL substr / 索引 / knn）同语义（双后端参数化
    /// 测试在 pg.rs 锁定 SQL 面）。
    #[test]
    fn scope_sel_parse_and_matches() {
        assert_eq!(
            ScopeSel::parse("team:eng").unwrap(),
            ScopeSel::Exact("team:eng".into())
        );
        assert_eq!(
            ScopeSel::parse("team:eng*").unwrap(),
            ScopeSel::Prefix("team:eng".into())
        );
        // 纯星（空前缀）→ Invalid（匹配一切 = 越权面，400）；空串无尾星
        // → Exact("")（REST 的空参数 400 由端点既有守卫承担，语义源不重叠）
        let err = ScopeSel::parse("*").unwrap_err();
        assert!(matches!(err, CoreError::Invalid(_)), "{err:?}");
        assert_eq!(ScopeSel::parse("").unwrap(), ScopeSel::Exact("".into()));
        // None 直通
        assert_eq!(ScopeSel::parse_opt(None).unwrap(), None);

        // matches：前缀命中子树；逐字符前缀（无分隔符感知）——
        // `team:engops` 同样以 `team:eng` 起头，命中是 substr 语义的本义
        // （SQL substr 版同口径；需要按段过滤时用 `team:eng:*`）
        let p = ScopeSel::parse("team:eng*").unwrap();
        assert!(p.matches("team:eng"));
        assert!(p.matches("team:eng:be"));
        assert!(p.matches("team:engops"));
        assert!(!p.matches("team:ops"));
        let seg = ScopeSel::parse("team:eng:*").unwrap();
        assert!(!seg.matches("team:eng"), "带冒号前缀不含裸父名");
        assert!(seg.matches("team:eng:be"));
        let e = ScopeSel::parse("team:eng").unwrap();
        assert!(e.matches("team:eng"));
        assert!(!e.matches("team:eng:be"));

        // 逐字节（非 LIKE 大小写宽容）：大小写不同不命中
        let mixed = ScopeSel::parse("Team:Eng*").unwrap();
        assert!(!mixed.matches("team:eng"), "前缀比较须逐字节");

        // 字符窗宽（SQL substr 参数）：多字节前缀按字符数
        assert_eq!(ScopeSel::prefix_window_chars("team:eng"), 8);
        assert_eq!(ScopeSel::prefix_window_chars("团队:工程"), 5);
    }

    fn row(scope: &str, user: &str, role: Role) -> AclRow {
        AclRow {
            scope: scope.into(),
            user: user.into(),
            role,
        }
    }

    /// 内存可见谓词全矩阵：(非 personal) ∪
    /// (personal:<me>) ∪ (显式行)；SQL 版一致性由双后端参数化测试锁定。
    #[test]
    fn scope_view_is_visible_matrix() {
        let view = ScopeView::new(
            "bob",
            vec![
                row("personal:alice", "bob", Role::Reader),
                row("team:eng", "carol", Role::Writer),
            ],
            Vec::new(),
            Vec::new(),
        );
        // 非 personal 前缀（team/global/裸名/近似前缀）→ 可见
        for scope in ["team:eng", "global:x", "anything", "personality:x"] {
            assert!(view.is_visible(scope), "{scope} 非 personal 前缀应可见");
        }
        // 本人 personal → 可见；他人 personal 无行 → 不可见
        assert!(view.is_visible("personal:bob"));
        assert!(
            !view.is_visible("personal:carol"),
            "无行他人 personal 不可见"
        );
        // 显式行覆盖默认（personal 可分享，行>默认）：
        // (personal:alice, bob) 命中 → 可见
        assert!(
            view.is_visible("personal:alice"),
            "显式行覆盖 personal 默认私有"
        );
        // 行只对 (scope, user) 精确命中生效：他人行不授权我
        let others_row = ScopeView::new(
            "bob",
            vec![row("personal:carol", "alice", Role::Admin)],
            Vec::new(),
            Vec::new(),
        );
        assert!(!others_row.is_visible("personal:carol"), "他人行不授权我");
        // 前缀边界：personal: 后为空 ≠ personal:bob
        assert!(
            !view.is_visible("personal:"),
            "空 user 的 personal 不等于 personal:bob"
        );
        // 项目打标——三段子 scope personal:<owner>:<project>
        // 归首段 owner：本人子树可见、他人子树无行不可见（两段语义沿首段
        // 自然保持）
        assert!(
            view.is_visible("personal:bob:lingtai"),
            "本人项目子 scope 可见（首段 == 本人）"
        );
        assert!(
            !view.is_visible("personal:carol:lingtai"),
            "他人项目子 scope 无行不可见"
        );
        // 前缀边界不放宽：personal:bob2 不是 personal:bob 的子 scope
        assert!(
            !view.is_visible("personal:bob2"),
            "personal:bob2 ≠ personal:bob（子段须以 : 分隔）"
        );
    }

    // ---- created_at 时间区间 ----

    /// 解析与归一：`+08:00` 与 `Z` 的同一时刻归一为同一字符串（跨时区
    /// 等价的语义源）；无时区/垃圾串/空串 → Invalid（REST 400 语义源）；
    /// 两界均缺 → None（调用方零漂移）。
    #[test]
    fn time_range_parse_normalizes_and_validates() {
        // Z 形与 +08:00 形同一时刻 → 同一归一串（定宽 UTC 形态）
        let z = TimeRange::parse_opt(Some("2026-11-18T00:00:00Z"), None)
            .unwrap()
            .unwrap();
        let cst = TimeRange::parse_opt(Some("2026-11-18T08:00:00+08:00"), None)
            .unwrap()
            .unwrap();
        assert_eq!(z, cst, "+08:00 与 Z 同一时刻须归一为同一区间");
        assert_eq!(
            z.since.as_deref(),
            Some("2026-11-18T00:00:00.000000000Z"),
            "归一到纳秒 9 位定宽 + Z（字典序 = 时间序的根基）"
        );
        // 小数位宽度归一：不足 9 位补零
        let frac = TimeRange::parse_opt(Some("2026-11-18T00:00:00.5Z"), None)
            .unwrap()
            .unwrap();
        assert_eq!(
            frac.since.as_deref(),
            Some("2026-11-18T00:00:00.500000000Z")
        );
        // 负偏移换算：-05:00 的 19:00 = 次日 00:00Z
        let neg = TimeRange::parse_opt(Some("2026-11-18T19:00:00-05:00"), None)
            .unwrap()
            .unwrap();
        assert_eq!(neg.since.as_deref(), Some("2026-11-19T00:00:00.000000000Z"));
        // until 单独在场；两界均在
        let both = TimeRange::parse_opt(Some("2026-11-18T00:00:00Z"), Some("2026-11-19T00:00:00Z"))
            .unwrap()
            .unwrap();
        assert_eq!(
            both.until.as_deref(),
            Some("2026-11-19T00:00:00.000000000Z")
        );

        // 均缺 → None；空串/纯空白/无时区/垃圾/非法月 → Invalid
        assert!(TimeRange::parse_opt(None, None).unwrap().is_none());
        for bad in [
            "",
            "  ",
            "2026-11-18T00:00:00",
            "2026-11-18",
            "garbage",
            "2026-13-01T00:00:00Z",
        ] {
            let err = TimeRange::parse_opt(Some(bad), None).unwrap_err();
            assert!(
                matches!(err, CoreError::Invalid(_)),
                "{bad:?} 应为 Invalid：{err:?}"
            );
        }
        // until 侧同口径
        let err = TimeRange::parse_opt(None, Some("nope")).unwrap_err();
        assert!(matches!(err, CoreError::Invalid(_)), "{err:?}");
    }

    // ---- 改写产物时间构造器 ----

    /// 改写次行两段 → TimeRange：合法双界归一 UTC 定宽（带时区偏移
    /// 输入）、单界×2、两界皆缺 → None、倒挂 → None（不可信弃用）、
    /// 非法 RFC3339/缺时区 → None（normalize_bound 同口径）、等界合法。
    /// 注：归一期望值以 `normalize_bound` 实际输出为准（纳秒恒 9 位
    /// 定宽 + `Z`，与既有 `time_range_parse_normalizes_and_validates`
    /// 同款形态）。
    #[test]
    fn time_range_from_rewrite_pair_matrix() {
        use super::TimeRange;
        // 合法双界：归一 UTC 定宽（带时区偏移输入）
        let r = TimeRange::from_rewrite_pair(
            Some("2026-11-16T00:00:00+08:00"),
            Some("2026-11-23T00:00:00+08:00"),
        )
        .unwrap();
        assert_eq!(r.since.as_deref(), Some("2026-11-15T16:00:00.000000000Z"));
        assert_eq!(r.until.as_deref(), Some("2026-11-22T16:00:00.000000000Z"));
        // 单界×2：空段/缺席段 → None 界
        let r = TimeRange::from_rewrite_pair(None, Some("2026-11-23T00:00:00Z")).unwrap();
        assert_eq!(r.since, None);
        let r = TimeRange::from_rewrite_pair(Some("2026-11-16T00:00:00Z"), None).unwrap();
        assert_eq!(r.until, None);
        // 两界皆 None → None（恒真区间无意义）
        assert!(TimeRange::from_rewrite_pair(None, None).is_none());
        // 倒挂 → None（不可信弃用）
        assert!(
            TimeRange::from_rewrite_pair(
                Some("2026-11-23T00:00:00Z"),
                Some("2026-11-16T00:00:00Z")
            )
            .is_none()
        );
        // 非法 RFC3339 / 缺时区 → None（normalize_bound 同口径）
        assert!(TimeRange::from_rewrite_pair(Some("not-a-time"), None).is_none());
        assert!(TimeRange::from_rewrite_pair(Some("2026-11-16T00:00:00"), None).is_none());
        // 等界合法（闭区间 since==until）
        assert!(
            TimeRange::from_rewrite_pair(
                Some("2026-11-16T00:00:00Z"),
                Some("2026-11-16T00:00:00Z")
            )
            .is_some()
        );
    }

    /// contains_created：闭区间（两端 = 界值恰好命中）、界外剔除；
    /// DateTime 绑定形态（PG 用）与字符串界同一时刻。
    #[test]
    fn time_range_contains_closed_interval() {
        // 上界用 +08:00 形态（12:00+08:00 = 04:00Z）：同区间跨时区表达
        let r = TimeRange::parse_opt(
            Some("2026-11-18T00:00:00Z"),
            Some("2026-11-18T12:00:00+08:00"),
        )
        .unwrap()
        .unwrap();
        // 闭区间：两端恰好命中
        assert!(r.contains_created("2026-11-18T00:00:00.000000000Z"));
        assert!(r.contains_created("2026-11-18T04:00:00.000000000Z"));
        assert!(r.contains_created("2026-11-18T02:30:00.123456789Z"));
        assert!(!r.contains_created("2026-11-17T23:59:59.999999999Z"));
        assert!(!r.contains_created("2026-11-18T04:00:00.000000001Z"));
        // 空区间恒真（防御形态；parse_opt 折叠后 Some 自带至少一界）
        assert!(TimeRange::default().contains_created("1970-01-01T00:00:00.000000000Z"));
        // PG 绑定形态：归一串 ↔ DateTime 同一时刻
        assert_eq!(
            r.since_dt()
                .unwrap()
                .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
            "2026-11-18T00:00:00.000000000Z"
        );
        assert_eq!(
            r.until_dt()
                .unwrap()
                .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
            "2026-11-18T04:00:00.000000000Z"
        );
        // 单界形态：另一界不设限
        let only_since = TimeRange::parse_opt(Some("2026-11-18T00:00:00Z"), None)
            .unwrap()
            .unwrap();
        assert!(only_since.contains_created("2999-01-01T00:00:00.000000000Z"));
        assert!(only_since.until_dt().is_none());
    }

    /// R1（亚 µs 下界跨后端分歧）：PG TIMESTAMPTZ 只有 µs 分辨率且 sqlx
    /// 编码向下截整——floor 会**放松**下界（界下同 µs 滑窗内的 µs 对齐行
    /// 被 PG SQL 路误含，sqlite 字典序与融合前 retain 路则正确排除）。
    /// 修法：下界的 **PG 绑定值**（`since_dt`）亚 µs 分量向上取整到下一
    /// µs——归一串保持 ns 精确（「since = 行 created_at 原串」的闭区间
    /// 惯例在 sqlite 亚 µs 行上仍成立）；until 绑定不取整（floor 收紧
    /// 上界，与字典序同向，本就一致）。
    #[test]
    fn time_range_since_dt_ceil_to_microsecond() {
        // 归一串保留 ns 精度（两侧均是）
        let r = TimeRange::parse_opt(
            Some("2026-11-18T00:00:00.000000789Z"),
            Some("2026-11-18T00:00:00.000000789Z"),
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            r.since.as_deref(),
            Some("2026-11-18T00:00:00.000000789Z"),
            "归一层不取整（ns 精确）"
        );
        assert_eq!(r.until.as_deref(), Some("2026-11-18T00:00:00.000000789Z"));
        // PG 绑定：since_dt ceil 到下一 µs；until_dt 原样
        assert_eq!(
            r.since_dt()
                .unwrap()
                .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
            "2026-11-18T00:00:00.000001000Z",
            "since 绑定亚 µs 向上取整"
        );
        assert_eq!(
            r.until_dt()
                .unwrap()
                .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
            "2026-11-18T00:00:00.000000789Z",
            "until 绑定不取整"
        );
        // 进位跨秒：999999789ns → 下一秒整
        let r = TimeRange::parse_opt(Some("2026-11-18T00:00:00.999999789Z"), None)
            .unwrap()
            .unwrap();
        assert_eq!(
            r.since_dt()
                .unwrap()
                .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
            "2026-11-18T00:00:01.000000000Z",
            "跨秒进位"
        );
        // µs 对齐入参幂等（500ms = 500000000ns，sub-µs 分量 0）
        let r = TimeRange::parse_opt(Some("2026-11-18T00:00:00.5Z"), None)
            .unwrap()
            .unwrap();
        assert_eq!(
            r.since_dt()
                .unwrap()
                .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
            "2026-11-18T00:00:00.500000000Z"
        );
        // 内存判定保持 ns 精确闭区间：µs 对齐行被 since=row+789ns 排除
        //（sqlite 字典序同判——双后端在该边缘一致的根基），row+1µs 含入
        let r = TimeRange::parse_opt(Some("2026-11-18T00:00:00.000000789Z"), None)
            .unwrap()
            .unwrap();
        assert!(!r.contains_created("2026-11-18T00:00:00.000000000Z"));
        assert!(r.contains_created("2026-11-18T00:00:00.000001000Z"));
        // 亚 µs 行本体仍被 since=自身原串含入（闭区间惯例保留——sqlite 专属
        // 精度面；PG 侧此类行不存在〔TIMESTAMPTZ 恒 µs 对齐〕）
        assert!(r.contains_created("2026-11-18T00:00:00.000000789Z"));
    }
}
