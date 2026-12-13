//! 实体图谱域双后端等价用例（edges/entities/relations/aliases）。

use super::harness::*;
use crate::backend::Entity;
use chrono::Utc;
use lingtai_types::model::MemoryStatus;

#[tokio::test]
async fn missing_entities_return_none_or_err() {
    let h = harness().await;
    for (name, b) in &h.cases {
        assert!(b.get_memory("nope").await.unwrap().is_none(), "[{name}]");
        assert!(
            b.get_transcript("nope").await.unwrap().is_none(),
            "[{name}]"
        );
        assert!(
            b.update_memory("nope", &nm("v1"), "human:hjx", "r")
                .await
                .is_err(),
            "[{name}]"
        );
        assert!(
            b.set_status("nope", MemoryStatus::Active, "human:hjx", "r")
                .await
                .is_err(),
            "[{name}]"
        );
    }
}

/// ② replace_edges 写入 + edges_for(hops=1) 双向命中：canonical 存储
/// 序（小者 src，与写入方向无关——从任一侧写都归一为同一行）；
/// 查 src 侧或 dst 侧种子都命中同一条边（无向对称）；weight/reason
/// 负载保真；created_at 贴 now；`(src_id, dst_id)` 升序确定性。
#[tokio::test]
async fn edges_roundtrip_canonical_and_bidirectional() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let a = b.add_memory(&nm("边锚甲")).await.unwrap();
        let c = b.add_memory(&nm("边锚乙")).await.unwrap();
        // 从（字典序）大侧写：canonical 归一后 src = 小者
        let (lo, hi) = if a.id < c.id {
            (&a.id, &c.id)
        } else {
            (&c.id, &a.id)
        };
        b.replace_edges(hi, &[new_edge(lo, 0.7)]).await.unwrap();
        let from_hi = b.edges_for(std::slice::from_ref(hi), 1).await.unwrap();
        assert_eq!(from_hi.len(), 1, "[{name}] 写侧 1 跳命中");
        assert_eq!(
            (from_hi[0].src_id.as_str(), from_hi[0].dst_id.as_str()),
            (lo.as_str(), hi.as_str()),
            "[{name}] canonical 序：小者为 src（与写入方向无关）"
        );
        // 反向种子（dst 侧）命中同一条边（无向对称）
        let from_lo = b.edges_for(std::slice::from_ref(lo), 1).await.unwrap();
        assert_eq!(from_lo, from_hi, "[{name}] 双向命中同一条边");
        // 负载保真
        assert_eq!(from_hi[0].weight, 0.7, "[{name}] weight 保真");
        assert_eq!(from_hi[0].reason, "rule:knn", "[{name}] reason 保真");
        let delta = (Utc::now() - from_hi[0].created_at).num_seconds().abs();
        assert!(delta < 86_400, "[{name}] created_at 贴 now（得 {delta}s）");
        // 反方向重写同一对：canonical 主键下不产第二行（防双向重复）
        b.replace_edges(lo, &[new_edge(hi, 0.8)]).await.unwrap();
        let both = b.edges_for(&[lo.clone(), hi.clone()], 1).await.unwrap();
        assert_eq!(both.len(), 1, "[{name}] 双向写不重复（canonical 主键）");
        assert_eq!(both[0].weight, 0.8, "[{name}] 重写覆盖 weight");
        // 空种子集 → 空集（不触库）
        assert!(b.edges_for(&[], 1).await.unwrap().is_empty(), "[{name}]");
    }
}

/// ③ replace_edges 幂等全换：同 src 二次写全换不留旧——含 canonical
/// 序下旧行 src 落在对方列的形态（按端点删，非按 src 列删）；空批
/// = 清空触达边。
#[tokio::test]
async fn edges_replace_full_swap_idempotent() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let mut ms = Vec::new();
        for i in 0..3 {
            ms.push(b.add_memory(&nm(&format!("全换锚{i}"))).await.unwrap());
        }
        let ids: Vec<&str> = ms.iter().map(|m| m.id.as_str()).collect();
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        let (lo, mid, hi) = (sorted[0], sorted[1], sorted[2]);
        // 从大侧写两条：两行 canonical src 都不是写侧端点（落在 lo/mid 列）
        b.replace_edges(hi, &[new_edge(lo, 0.5), new_edge(mid, 0.6)])
            .await
            .unwrap();
        assert_eq!(b.edges_for(&[hi.to_string()], 1).await.unwrap().len(), 2);
        // 全换：二次只写一条 → 另一条不留旧（端点删语义的锚定面）
        b.replace_edges(hi, &[new_edge(lo, 0.9)]).await.unwrap();
        let after = b.edges_for(&[hi.to_string()], 1).await.unwrap();
        assert_eq!(after.len(), 1, "[{name}] 全换不留旧（含 src 在对方列的行）");
        assert_eq!(after[0].src_id, lo, "[{name}] 幸存边端点正确");
        assert_eq!(after[0].dst_id, hi);
        assert_eq!(after[0].weight, 0.9, "[{name}] 新值生效");
        // 幂等：同参重跑结果一致（端点/weight/reason 逐字段；created_at
        // 是本次写入时刻，重写换新值——幂等指数据面结果一致）
        b.replace_edges(hi, &[new_edge(lo, 0.9)]).await.unwrap();
        let rerun = b.edges_for(&[hi.to_string()], 1).await.unwrap();
        assert_eq!(rerun.len(), 1, "[{name}] 重跑不增殖");
        assert_eq!(
            (
                rerun[0].src_id.as_str(),
                rerun[0].dst_id.as_str(),
                rerun[0].weight,
                rerun[0].reason.as_str()
            ),
            (
                after[0].src_id.as_str(),
                after[0].dst_id.as_str(),
                after[0].weight,
                after[0].reason.as_str()
            ),
            "[{name}] 重跑同结果（created_at 除外）"
        );
        // 空批 = 清空触达边（全换的空集形态）
        b.replace_edges(hi, &[]).await.unwrap();
        assert!(
            b.edges_for(&[lo.to_string(), hi.to_string()], 2)
                .await
                .unwrap()
                .is_empty(),
            "[{name}] 空批清空触达边"
        );
    }
}

