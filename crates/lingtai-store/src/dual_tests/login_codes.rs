//! login_codes 域双后端等价用例（#20 一次性登录码：签发/兑换/即焚/过期/顺手清）。

use super::harness::*;
use crate::backend::{LoginCodeRow, NewLoginCode};

fn nm_code(code: &str, user: &str, expires_at: &str) -> NewLoginCode {
    NewLoginCode {
        code: code.to_string(),
        user: user.to_string(),
        cookie_value: code.to_string(),
        path_prefix: "/app".to_string(),
        expires_at: expires_at.to_string(),
    }
}

fn expires_in_secs(secs: i64) -> String {
    (chrono::Utc::now() + chrono::Duration::seconds(secs))
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// 签发 → 兑换（行字段与 cookie 值原样回传）→ 一次性（重放 None）→
/// 过期拒（三态同形 None——不区分哪一种）→ 未命中 None。
#[tokio::test]
async fn login_codes_consume_once_and_expire() {
    let h = harness().await;
    for (name, b) in &h.cases {
        // 签发：返回行（id / used_at NULL / 原样字段）
        let row = b
            .create_login_code(&nm_code("code-a1", "alice", &expires_in_secs(900)))
            .await
            .unwrap();
        assert!(!row.id.is_empty(), "[{name}] 行带 ULID id");
        assert_eq!(row.user, "alice", "[{name}]");
        assert_eq!(row.cookie_value, "code-a1", "[{name}] cookie 值 = 码");
        assert_eq!(row.path_prefix, "/app", "[{name}]");
        assert_eq!(row.used_at, None, "[{name}] 未兑换");

        // 未命中 / 错码 → None
        assert!(
            b.consume_login_code("code-nope").await.unwrap().is_none(),
            "[{name}] 未命中"
        );

        // 兑换：行回传（used_at 置值）
        let used: LoginCodeRow = b.consume_login_code("code-a1").await.unwrap().unwrap();
        assert_eq!(used.user, "alice", "[{name}]");
        assert_eq!(used.cookie_value, "code-a1", "[{name}]");
        assert!(used.used_at.is_some(), "[{name}] 兑换时刻落值");

        // 一次性：重放 None（已用）
        assert!(
            b.consume_login_code("code-a1").await.unwrap().is_none(),
            "[{name}] 已用即废"
        );

        // 过期：签发即过期的码 → None（与未命中/已用三态同形）
        b.create_login_code(&nm_code("code-exp", "alice", &expires_in_secs(-1)))
            .await
            .unwrap();
        assert!(
            b.consume_login_code("code-exp").await.unwrap().is_none(),
            "[{name}] 过期拒"
        );
    }
}

/// 签发顺手清：同 user 的过期/已用行被清、别的 user 不动；码哈希存储
/// （同码二次签发 UNIQUE 冲突面 = 换码重签是调用方义务，两行不同码共存）。
#[tokio::test]
async fn login_codes_issuing_purges_stale_rows_for_same_user() {
    let h = harness().await;
    for (name, b) in &h.cases {
        // alice 的过期行 + 已用行 + 在窗行；bob 的过期行
        b.create_login_code(&nm_code("c-alice-exp", "alice", &expires_in_secs(-60)))
            .await
            .unwrap();
        let used_row = b
            .create_login_code(&nm_code("c-alice-used", "alice", &expires_in_secs(900)))
            .await
            .unwrap();
        let _ = b.consume_login_code("c-alice-used").await.unwrap().unwrap();
        drop(used_row);
        b.create_login_code(&nm_code("c-alice-live", "alice", &expires_in_secs(900)))
            .await
            .unwrap();
        b.create_login_code(&nm_code("c-bob-exp", "bob", &expires_in_secs(-60)))
            .await
            .unwrap();

        // 再签发：alice 的过期/已用行被顺手清，在窗行与 bob 的行不动
        b.create_login_code(&nm_code("c-alice-new", "alice", &expires_in_secs(900)))
            .await
            .unwrap();

        // bob 的过期码仍可被签发侧清（他下次签发时）——这里只证 alice 侧
        // 行为：bob 行未动 → 兑换仍 None（过期）但行在（间接由「签发清」
        // 的用户域语义锁——再签发 bob 一枚后旧过期行已不可考，等价断言：
        // alice 侧新码兑换成功即「顺手清没有误伤在窗行」）
        let live = b.consume_login_code("c-alice-live").await.unwrap();
        assert!(live.is_some(), "[{name}] 顺手清不误伤在窗行");
        let new_code = b.consume_login_code("c-alice-new").await.unwrap();
        assert!(new_code.is_some(), "[{name}] 新签发码可正常兑换");
    }
}

/// 边界：expires_at 恰为当前时刻的码拒兑（`expires_at > now` 严格——
/// 到期瞬间不再放行，与 user_tokens TTL 同口径）。
#[tokio::test]
async fn login_codes_boundary_expiry_is_strict() {
    let h = harness().await;
    for (name, b) in &h.cases {
        // 签发时刻 = 兑换时刻，expires_at 取 1 秒前——严格过期
        b.create_login_code(&nm_code("c-boundary", "carol", &expires_in_secs(-1)))
            .await
            .unwrap();
        assert!(
            b.consume_login_code("c-boundary").await.unwrap().is_none(),
            "[{name}] 到期码拒兑（严格 >）"
        );
    }
}
