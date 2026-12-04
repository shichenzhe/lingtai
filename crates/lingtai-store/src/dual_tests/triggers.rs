//! prospective triggers 双后端等价用例（原语环回/到期列举）。

use super::harness::*;
use lingtai_types::model::MemoryStatus;

/// 到期触发四原语——门（active-only 治理门
/// /一次性去重）+ ack 归零幂等 + memory.due/memory.ack 事件成对落档 +
/// stats 两键。双后端参数化（沿 TTL 等价测试形态）。
#[tokio::test]
async fn prospective_primitives_roundtrip() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let now = "2026-12-01T00:00:00Z";
        let past = "2026-11-01T00:00:00Z";
        // ① active 挂账行 → list 命中
        let mut m_active = nm("到期提醒：和小王复盘");
        m_active.trigger_at = Some(past.into());
        m_active.status = MemoryStatus::Active;
        let m_active = b.add_memory(&m_active).await.unwrap();
        // ② pending 行不触发（治理门：REST 写入落 pending 待人审，
        // 审过翻 active 才进扫描面）
        let mut m_pending = nm("待审的到期提醒");
        m_pending.trigger_at = Some(past.into());
        b.add_memory(&m_pending).await.unwrap();
        // ③ 无 trigger 行不触发（零漂移）
        let m_plain = b.add_memory(&nm("普通记忆无触发")).await.unwrap();
        let due = b.list_due_triggers(now, 100).await.unwrap();
        assert_eq!(
            due.iter().map(|m| m.id.clone()).collect::<Vec<_>>(),
            vec![m_active.id.clone()],
            "[{name}] 仅 active 挂账未触发行入候选"
        );
        // ④ fire：fired_at 落账 + memory.due 事件 + 二次 list 空（一次性）
        let n = b
            .fire_due_triggers(std::slice::from_ref(&m_active.id), now)
            .await
            .unwrap();
        assert_eq!(n, 1, "[{name}] fire 命中一行");
        assert!(
            b.list_due_triggers(now, 100).await.unwrap().is_empty(),
            "[{name}] fired_at 落账后不再进扫描面（一次性去重键）"
        );
        let fired_row = b.get_memory_quiet(&m_active.id).await.unwrap().unwrap();
        assert!(
            fired_row.fired_at.is_some(),
            "[{name}] fire 后 fired_at 可读回"
        );
        let evs = b.list_recent_events(10).await.unwrap();
        assert!(
            evs.iter()
                .any(|(_, kind, ..)| kind == crate::backend::MEMORY_DUE_EVENT_KIND),
            "[{name}] memory.due 事件落档"
        );
        // ⑤ ack：两字段归零 + memory.ack 事件 + 幂等 no-op。
        // 事件 actor = 传入调用者（ack 是人机消费确认——
        // REST human:<user> / MCP 会话用户名或 "agent"）；fire 的
        // actor 恒 "prospective" 系统常量（系统行为，两口径分流）
        let n = b.ack_trigger(&m_active.id, "t2-acker").await.unwrap();
        assert_eq!(n, 1, "[{name}] ack 归零一行");
        let acked = b.get_memory_quiet(&m_active.id).await.unwrap().unwrap();
        assert!(
            acked.trigger_at.is_none() && acked.fired_at.is_none(),
            "[{name}] ack 双置 NULL（行保留普通记忆化）"
        );
        assert_eq!(
            b.ack_trigger(&m_active.id, "t2-acker").await.unwrap(),
            0,
            "[{name}] 重复 ack no-op"
        );
        assert_eq!(
            b.ack_trigger(&m_plain.id, "t2-acker").await.unwrap(),
            0,
            "[{name}] 无 trigger 行 ack no-op"
        );
        let evs = b.list_recent_events(10).await.unwrap();
        assert!(
            evs.iter()
                .any(|(_, kind, ..)| kind == crate::backend::MEMORY_ACK_EVENT_KIND),
            "[{name}] memory.ack 事件落档（due→ack 成对可查）"
        );
        let ack_ev = evs
            .iter()
            .find(|(_, kind, ..)| kind == crate::backend::MEMORY_ACK_EVENT_KIND)
            .unwrap();
        assert_eq!(ack_ev.2, "t2-acker", "[{name}] ack 事件 actor=调用者");
        let due_ev = evs
            .iter()
            .find(|(_, kind, ..)| kind == crate::backend::MEMORY_DUE_EVENT_KIND)
            .unwrap();
        assert_eq!(
            due_ev.2, "prospective",
            "[{name}] fire 事件 actor 恒系统常量（不随 ack 联动漂移）"
        );
        // ⑥ stats：pending=1（m_pending 治理门内挂账）+ fired_24h（重挂
        // 一条 fire 验证；已 ack 的 m_active 被 trigger_at IS NULL 天然排除）
        let mut m2 = nm("第二条到期提醒");
        m2.trigger_at = Some(past.into());
        m2.status = MemoryStatus::Active;
        let m2 = b.add_memory(&m2).await.unwrap();
        b.fire_due_triggers(std::slice::from_ref(&m2.id), now)
            .await
            .unwrap();
        let (pending, fired) = b.prospective_stats(now).await.unwrap();
        assert_eq!(pending, 1, "[{name}] 挂账未触发计数（pending 行也计）");
        assert_eq!(fired, 1, "[{name}] 24h 窗口已触发未 ack 计数");
    }
}