/// ④ 递归 CTE：hop=2 跨两跳取到、第三跳钳制排除；环（A-B-C-A 三角）
/// 不死循环且去重边集正确；hop=1 与 hop=2 边界对照。
#[tokio::test]
async fn edges_for_two_hops_and_cycle_terminate() {
    let h = harness().await;
    for (name, b) in &h.cases {
        // 链 m1-m2-m3-m4：m1 的 1 跳 = (m1,m2)，2 跳 = +(m2,m3)，
        // (m3,m4) 三跳外被钳制排除。构造注意：replace_edges 是**触达端
        // 全换**（同 src 幂等全换的语义面），后写节点须带回边（无向
        // 语义——链经累积邻域形态逐节生长，link pass 重扫同构）
        let mut chain = Vec::new();
        for i in 0..4 {
            chain.push(b.add_memory(&nm(&format!("链锚{i}"))).await.unwrap());
        }
        let mut cids: Vec<&str> = chain.iter().map(|m| m.id.as_str()).collect();
        cids.sort_unstable();
        b.replace_edges(cids[0], &[new_edge(cids[1], 0.5)])
            .await
            .unwrap();
        b.replace_edges(cids[1], &[new_edge(cids[0], 0.5), new_edge(cids[2], 0.5)])
            .await
            .unwrap();
        b.replace_edges(cids[2], &[new_edge(cids[1], 0.5), new_edge(cids[3], 0.5)])
            .await
            .unwrap();
        let one = b.edges_for(&[cids[0].to_string()], 1).await.unwrap();
        assert_eq!(one.len(), 1, "[{name}] 1 跳只含种子边");
        assert_eq!(
            (one[0].src_id.as_str(), one[0].dst_id.as_str()),
            (cids[0], cids[1])
        );
        let two = b.edges_for(&[cids[0].to_string()], 2).await.unwrap();
        assert_eq!(two.len(), 2, "[{name}] 2 跳跨两跳取到 (m2,m3)");
        assert!(
            two.iter()
                .any(|e| (e.src_id.as_str(), e.dst_id.as_str()) == (cids[1], cids[2])),
            "[{name}] 2 跳含跨跳边"
        );
        assert!(
            !two.iter()
                .any(|e| e.src_id == cids[3] || e.dst_id == cids[3]),
            "[{name}] 三跳外边被 2 跳钳制排除"
        );
        // 确定性排序（两后端同形）：(src_id, dst_id) 升序
        let mut ordered = two.clone();
        ordered.sort_by(|x, y| {
            (x.src_id.as_str(), x.dst_id.as_str()).cmp(&(y.src_id.as_str(), y.dst_id.as_str()))
        });
        assert_eq!(two, ordered, "[{name}] 返回已按 (src,dst) 升序");

        // 环 t1-t2-t3-t1（三角）：hops=2 终止（用例完成即不死循环的
        // 机器级证明）+ 去重边集恰三条（累积邻域构造，同上注记）
        let mut tri = Vec::new();
        for i in 0..3 {
            tri.push(b.add_memory(&nm(&format!("环锚{i}"))).await.unwrap());
        }
        let mut tids: Vec<&str> = tri.iter().map(|m| m.id.as_str()).collect();
        tids.sort_unstable();
        b.replace_edges(tids[0], &[new_edge(tids[1], 0.5), new_edge(tids[2], 0.5)])
            .await
            .unwrap();
        b.replace_edges(tids[1], &[new_edge(tids[0], 0.5), new_edge(tids[2], 0.5)])
            .await
            .unwrap();
        let cyc = b.edges_for(&[tids[0].to_string()], 2).await.unwrap();
        assert_eq!(cyc.len(), 3, "[{name}] 环不死循环且去重边集恰三条");
        let hop1 = b.edges_for(&[tids[0].to_string()], 1).await.unwrap();
        assert_eq!(hop1.len(), 2, "[{name}] 1 跳只含直接触达的两条");
    }
}

/// ④b（T1 评审 Important-1）：**种子为字典序大端**的 hop=2——
/// canonical 存储序下种子边不保证种子端落在 a 列，递归扩展必须两侧
/// 端点都走；只从 b 列端扩展会在「种子=大端」时漏掉真正的 1 跳邻居
/// 挂边（链 hi-mid-lo 种子 {hi}：缺陷态只回直接边，漏 (mid,lo)）。
/// 与 ④ 互补：④ 恒从小端播种（恰好掩盖本缺陷），本用例锁大端。
#[tokio::test]
async fn edges_for_two_hops_from_large_end_seed() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let mut ms = Vec::new();
        for i in 0..3 {
            ms.push(b.add_memory(&nm(&format!("大端链锚{i}"))).await.unwrap());
        }
        let mut ids: Vec<&str> = ms.iter().map(|m| m.id.as_str()).collect();
        ids.sort_unstable();
        let (lo, mid, hi) = (ids[0], ids[1], ids[2]);
        // 链 hi-mid-lo（单次全换构造，无共享端点后续覆盖）
        b.replace_edges(mid, &[new_edge(lo, 0.5), new_edge(hi, 0.5)])
            .await
            .unwrap();
        // 种子 = 大端 hi：1 跳只直接边；2 跳必须经 mid 取到 (mid,lo)
        let one = b.edges_for(&[hi.to_string()], 1).await.unwrap();
        assert_eq!(one.len(), 1, "[{name}] 大端种子 1 跳只直接边");
        assert_eq!((one[0].src_id.as_str(), one[0].dst_id.as_str()), (mid, hi));
        let two = b.edges_for(&[hi.to_string()], 2).await.unwrap();
        assert_eq!(two.len(), 2, "[{name}] 大端种子 2 跳完整（含对侧端展开）");
        assert!(
            two.iter()
                .any(|e| (e.src_id.as_str(), e.dst_id.as_str()) == (lo, mid)),
            "[{name}] 种子为大端时 2 跳边 (mid,lo) 不得漏（两侧端点扩展）"
        );
    }
}

/// ④c（T1 评审 Important-1 的环面）：大端种子 × 三角环——种子是环内
/// 字典序最大节点时 hops=2 仍须收齐三条（缺陷态 1 跳邻居侧的两条边
/// 全漏，只剩直接触达两条中的一条路径）。
#[tokio::test]
async fn edges_for_cycle_from_large_end_seed() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let mut tri = Vec::new();
        for i in 0..3 {
            tri.push(b.add_memory(&nm(&format!("大端环锚{i}"))).await.unwrap());
        }
        let mut tids: Vec<&str> = tri.iter().map(|m| m.id.as_str()).collect();
        tids.sort_unstable();
        let (lo, mid, hi) = (tids[0], tids[1], tids[2]);
        // 三角：单次全换构造（hi 的邻集 = {lo, mid}，一次写全）
        b.replace_edges(hi, &[new_edge(lo, 0.5), new_edge(mid, 0.5)])
            .await
            .unwrap();
        b.replace_edges(lo, &[new_edge(hi, 0.5), new_edge(mid, 0.5)])
            .await
            .unwrap();
        // 种子 = 大端 hi：1 跳 = 直接触达两条；2 跳 = 补 (lo,mid) 恰三条
        let one = b.edges_for(&[hi.to_string()], 1).await.unwrap();
        assert_eq!(one.len(), 2, "[{name}] 大端种子 1 跳两条直接边");
        let two = b.edges_for(&[hi.to_string()], 2).await.unwrap();
        assert_eq!(two.len(), 3, "[{name}] 大端种子 2 跳环补全（对侧端展开）");
        assert!(
            two.iter()
                .any(|e| (e.src_id.as_str(), e.dst_id.as_str()) == (lo, mid)),
            "[{name}] 对边 (lo,mid) 不得漏"
        );
    }
}

/// ⑤ hops 域：0 / 3 / 99 明确报错（文案含 1..=2 域与实际值）；1/2
/// 合法（合法路径由 ②③④ 覆盖）。
#[tokio::test]
async fn edges_for_rejects_hops_out_of_range() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let a = b.add_memory(&nm("hops 域锚")).await.unwrap();
        for bad in [0u32, 3, 99] {
            let err = match b.edges_for(std::slice::from_ref(&a.id), bad).await {
                Ok(v) => panic!("[{name}] hops={bad} 必须报错（得 {v:?}）"),
                Err(e) => e,
            };
            let msg = format!("{err:#}");
            assert!(msg.contains("1..=2"), "[{name}] hops={bad} 文案含域：{msg}");
            assert!(
                msg.contains(&bad.to_string()),
                "[{name}] 文案含实际值：{msg}"
            );
        }
    }
}

/// ⑥ 跨 scope 拒绝（租户口径）：两端 scope 不一致 → 整体
/// 拒绝零写入，**文案含两端 scope 值**；悬空端点（记忆不在场）拒绝；
/// weight 越界（0 / >1）拒绝且文案含 (0,1] 统一口径——校验先于写入，
/// 任一不过整批回滚（合法第一条 + 非法第二条混合批也不落第一条）。
#[tokio::test]
async fn edges_reject_cross_scope_and_bad_weight() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let mine = b.add_memory(&nm("同域锚甲")).await.unwrap();
        let mine2 = b.add_memory(&nm("同域锚乙")).await.unwrap();
        let other = b.add_memory(&nm_scope("跨域锚", "team:eng")).await.unwrap();
        // 跨 scope：文案含两端 scope
        let err = b
            .replace_edges(&mine.id, &[new_edge(&other.id, 0.5)])
            .await
            .unwrap_err();
        let msg = format!("{err:#}");
        assert!(
            msg.contains("personal:hjx"),
            "[{name}] 文案含 src scope：{msg}"
        );
        assert!(msg.contains("team:eng"), "[{name}] 文案含 dst scope：{msg}");
        assert!(msg.contains("跨 scope"), "[{name}] 拒绝语义明确：{msg}");
        assert!(
            b.edges_for(&[mine.id.clone(), other.id.clone()], 2)
                .await
                .unwrap()
                .is_empty(),
            "[{name}] 拒绝后零写入"
        );
        // 悬空端点：dst 不在场
        let err = b
            .replace_edges(&mine.id, &[new_edge("01NOPE", 0.5)])
            .await
            .unwrap_err();
        assert!(
            format!("{err:#}").contains("不存在"),
            "[{name}] 悬空 dst 拒绝"
        );
        // weight 越界：0 与 >1（统一文案含 (0,1]）
        for bad in [0.0f64, 1.5] {
            let err = b
                .replace_edges(&mine.id, &[new_edge(&mine2.id, bad)])
                .await
                .unwrap_err();
            let msg = format!("{err:#}");
            assert!(
                msg.contains("(0,1]"),
                "[{name}] weight={bad} 文案含口径：{msg}"
            );
        }
        assert!(
            b.edges_for(std::slice::from_ref(&mine.id), 1)
                .await
                .unwrap()
                .is_empty(),
            "[{name}] 全部拒绝后仍零写入"
        );
        // 混合批 fail-fast：第一条合法 + 第二条跨域 → 整批拒绝（无半写）
        let err = b
            .replace_edges(
                &mine.id,
                &[new_edge(&mine2.id, 0.5), new_edge(&other.id, 0.5)],
            )
            .await
            .unwrap_err();
        assert!(
            format!("{err:#}").contains("跨 scope"),
            "[{name}] 混合批整拒"
        );
        assert!(
            b.edges_for(&[mine.id.clone(), mine2.id.clone()], 1)
                .await
                .unwrap()
                .is_empty(),
            "[{name}] 混合批不留半写（单事务原子）"
        );
    }
}

// ---- 实体图谱四法双后端等价（迁移 v14；
// normalize/ensure 纯函数表测在 backend.rs） ----