/// 到期目录原语（消费面）：窗口谓词（超窗出局）/
/// ack 出局 / 挂账未触发行出局 / scope 段过滤（精确 + 尾星前缀）/
/// fired_at 升序（最老先呈现——待办队列语义，扫描侧「最老先触发」
/// 同构）/ limit 截断。双后端参数化（固定时钟——谓词边界不依赖墙钟，
/// T2 roundtrip 同款形态）。
#[tokio::test]
async fn fired_due_listing_dual() {
    let h = harness().await;
    for (name, b) in &h.cases {
        // 固定时钟（2026-12-02T00:00:00Z）：fire 时刻相对它取偏移
        let now = "2026-12-02T00:00:00Z";
        let mk = |scope: &str, body: &str| {
            let mut m = nm(body);
            m.scope = scope.into();
            m.trigger_at = Some("2020-01-01T00:00:00Z".into());
            m.status = MemoryStatus::Active;
            m
        };
        let w1 = b
            .add_memory(&mk("personal:hjx", "两小时前触发的原语测行"))
            .await
            .unwrap();
        let w2 = b
            .add_memory(&mk("personal:hjx", "半小时前触发的原语测行"))
            .await
            .unwrap();
        let old = b
            .add_memory(&mk("personal:hjx", "超窗的原语测行"))
            .await
            .unwrap();
        let acked = b
            .add_memory(&mk("personal:hjx", "已确认的原语测行"))
            .await
            .unwrap();
        // 三段子 scope（尾星前缀段的命中面——personal:hjx* 应命中）
        let sub = b
            .add_memory(&mk("personal:hjx:proj", "三段子 scope 的原语测行"))
            .await
            .unwrap();
        let star_out = b
            .add_memory(&mk("personal:other", "前缀段外的原语测行"))
            .await
            .unwrap();
        // 挂账未触发对照（不 fire——fired_at IS NULL 出局键）
        let _unfired = b
            .add_memory(&mk("personal:hjx", "挂账未触发的原语测行"))
            .await
            .unwrap();
        for (id, at) in [
            (&w1.id, "2026-12-01T22:00:00Z"),
            (&w2.id, "2026-12-01T23:30:00Z"),
            (&old.id, "2026-11-30T23:00:00Z"),
            (&acked.id, "2026-12-01T23:00:00Z"),
            (&sub.id, "2026-12-01T21:00:00Z"),
            (&star_out.id, "2026-12-01T22:30:00Z"),
        ] {
            b.fire_due_triggers(std::slice::from_ref(id), at)
                .await
                .unwrap();
        }
        b.ack_trigger(&acked.id, "t7-dual-acker").await.unwrap();

        // ① 24h 窗口 + 精确段：恰 w1/w2 升序（unfired/acked/超窗出局）
        let got = b
            .list_fired_triggers(now, 86_400, Some("personal:hjx"), 100)
            .await
            .unwrap();
        assert_eq!(
            got.iter().map(|m| m.id.clone()).collect::<Vec<_>>(),
            vec![w1.id.clone(), w2.id.clone()],
            "[{name}] 窗口内精确段行升序（ack/超窗/未触发出局）"
        );

        // ② 窗口收窄（90 分钟）：w1（2h 前触发）出局
        let got = b
            .list_fired_triggers(now, 5_400, Some("personal:hjx"), 100)
            .await
            .unwrap();
        assert_eq!(
            got.iter().map(|m| m.id.clone()).collect::<Vec<_>>(),
            vec![w2.id.clone()],
            "[{name}] 超窗出局（fired_at > now-window）"
        );

        // ③ 尾星前缀段：三段子 scope 行入列（personal:hjx* 子树命中；
        //    前缀段外的 personal:other 不入）
        let got = b
            .list_fired_triggers(now, 86_400, Some("personal:hjx*"), 100)
            .await
            .unwrap();
        assert_eq!(
            got.iter().map(|m| m.id.clone()).collect::<Vec<_>>(),
            vec![sub.id.clone(), w1.id.clone(), w2.id.clone()],
            "[{name}] 前缀段子树命中升序"
        );

        // ④ 无 scope 全库 + 48h 窗口：old 入列（升序首位）+ limit 截断
        let got = b.list_fired_triggers(now, 172_800, None, 3).await.unwrap();
        assert_eq!(
            got.iter().map(|m| m.id.clone()).collect::<Vec<_>>(),
            vec![old.id.clone(), sub.id.clone(), w1.id.clone()],
            "[{name}] 全库升序取前三（limit 截断保最老）"
        );
        let got = b
            .list_fired_triggers(now, 172_800, None, 100)
            .await
            .unwrap();
        assert_eq!(
            got.iter().map(|m| m.id.clone()).collect::<Vec<_>>(),
            vec![
                old.id.clone(),
                sub.id.clone(),
                w1.id.clone(),
                star_out.id.clone(),
                w2.id.clone(),
            ],
            "[{name}] 全库升序全量（ack 出局键贯穿）"
        );
    }
}