/// ② 实体 UPSERT 幂等 + 规范化合并：同 scope 同名（任意大小写
/// 形态）→ 同一 id、单行（`entities` 行数经全量读锚定）；type NULL
/// 填充单调（既有 NULL 采纳新值、已有值不覆盖）；created_at 首插定
/// 贴 now；跨 scope 同名 = 不同实体行；`entities_for` 两形态
/// （None 全量 / Some(names) 归一命中）+ scope 过滤 + `(name, id)`
/// 升序 + 空名集空集；空入参拒绝（空名/空白 scope）。
#[tokio::test]
async fn entities_upsert_idempotent_and_normalized() {
    let h = harness().await;
    for (name, b) in &h.cases {
        // 幂等 + 大小写折叠：三种大小写形态 → 同一实体
        let id1 = b
            .upsert_entity("PostgreSQL", "personal:hjx", Some("technology"))
            .await
            .unwrap();
        let id2 = b
            .upsert_entity("postgresql", "personal:hjx", None)
            .await
            .unwrap();
        let id3 = b
            .upsert_entity("POSTGRESQL", "personal:hjx", Some("db"))
            .await
            .unwrap();
        assert_eq!(id1, id2, "[{name}] 规范化名幂等：同 scope 同名同 id");
        assert_eq!(id1, id3, "[{name}] 大小写折叠合并为同一实体");
        // 跨 scope 同名：不同实体行
        let other = b
            .upsert_entity("PostgreSQL", "team:eng", None)
            .await
            .unwrap();
        assert_ne!(id1, other, "[{name}] 跨 scope 同名是不同实体行");
        // 全量读：单行、存归一形态、type 首值保持
        let all = b.entities_for("personal:hjx", None).await.unwrap();
        assert_eq!(all.len(), 1, "[{name}] 幂等后单行");
        assert_eq!(all[0].id, id1);
        assert_eq!(all[0].name, "postgresql", "[{name}] 存储即归一形态");
        assert_eq!(
            all[0].type_.as_deref(),
            Some("technology"),
            "[{name}] type 首值保持（再次 upsert 不覆盖）"
        );
        assert_eq!(all[0].scope, "personal:hjx");
        // created_at 贴 now（首插时刻，幂等重放不刷新）
        let delta = (Utc::now() - all[0].created_at).num_seconds().abs();
        assert!(delta < 86_400, "[{name}] created_at 贴 now（得 {delta}s）");
        // NULL 填充：先无 type，后补采纳
        let z = b.upsert_entity("Zed", "personal:hjx", None).await.unwrap();
        b.upsert_entity("ZED", "personal:hjx", Some("editor"))
            .await
            .unwrap();
        let got = b
            .entities_for("personal:hjx", Some(&["zed".to_string()]))
            .await
            .unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].id, z);
        assert_eq!(
            got[0].type_.as_deref(),
            Some("editor"),
            "[{name}] NULL type 填充采纳新值"
        );
        // 既有值不覆盖：PostgreSQL 三次 upsert 后仍是 technology
        let pg = b
            .entities_for("personal:hjx", Some(&["PostgreSQL".to_string()]))
            .await
            .unwrap();
        assert_eq!(pg.len(), 1, "[{name}] 查询入参名归一后命中");
        assert_eq!(pg[0].type_.as_deref(), Some("technology"));
        // Some(names) 多名命中 + (name, id) 升序（ASCII 名两后端同序）
        let two = b
            .entities_for(
                "personal:hjx",
                Some(&["POSTGRESQL".to_string(), "zed".to_string()]),
            )
            .await
            .unwrap();
        assert_eq!(two.len(), 2, "[{name}] 入参名归一后命中");
        assert_eq!(two[0].name, "postgresql", "[{name}] (name, id) 升序");
        assert_eq!(two[1].name, "zed");
        // 未命中空集；空名集空集（不触库）
        assert!(
            b.entities_for("personal:hjx", Some(&["nope".to_string()]))
                .await
                .unwrap()
                .is_empty(),
            "[{name}] 未命中空集"
        );
        assert!(
            b.entities_for("personal:hjx", Some(&[]))
                .await
                .unwrap()
                .is_empty(),
            "[{name}] 空名集空集"
        );
        // scope 过滤：他 scope 实体不可见
        let team = b.entities_for("team:eng", None).await.unwrap();
        assert_eq!(team.len(), 1, "[{name}] scope 过滤：只见本 scope 实体");
        assert_eq!(team[0].id, other);
        // 空入参拒绝：空名/纯空白名（归一不动空白）与空白 scope
        for bad_name in ["", "  "] {
            let err = b
                .upsert_entity(bad_name, "personal:hjx", None)
                .await
                .unwrap_err();
            assert!(
                format!("{err:#}").contains("entity name"),
                "[{name}] 空名拒绝：{err:#}"
            );
        }
        let err = b.upsert_entity("x", "  ", None).await.unwrap_err();
        assert!(
            format!("{err:#}").contains("scope"),
            "[{name}] 空 scope 拒绝：{err:#}"
        );
    }
}

/// `entities_by_ids` 双后端等价——精取命中集与
/// `entities_for` 全量读按 id 对齐**逐字段相等**（Entity 整体
/// PartialEq 锚 id/name/scope/type_/created_at）；恰返命中者、id 升序
/// 确定性；含不存在 id → 只返存在者；空 ids → 空集（不触库）；他
/// scope 实体不可见（scope 过滤下推）。
#[tokio::test]
async fn entities_by_ids_equivalent_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let e1 = b
            .upsert_entity("甲", "personal:u1", Some("person"))
            .await
            .unwrap();
        let e2 = b.upsert_entity("乙", "personal:u1", None).await.unwrap();
        let e3 = b
            .upsert_entity("丙", "personal:u1", Some("technology"))
            .await
            .unwrap();
        // 他 scope 同名是不同行——不可经本 scope by ids 外泄
        let other = b.upsert_entity("甲", "team:t", None).await.unwrap();
        assert_ne!(e1, other, "[{name}] 跨 scope 同名不同行");

        // 精取 [e1, e3]：恰 2 条（不含 e2），与全量读逐字段相等
        let got = b
            .entities_by_ids("personal:u1", &[e1.as_str(), e3.as_str()])
            .await
            .unwrap();
        assert_eq!(got.len(), 2, "[{name}] 恰 2 条");
        let mut expect: Vec<Entity> = b.entities_for("personal:u1", None).await.unwrap();
        expect.retain(|e| e.id == e1 || e.id == e3);
        expect.sort_by(|a, c| a.id.cmp(&c.id));
        assert_eq!(
            got, expect,
            "[{name}] 字段逐项相等（id/name/scope/type_/created_at）"
        );
        // id 集等价 + 升序确定性（IN 返回序不可依赖，双后端同形下推）
        let mut want = vec![e1.clone(), e3.clone()];
        want.sort_unstable();
        assert_eq!(
            got.iter().map(|e| e.id.clone()).collect::<Vec<_>>(),
            want,
            "[{name}] id 集等价 + 升序"
        );

        // 含不存在 id → 只返存在者（缺席静默，fail-closed 由调用方处理）
        let partial = b
            .entities_by_ids("personal:u1", &[e2.as_str(), "01nope0nope0nope0nope0nope0"])
            .await
            .unwrap();
        assert_eq!(partial.len(), 1, "[{name}] 不存在 id 静默缺席");
        assert_eq!(partial[0].id, e2);
        assert_eq!(partial[0].type_.as_deref(), None, "[{name}] NULL type 保形");

        // 空 ids → 空集（不触库）；他 scope id → scope 过滤不外泄
        assert!(
            b.entities_by_ids("personal:u1", &[])
                .await
                .unwrap()
                .is_empty(),
            "[{name}] 空 ids 空集"
        );
        assert!(
            b.entities_by_ids("personal:u1", &[other.as_str()])
                .await
                .unwrap()
                .is_empty(),
            "[{name}] 他 scope 实体不可见"
        );
    }
}

/// ③ 关系写入幂等 + 有向不折叠 + 邻接遍历：同 (src, dst,
/// predicate, source_memory_id) 重复不重建；同对不同谓词、同谓同对
/// 不同溯源均为不同行（四元主键）；反向 (dst → src) 是不同事实（无
/// canonical 折叠）；邻接发现无向（种子居宾语位命中入边）、返回行
/// 保持有向；hops 1..=2 钳制；scope 过滤（walk 不借道他 scope）；
/// 主键全列升序确定性。
#[tokio::test]
async fn relations_directed_idempotent_and_walk() {
    let h = harness().await;
    for (name, b) in &h.cases {
        // 链 alice —负责→ billing —迁移到→ cloud —依赖→ database（溯源 m1）
        let m1 = b.add_memory(&nm("三元组源甲")).await.unwrap();
        let a = b
            .upsert_entity("Alice", "personal:hjx", None)
            .await
            .unwrap();
        let bi = b
            .upsert_entity("Billing", "personal:hjx", None)
            .await
            .unwrap();
        let c = b
            .upsert_entity("Cloud", "personal:hjx", None)
            .await
            .unwrap();
        let d = b
            .upsert_entity("Database", "personal:hjx", None)
            .await
            .unwrap();
        b.insert_relation(&a, &bi, "负责", &m1.id, "personal:hjx")
            .await
            .unwrap();
        b.insert_relation(&bi, &c, "迁移到", &m1.id, "personal:hjx")
            .await
            .unwrap();
        b.insert_relation(&c, &d, "依赖", &m1.id, "personal:hjx")
            .await
            .unwrap();
        // 幂等：同四元重复 → 不重建
        b.insert_relation(&a, &bi, "负责", &m1.id, "personal:hjx")
            .await
            .unwrap();
        let one = b
            .relations_from_entities("personal:hjx", std::slice::from_ref(&a), 1)
            .await
            .unwrap();
        assert_eq!(one.len(), 1, "[{name}] 同源同谓同对幂等（不重复建边）");
        assert_eq!(one[0].predicate, "负责");
        assert_eq!(one[0].source_memory_id, m1.id);
        assert_eq!(one[0].scope, "personal:hjx");
        // 同对不同谓词共存（四元主键含 predicate）
        b.insert_relation(&a, &bi, "维护", &m1.id, "personal:hjx")
            .await
            .unwrap();
        let one2 = b
            .relations_from_entities("personal:hjx", std::slice::from_ref(&a), 1)
            .await
            .unwrap();
        assert_eq!(one2.len(), 2, "[{name}] 同对不同 predicate 共存");
        // hops=2：A 出发 = 直接 2 条 + 跨跳 (billing→cloud)；(cloud→
        // database) 三跳外被钳制排除
        let two = b
            .relations_from_entities("personal:hjx", std::slice::from_ref(&a), 2)
            .await
            .unwrap();
        assert_eq!(two.len(), 3, "[{name}] 2 跳 = 直接 2 + 跨跳 1");
        assert!(
            two.iter()
                .any(|r| r.src_id == bi && r.dst_id == c && r.predicate == "迁移到"),
            "[{name}] 2 跳跨两跳取到 (billing→cloud)"
        );
        assert!(
            !two.iter().any(|r| r.src_id == c && r.dst_id == d),
            "[{name}] 三跳外边被 2 跳钳制排除"
        );
        // 有向不折叠 + 邻接发现无向：写 (database→alice 被管理于)，
        // 种子 database 的 1 跳 = 出边 1 + 入边 (cloud→database) 1
        let m2 = b.add_memory(&nm("三元组源乙")).await.unwrap();
        b.insert_relation(&d, &a, "被管理于", &m2.id, "personal:hjx")
            .await
            .unwrap();
        let from_d = b
            .relations_from_entities("personal:hjx", std::slice::from_ref(&d), 1)
            .await
            .unwrap();
        assert_eq!(from_d.len(), 2, "[{name}] 邻接发现含入边（种子居宾语位）");
        assert!(
            from_d
                .iter()
                .any(|r| r.src_id == d && r.dst_id == a && r.predicate == "被管理于"),
            "[{name}] 出边行方向保持"
        );
        assert!(
            from_d.iter().any(|r| r.src_id == c && r.dst_id == d),
            "[{name}] 入边行方向保持（不折叠为反向）"
        );
        // 同谓同对不同溯源共存（溯源是主键一维）
        let m3 = b.add_memory(&nm("三元组源丙")).await.unwrap();
        b.insert_relation(&a, &bi, "负责", &m3.id, "personal:hjx")
            .await
            .unwrap();
        let one3 = b
            .relations_from_entities("personal:hjx", std::slice::from_ref(&a), 1)
            .await
            .unwrap();
        // a 的 1 跳 = 出边三形态（负责/m1、维护/m1、负责/m3）+ 入边
        // （database→a 被管理于/m2——种子居宾语位同样命中）
        assert_eq!(
            one3.len(),
            4,
            "[{name}] 同谓同对不同溯源共存（出边 3 + 入边 1）"
        );
        assert!(
            one3.iter()
                .any(|r| r.predicate == "负责" && r.source_memory_id == m3.id),
            "[{name}] 新溯源行在场"
        );
        // 确定性排序：主键全列 (src, dst, predicate, source) 升序
        //（「维护」<「负责」UTF-8 字节序——两后端 COLLATE "C" / BINARY
        // 同判；同谓词按溯源 id 升序）
        let mut sorted = one3.clone();
        sorted.sort_by(|x, y| {
            (&x.src_id, &x.dst_id, &x.predicate, &x.source_memory_id).cmp(&(
                &y.src_id,
                &y.dst_id,
                &y.predicate,
                &y.source_memory_id,
            ))
        });
        assert_eq!(one3, sorted, "[{name}] 返回已按主键全列升序");
        // scope 过滤：他 scope 关系不可见，walk 亦不借道他 scope 实体
        let m4 = b
            .add_memory(&nm_scope("他域三元组源", "team:eng"))
            .await
            .unwrap();
        let ta = b.upsert_entity("Alice", "team:eng", None).await.unwrap();
        let tb = b.upsert_entity("Billing", "team:eng", None).await.unwrap();
        b.insert_relation(&ta, &tb, "负责", &m4.id, "team:eng")
            .await
            .unwrap();
        let team = b
            .relations_from_entities("team:eng", std::slice::from_ref(&ta), 2)
            .await
            .unwrap();
        assert_eq!(team.len(), 1, "[{name}] 他 scope 只见自己域的关系");
        assert_eq!(team[0].source_memory_id, m4.id);
        let mine = b
            .relations_from_entities("personal:hjx", std::slice::from_ref(&a), 2)
            .await
            .unwrap();
        assert!(
            mine.iter().all(|r| r.scope == "personal:hjx"),
            "[{name}] personal 域查询不含 team 域关系（scope 过滤）"
        );
        // hops 域：0/3 拒绝（文案含 1..=2 域与实际值）；空种子集空集
        for bad in [0u32, 3, 99] {
            let err = b
                .relations_from_entities("personal:hjx", std::slice::from_ref(&a), bad)
                .await
                .unwrap_err();
            let msg = format!("{err:#}");
            assert!(msg.contains("1..=2"), "[{name}] hops={bad} 文案含域：{msg}");
            assert!(
                msg.contains(&bad.to_string()),
                "[{name}] 文案含实际值：{msg}"
            );
        }
        assert!(
            b.relations_from_entities("personal:hjx", &[], 1)
                .await
                .unwrap()
                .is_empty(),
            "[{name}] 空种子集空集（不触库）"
        );
    }
}