/// 窗口饱和钳：退化输入不 panic/不 Err——三重
/// 险面（chrono `Duration::seconds` 在 >9.22e15 直接 panic / `DateTime`
/// 减法安全域 ≈8.3e12 秒 / **PG TIMESTAMPTZ 下界 4713 BC（最紧，
/// 窗口 >~2.1e11 秒 encode Err）**）由 [`crate::backend::
/// MAX_DUE_WINDOW_SECS`] 钳 1e11 消除；钳后 cutoff 深过去 = 全量
/// 窗口语义（命中观察）。双后端参数化（u64::MAX = try_from 失败臂；
/// 9.3e15 = try_from 成功但超 Duration 域臂——审查实证的 panic 路径
/// 各锁一臂；PG 臂由本测试实跑暴露 encode 域并驱动钳值收窄）。
#[tokio::test]
async fn fired_due_window_saturated_no_panic() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let now = "2026-12-02T00:00:00Z";
        let mut m = nm("饱和窗口钳测行");
        m.trigger_at = Some("2020-01-01T00:00:00Z".into());
        m.status = MemoryStatus::Active;
        let m = b.add_memory(&m).await.unwrap();
        b.fire_due_triggers(std::slice::from_ref(&m.id), "2026-12-01T00:00:00Z")
            .await
            .unwrap();
        for window in [u64::MAX, 9_300_000_000_000_000u64] {
            let got = b
                .list_fired_triggers(now, window, Some("personal:hjx"), 100)
                .await
                .unwrap_or_else(|e| panic!("[{name}] window={window} 不应失败: {e}"));
            assert_eq!(got.len(), 1, "[{name}] 钳后全量窗口命中（window={window}）");
        }
    }
}