/// ⑥ 关系写入校验（两后端同口径）：悬空端点（实体不在场）拒绝；
/// 跨 scope 端点 / 跨 scope 溯源拒绝（文案含两侧 scope）；
/// 溯源记忆不在场拒绝；空 predicate / 自环拒绝；拒绝后零写入。
#[tokio::test]
async fn relations_reject_cross_scope_dangling_and_bad_input() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let m = b.add_memory(&nm("关系校验源")).await.unwrap();
        let e = b.upsert_entity("Mine", "personal:hjx", None).await.unwrap();
        let e2 = b
            .upsert_entity("Mine2", "personal:hjx", None)
            .await
            .unwrap();
        let other_e = b.upsert_entity("Theirs", "team:eng", None).await.unwrap();
        // 悬空 dst / src
        let err = b
            .insert_relation(&e, "01NOPE", "负责", &m.id, "personal:hjx")
            .await
            .unwrap_err();
        assert!(
            format!("{err:#}").contains("不存在"),
            "[{name}] 悬空 dst 拒绝：{err:#}"
        );
        let err = b
            .insert_relation("01NOPE", &e2, "负责", &m.id, "personal:hjx")
            .await
            .unwrap_err();
        assert!(
            format!("{err:#}").contains("不存在"),
            "[{name}] 悬空 src 拒绝：{err:#}"
        );
        // 跨 scope dst：文案含两端 scope
        let err = b
            .insert_relation(&e, &other_e, "负责", &m.id, "personal:hjx")
            .await
            .unwrap_err();
        let msg = format!("{err:#}");
        assert!(
            msg.contains("personal:hjx") && msg.contains("team:eng"),
            "[{name}] 文案含两端 scope：{msg}"
        );
        assert!(msg.contains("跨 scope"), "[{name}] 拒绝语义明确：{msg}");
        // 跨 scope 溯源：文案点名溯源面 + 两侧 scope
        let m_other = b
            .add_memory(&nm_scope("他域溯源", "team:eng"))
            .await
            .unwrap();
        let err = b
            .insert_relation(&e, &e2, "负责", &m_other.id, "personal:hjx")
            .await
            .unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("溯源"), "[{name}] 溯源跨 scope 点名：{msg}");
        assert!(
            msg.contains("personal:hjx") && msg.contains("team:eng"),
            "[{name}] 文案含两侧 scope：{msg}"
        );
        // 溯源不在场
        let err = b
            .insert_relation(&e, &e2, "负责", "01NOPE", "personal:hjx")
            .await
            .unwrap_err();
        assert!(
            format!("{err:#}").contains("不存在"),
            "[{name}] 悬空溯源拒绝：{err:#}"
        );
        // 空 predicate / 自环
        let err = b
            .insert_relation(&e, &e2, "  ", &m.id, "personal:hjx")
            .await
            .unwrap_err();
        assert!(
            format!("{err:#}").contains("predicate"),
            "[{name}] 空 predicate 拒绝：{err:#}"
        );
        let err = b
            .insert_relation(&e, &e, "负责", &m.id, "personal:hjx")
            .await
            .unwrap_err();
        assert!(
            format!("{err:#}").contains("self-loop"),
            "[{name}] 自环拒绝：{err:#}"
        );
        // 拒绝后零写入（2 跳扫两端仍空）
        assert!(
            b.relations_from_entities("personal:hjx", &[e.clone(), e2.clone()], 2)
                .await
                .unwrap()
                .is_empty(),
            "[{name}] 全部拒绝后零写入"
        );
    }
}

// ---- entity_aliases v18 三法
// 双后端等价（迁移 + UNIQUE 兜底 + 消息面；归一/ensure 纯函数表测在
// backend.rs） ----

/// ① 三法语义（两后端等价）：link 五态——正常落表（alias
/// 归一形态）/ 幂等同目标 no-op（不报错不重复行）/ 幂等异目标 Invalid /
/// alias 归一后撞既有 canonical 名 Invalid（含自身目标名——自指同拒）/
/// canonical 不存在（或跨 scope）Invalid；resolve 三态——命中 /
/// 未命中 None / 大小写入参归一命中；list 三态——None 全量
/// `(alias, canonical_id)` 升序 / Some(names) 入参归一过滤 / 空名集
/// 空集；空白入参四方法 Invalid（ensure 口径）。
#[tokio::test]
async fn entity_aliases_link_resolve_list_equivalent_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        // 夹具：三 canonical 实体（personal:hjx）+ 他 scope 对照一枚
        let pg = b
            .upsert_entity("PostgreSQL", "personal:hjx", None)
            .await
            .unwrap();
        let zed = b.upsert_entity("Zed", "personal:hjx", None).await.unwrap();
        let mine = b.upsert_entity("Mine", "personal:hjx", None).await.unwrap();
        let other = b.upsert_entity("PG", "team:eng", None).await.unwrap();

        // link 正常：alias 归一形态落表（大小写入参 → lowercase 行）；
        // 幂等同目标：no-op 不报错不重复行（不同大小写形态重链）
        b.link_entity_alias(&pg, "Postgres", "personal:hjx", "dream.entity")
            .await
            .unwrap();
        b.link_entity_alias(&pg, "POSTGRES", "personal:hjx", "dream.entity")
            .await
            .unwrap();
        // 多别名乱序链接（锚定 list 的确定性排序）
        b.link_entity_alias(&zed, "ZED-EDITOR", "personal:hjx", "dream.entity")
            .await
            .unwrap();
        b.link_entity_alias(&mine, "alias-of-mine", "personal:hjx", "dream.entity")
            .await
            .unwrap();

        // resolve：命中 → canonical_id；大小写入参归一命中；未命中 None
        assert_eq!(
            b.resolve_entity_alias("postgres", "personal:hjx")
                .await
                .unwrap()
                .as_deref(),
            Some(pg.as_str()),
            "[{name}] resolve 命中"
        );
        assert_eq!(
            b.resolve_entity_alias("PostGres", "personal:hjx")
                .await
                .unwrap()
                .as_deref(),
            Some(pg.as_str()),
            "[{name}] 大小写入参归一命中"
        );
        assert_eq!(
            b.resolve_entity_alias("nope", "personal:hjx")
                .await
                .unwrap(),
            None,
            "[{name}] 未命中 None"
        );
        // scope 隔离：别名只在声明 scope 可解析（他 scope 对照）
        assert_eq!(
            b.resolve_entity_alias("postgres", "team:eng")
                .await
                .unwrap(),
            None,
            "[{name}] 他 scope 不可解析（UNIQUE(scope, alias) 按 scope 隔离）"
        );

        // list None 全量：升序 (alias, canonical_id)、幂等不重复行
        let all = b.list_entity_aliases("personal:hjx", None).await.unwrap();
        assert_eq!(all.len(), 3, "[{name}] 幂等重链不重复行");
        assert_eq!(
            all,
            vec![
                ("alias-of-mine".to_string(), mine.clone()),
                ("postgres".to_string(), pg.clone()),
                ("zed-editor".to_string(), zed.clone()),
            ],
            "[{name}] (alias, canonical_id) 升序确定性"
        );
        // list Some：入参归一命中 + 未命中缺席
        let got = b
            .list_entity_aliases(
                "personal:hjx",
                Some(&["PostGRES".to_string(), "nope".to_string()]),
            )
            .await
            .unwrap();
        assert_eq!(
            got,
            vec![("postgres".to_string(), pg.clone())],
            "[{name}] Some 过滤（入参归一）"
        );
        // list 空名集 → 空集；他 scope → 空集
        assert!(
            b.list_entity_aliases("personal:hjx", Some(&[]))
                .await
                .unwrap()
                .is_empty(),
            "[{name}] 空名集空集"
        );
        assert!(
            b.list_entity_aliases("team:eng", None)
                .await
                .unwrap()
                .is_empty(),
            "[{name}] scope 过滤：只见本 scope 别名"
        );

        // link 幂等异目标 → Invalid（文案点名既有目标）
        let err = b
            .link_entity_alias(&zed, "postgres", "personal:hjx", "dream.entity")
            .await
            .unwrap_err();
        let msg = format!("{err:#}");
        assert!(
            msg.contains("已链") && msg.contains(&pg),
            "[{name}] 异目标重链拒绝（文案含既有目标）：{msg}"
        );
        // link alias 归一后 == 既有 canonical 名（他实体）→ Invalid
        let err = b
            .link_entity_alias(&pg, "ZED", "personal:hjx", "dream.entity")
            .await
            .unwrap_err();
        let msg = format!("{err:#}");
        assert!(
            msg.contains("canonical"),
            "[{name}] 撞既有 canonical 名拒绝：{msg}"
        );
        // link alias == 自身目标 canonical 名 → Invalid（自指无意义）
        let err = b
            .link_entity_alias(&pg, "PostgreSQL", "personal:hjx", "dream.entity")
            .await
            .unwrap_err();
        assert!(
            format!("{err:#}").contains("canonical"),
            "[{name}] 自指别名拒绝（撞自身 canonical 名同口径）：{err:#}"
        );
        // link canonical 不存在 → Invalid
        let err = b
            .link_entity_alias("01NOPE", "ghost-alias", "personal:hjx", "dream.entity")
            .await
            .unwrap_err();
        assert!(
            format!("{err:#}").contains("不存在"),
            "[{name}] canonical 不存在拒绝：{err:#}"
        );
        // link canonical 跨 scope → Invalid（文案含两侧 scope）
        let err = b
            .link_entity_alias(&other, "cross-scope-alias", "personal:hjx", "dream.entity")
            .await
            .unwrap_err();
        let msg = format!("{err:#}");
        assert!(
            msg.contains("personal:hjx") && msg.contains("team:eng"),
            "[{name}] 跨 scope canonical 文案含两侧 scope：{msg}"
        );
        // 拒绝后零写入（行数不动 + 被拒名不可解析）
        assert_eq!(
            b.list_entity_aliases("personal:hjx", None)
                .await
                .unwrap()
                .len(),
            3,
            "[{name}] 全部拒绝后零写入"
        );
        assert_eq!(
            b.resolve_entity_alias("ghost-alias", "personal:hjx")
                .await
                .unwrap(),
            None,
            "[{name}] 被拒别名不可解析"
        );

        // 空白入参四方法 → Invalid（ensure 口径）
        let err = b
            .link_entity_alias("  ", "x", "personal:hjx", "dream.entity")
            .await
            .unwrap_err();
        assert!(
            format!("{err:#}").contains("canonical"),
            "[{name}] 空 canonical_id 拒绝：{err:#}"
        );
        let err = b
            .link_entity_alias(&pg, "  ", "personal:hjx", "dream.entity")
            .await
            .unwrap_err();
        assert!(
            format!("{err:#}").contains("alias"),
            "[{name}] 空 alias 拒绝：{err:#}"
        );
        let err = b
            .link_entity_alias(&pg, "x", "  ", "dream.entity")
            .await
            .unwrap_err();
        assert!(
            format!("{err:#}").contains("scope"),
            "[{name}] 空 scope 拒绝：{err:#}"
        );
        let err = b
            .link_entity_alias(&pg, "x", "personal:hjx", "  ")
            .await
            .unwrap_err();
        assert!(
            format!("{err:#}").contains("source"),
            "[{name}] 空 source 拒绝：{err:#}"
        );
        let err = b
            .resolve_entity_alias("  ", "personal:hjx")
            .await
            .unwrap_err();
        assert!(
            format!("{err:#}").contains("alias"),
            "[{name}] resolve 空 alias 拒绝：{err:#}"
        );
        let err = b.resolve_entity_alias("x", "  ").await.unwrap_err();
        assert!(
            format!("{err:#}").contains("scope"),
            "[{name}] resolve 空 scope 拒绝：{err:#}"
        );
        let err = b.list_entity_aliases("  ", None).await.unwrap_err();
        assert!(
            format!("{err:#}").contains("scope"),
            "[{name}] list 空 scope 拒绝：{err:#}"
        );
    }
}

/// 拆链带归属条件（并发窗口收口）：`canonical_id` 与别名现挂的实体
/// 不符 → false 且别名行原样保留——「解析归属」与「删除」之间被并发
/// 改挂时，不得把别的实体的别名拆掉；归属相符才删。
#[tokio::test]
async fn entity_alias_unlink_requires_matching_canonical() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let alpha = b
            .upsert_entity("Alpha", "personal:hjx", None)
            .await
            .unwrap();
        let beta = b.upsert_entity("Beta", "personal:hjx", None).await.unwrap();
        b.link_entity_alias(&beta, "shared", "personal:hjx", "dream.entity")
            .await
            .unwrap();

        // 归属不符（别名挂在 Beta 上，却按 Alpha 的 id 来拆）→ false，行不动
        assert!(
            !b.unlink_entity_alias("shared", "personal:hjx", &alpha)
                .await
                .unwrap(),
            "[{name}] 归属不符 false"
        );
        assert_eq!(
            b.resolve_entity_alias("shared", "personal:hjx")
                .await
                .unwrap(),
            Some(beta.clone()),
            "[{name}] 别名行原样保留"
        );

        // 归属相符 → true + 失效
        assert!(
            b.unlink_entity_alias("shared", "personal:hjx", &beta)
                .await
                .unwrap(),
            "[{name}] 归属相符 true"
        );
        assert_eq!(
            b.resolve_entity_alias("shared", "personal:hjx")
                .await
                .unwrap(),
            None,
            "[{name}] 拆后不可解析"
        );
    }
}

/// ⑤ 别名拆链（M100 人工纠错面）双后端等价：命中 true / 重复删
/// false（幂等）/ resolve 失效 / list 少一行 / link-unlink-link 往返
///（拆出可重链——误合并纠错闭环）/ 他 scope 别名不可删（本 scope 行
/// 不受影响）/ 大小写入参归一命中 / entities 本体不动（删边不动节点）/
/// 空白入参 Invalid（ensure 口径）。
#[tokio::test]
async fn entity_alias_unlink_equivalent_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let pg = b
            .upsert_entity("PostgreSQL", "personal:hjx", None)
            .await
            .unwrap();
        b.link_entity_alias(&pg, "Postgres", "personal:hjx", "dream.entity")
            .await
            .unwrap();

        // 命中：true + resolve 失效 + list 少一行
        assert!(
            b.unlink_entity_alias("Postgres", "personal:hjx", &pg)
                .await
                .unwrap(),
            "[{name}] 命中拆链 true（大小写入参归一）"
        );
        assert_eq!(
            b.resolve_entity_alias("postgres", "personal:hjx")
                .await
                .unwrap(),
            None,
            "[{name}] 拆后不可解析"
        );
        assert!(
            b.list_entity_aliases("personal:hjx", None)
                .await
                .unwrap()
                .is_empty(),
            "[{name}] 拆后清单空"
        );

        // 重复删 / 未存在删 → false（幂等无错误）
        assert!(
            !b.unlink_entity_alias("postgres", "personal:hjx", &pg)
                .await
                .unwrap(),
            "[{name}] 重复拆链 false"
        );
        assert!(
            !b.unlink_entity_alias("nope", "personal:hjx", &pg)
                .await
                .unwrap(),
            "[{name}] 未存在别名 false"
        );

        // 他 scope 同名不可删：本 scope 行不受影响
        b.link_entity_alias(&pg, "pg-alias", "personal:hjx", "dream.entity")
            .await
            .unwrap();
        assert!(
            !b.unlink_entity_alias("pg-alias", "team:eng", &pg)
                .await
                .unwrap(),
            "[{name}] 他 scope 不可删"
        );
        assert_eq!(
            b.resolve_entity_alias("pg-alias", "personal:hjx")
                .await
                .unwrap(),
            Some(pg.clone()),
            "[{name}] 他 scope 删不影响本 scope"
        );

        // link-unlink-link 往返（拆出可重链——误合并纠错闭环；
        // source 换人工标记不影响解析）
        assert!(
            b.unlink_entity_alias("pg-alias", "personal:hjx", &pg)
                .await
                .unwrap()
        );
        b.link_entity_alias(&pg, "PG-ALIAS", "personal:hjx", "human:hjx")
            .await
            .unwrap();
        assert_eq!(
            b.resolve_entity_alias("pg-alias", "personal:hjx")
                .await
                .unwrap(),
            Some(pg.clone()),
            "[{name}] 往返重链"
        );

        // entities 本体不动（删边不动节点）
        assert_eq!(
            b.entities_for("personal:hjx", None).await.unwrap().len(),
            1,
            "[{name}] 拆链不动 entities 本体"
        );

        // list_alias_rows（M100 provenance 面）：全列（source/created_at）
        // / canonical 过滤 / 与 list_entity_aliases 同序同集合
        let rows = b.list_alias_rows("personal:hjx", None).await.unwrap();
        assert_eq!(rows.len(), 1, "[{name}] 全量一行");
        assert_eq!(
            (rows[0].alias.as_str(), rows[0].canonical_id.as_str()),
            ("pg-alias", pg.as_str()),
            "[{name}] 全列形态"
        );
        assert_eq!(
            rows[0].source, "human:hjx",
            "[{name}] source 写者标记（人工链）"
        );
        let one = b
            .list_alias_rows("personal:hjx", Some(pg.as_str()))
            .await
            .unwrap();
        assert_eq!(one, rows, "[{name}] canonical 过滤同集合");
        assert!(
            b.list_alias_rows("team:eng", None)
                .await
                .unwrap()
                .is_empty(),
            "[{name}] scope 过滤"
        );

        // 空白入参 Invalid
        let err = b
            .unlink_entity_alias("  ", "personal:hjx", &pg)
            .await
            .unwrap_err();
        assert!(
            format!("{err:#}").contains("alias"),
            "[{name}] 空 alias 拒绝：{err:#}"
        );
        let err = b.unlink_entity_alias("x", "  ", &pg).await.unwrap_err();
        assert!(
            format!("{err:#}").contains("scope"),
            "[{name}] 空 scope 拒绝：{err:#}"
        );
    }
}
