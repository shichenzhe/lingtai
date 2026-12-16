//! subscriptions/listen 的轮询循环（O-4 裁定游标轮询——webhook 同构
//! 原语）；入口 [`listen`] 由 `ServerHandler::listen` 转调。

use rmcp::model::ErrorData;
use rmcp::service::SubscriptionContext;

use super::{MemServer, event_memory_ids, is_supply_relevant_kind, skill_uri};

use std::time::Duration;

/// subscriptions/listen 事件循环：每 1s `list_events_since`
/// 游标增量拉取，supply-relevant kind 命中**且过供给面可见性门**（见
/// 下方 F-2 块）→ `notify_resource_list_changed`；accepted filter 含
/// resourceSubscriptions 时按事件 payload 记忆 id（提取面见
/// [`event_memory_ids`]——三键域）↔ skill URI 映射推
/// `notify_resource_updated`（缺省「等 cancelled」的兑现点替换）。
/// 批内通知序 = list_changed 先于 resource_updated（Minor-5：新批准+
/// 已订阅 URI 场景客户端先见列表变化再见内容更新）。退出 =
/// `context.cancelled()`（select! 臂；客户端断连时 tower 层取消
/// request ct / drop 本 future——DropGuard 收尾，两路同收敛）。
///
/// 读失败退避（[`PollBackoff`]）：游标读或供给面读失败的那一跳不计
/// （游标不动），下一跳的间隔逐跳翻倍（1→2→4…→60 秒封顶），读成功
/// 一跳即归位 1 秒——底账持续读不出（如事件表有坏行、读面
/// fail-closed）时不再每秒重试、每秒一条 warn；退避等待随时被
/// `cancelled()` 打断，断连不受影响。
///
/// 身份链闭合 + 供给面可见性门：
/// - 可见性门每批按订阅者身份取授权门（与 skills/list 四方法同口径——
///   不读身份的话任何 authed 客户端都收全域四 kind 通知，跨租户
///   可见性泄露面）；
/// - 无承诺位且无 per-URI 订阅 → 短路只等取消（终审 Minor-2：轮询
///   纯空转形态收口）；
/// - 提取面限四 kind（终审 Minor-4：非内容事件的
///   memory_id 不再触发通知——游标推进按批末 scan 位覆盖全事件，
///   不漏位，见下方 F-2b 块）；
/// - 每批惰性取订阅者供给面（[`Self::supply_skills`]）作可见性门：
///   提取 id ∩ face ≠ ∅ 才产通知（空 face / 全不可见批 = 零帧）。
///
/// 游标推进 = scan 位优先：[`MemoryBackend::list_
/// events_since`] 返回 `(rows, scan)` 二元组——rest 形态 scan = 路由
/// **原始扫描位**（rows 经 kind 过滤，scan 越过白名单外区，轮询排水
/// 收敛不钝滞）；direct 形态 scan 恒 = rows 批尾（可观察行为不变）。
/// scan 缺位回退 rows 批尾，再缺位（空批）cursor 不动。
///
/// 与 brief 草案的出入（记档）：
/// ① **游标锚定翻页到尾**——草案 `list_events_since(None, 1)` 取
///   `evs.last()` 拿到的是**头**（该原语 ASC 从头，limit=1 返回最旧
///   事件），cursor 锚在头而非尾，首批必推全量历史，与其注释「只推
///   订阅后新事件」自相矛盾。改 500/批翻页（与 REST /api/events 上限
///   同窗）到尾（批 < limit 即尾）；backend Err（rest 面传输错等
///   ——批 11 起零缺省实现，未覆盖形态编译期即失败）→
///   退化 None（首批推全量历史，幂等无害——草案同语义容忍）。
/// ② **list_changed 按批去重**——草案逐事件发：一批 200 命中即 200
///   帧重复通知；list_changed 是边沿触发语义，重发零信息量，批末至
///   多一帧。
pub(crate) async fn listen(srv: &MemServer, context: SubscriptionContext) -> Result<(), ErrorData> {
    // 订阅者的身份：可见性门每批按它重取授权门（与 skills/list 四方法
    // 同口径——普通用户只见可见行，超管与无身份全库）。
    let identity = MemServer::identity_from_request(context.request_context());
    // accepted filter 两个承诺面（ack 时刻固定——rmcp establish 单次
    // 协商；sink 侧按同集闸门双保险一致）。clone 出循环外持有；
    // list_changed 承诺位用于 Minor-4 预闸（per-URI-only 订阅者不产
    // 注定失败的帧与 warn）。
    let list_changed_promised = context.accepted().resources_list_changed == Some(true);
    let uri_subscribed: Vec<String> = context
        .accepted()
        .resource_subscriptions
        .clone()
        .unwrap_or_default();
    if !list_changed_promised && uri_subscribed.is_empty() {
        // 无承诺位且无 per-URI 订阅：listen 无任
        // 何可发通知面——轮询纯空转，只等取消即收口。
        context.cancelled().await;
        return Ok(());
    }
    // 游标锚定：翻页到当前尾 event id（只推订阅后新事件）。空库首
    // 批即空 → cursor 恒 None = 从头（无历史可漏）；锚定与并发写入
    // 天然竞态——锚点快照后的新事件由轮询增量补齐（边界件至多迟
    // 一跳，advisory 语义无损）。
    const ANCHOR_PAGE: u32 = 500;
    let mut cursor: Option<String> = None;
    loop {
        let (evs, scan) = match srv
            .backend
            .list_events_since(cursor.as_deref(), ANCHOR_PAGE)
            .await
        {
            // Err → cursor 恒 None（全量历史首批；rest 面传输错等
            // 路径——批 11 起零缺省实现，未覆盖形态编译期即失败；
            // Minor-2：warn 对齐轮询圈——退化语义非静默）
            Err(e) => {
                tracing::warn!(error = %e, "订阅游标锚定读失败：退化为首批全量");
                break;
            }
            Ok(pair) => pair,
        };
        // 锚定取 scan 位——rest 形态 scan = 路由原始
        // 批尾（过滤批上锚点也落在真扫描位，不锚在幸存行尾）；direct
        // 形态 scan 恒 = rows 批尾，行为不变。scan 缺位（空原始批）→
        // 回退 rows 批尾（direct 同值）→ 再缺位（空库）cursor 保持
        // None = 从头。
        if let Some(c) = scan.or_else(|| evs.last().map(|e| e.id.clone())) {
            cursor = Some(c);
        }
        if evs.len() < ANCHOR_PAGE as usize {
            break;
        }
    }
    let mut backoff = PollBackoff::new();
    loop {
        tokio::select! {
            () = context.cancelled() => return Ok(()),
            _ = tokio::time::sleep(backoff.delay()) => {
                let (evs, scan) = match srv
                    .backend
                    .list_events_since(cursor.as_deref(), 200)
                    .await
                {
                    Ok(pair) => pair,
                    Err(e) => {
                        backoff.fail();
                        tracing::warn!(error = %e, delay_secs = backoff.delay().as_secs(), "订阅游标读失败：本跳跳过");
                        continue;
                    }
                };
                // 批内提取：提取面限四 kind（Minor-4
                // ——非内容事件的 memory_id 不再触发通知）
                // ；游标推进见批末 scan 位赋值（覆盖全事件，不漏位）。
                let mut extracted: Vec<String> = Vec::new();
                for ev in &evs {
                    if is_supply_relevant_kind(&ev.kind) {
                        extracted.extend(event_memory_ids(&ev.payload));
                    }
                }
                // 批内双收集（Minor-5）：list_changed 先于 resource_updated
                // 发出——新批准+已订阅 URI 场景客户端先见列表变化再见
                // 内容更新；updated 去重防同批多事件重复帧。
                //
                // 可见性门：每批惰性取订阅者供给面
                // （extracted 非空才 fetch——无四 kind 提取的批零 fetch
                // 零开销；提取出 id 而全数落空键的批与零帧同效，跳过
                // fetch 无观察差）。提取 id ∩ face ≠ ∅ 才产通知——空
                // face 或全不可见批 = 零帧（list_changed 与 updated 同
                // 门）；URI 只能来自 list_skills ≤100 面，face 外 id
                // 不推自洽（>200 窗口外同理）。Err 降级 warn + 本跳
                // 跳过并退避（游标未动，下跳重试——与游标读失败同退化语义）。
                let mut list_changed = false;
                let mut updated: Vec<String> = Vec::new();
                if !extracted.is_empty() {
                    // 授权门每批重取：成员或档位变更后最迟下一跳生效
                    let view = match srv.access(&identity).await {
                        Ok(guard) => guard.scope_view(),
                        Err(e) => {
                            backoff.fail();
                            tracing::warn!(error = %e, delay_secs = backoff.delay().as_secs(), "订阅批授权门读失败：本跳跳过");
                            continue;
                        }
                    };
                    let face: std::collections::HashSet<String> =
                        match srv.supply_skills(view.as_ref()).await {
                            Ok(supply) => supply.into_iter().map(|(m, _)| m.id).collect(),
                            Err(e) => {
                                backoff.fail();
                                tracing::warn!(error = %e, delay_secs = backoff.delay().as_secs(), "订阅批供给面读失败：本跳跳过");
                                continue;
                            }
                        };
                    for mid in &extracted {
                        if !face.contains(mid) {
                            continue;
                        }
                        list_changed = true;
                        // resourceSubscriptions：payload 记忆 id（三键域
                        // 提取面）↔ skill://lingtai-<id>/
                        // SKILL.md（skill_uri 单点）
                        let uri = skill_uri(mid);
                        if uri_subscribed.contains(&uri) && !updated.contains(&uri) {
                            updated.push(uri);
                        }
                    }
                }
                // 通知发送失败（闸门拒绝/断流）→ log 后继续循环、游标
                // 照推——订阅是 advisory 面无投递保证（与 webhook 的
                // 重试语义有意分径：断流由 cancelled 臂/断连 drop 收
                // 敛，重订阅重置游标，漏推无累积）。Minor-4：未承诺
                // resourcesListChanged 的订阅（per-URI-only）预闸跳过
                // ——sink 必拒（NotificationNotAccepted），省帧省 warn。
                if list_changed && list_changed_promised
                    && let Err(e) = context.sink().notify_resource_list_changed().await {
                        tracing::warn!(error = %e, "resource_list_changed 推送失败：本跳跳过");
                    }
                for uri in &updated {
                    if let Err(e) = context.sink().notify_resource_updated(uri).await {
                        tracing::warn!(error = %e, uri = %uri,
                            "resource_updated 推送失败：本条跳过");
                    }
                }
                // 游标推进 = scan 位优先：rest 形态
                // scan = 路由**原始扫描位**（rows 经 kind 过滤，scan 越
                // 过白名单外区——每秒 200 raw 行排水，busy 部署收敛，
                // 不再钝滞在幸存行尾）；direct 形态 scan 恒 = rows 批尾
                // （可观察行为不变）。scan 缺位回退 rows 批尾；两者皆
                // 缺（空原始批）cursor 不动。推进置于通知判定之后——
                // face 读失败 continue 路径游标未动、下跳重试（与本跳
                // 跳过语义一致）；通知发送失败不影响推进（advisory 面
                // 游标照推，原口径不变）。读成功一跳——退避归位。
                backoff.reset();
                if let Some(c) = scan.or_else(|| evs.last().map(|e| e.id.clone())) {
                    cursor = Some(c);
                }
            }
        }
    }
}

/// 订阅轮询的失败退避：连续失败的跳间隔逐跳翻倍（1→2→4…秒，60 秒
/// 封顶），成功一跳归位 1 秒——底账持续读不出时不再每秒重试。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PollBackoff(Duration);

impl PollBackoff {
    /// 封顶间隔：底账持续不可读时每分钟探一次。
    pub(crate) const CAP: Duration = Duration::from_secs(60);
    /// 起始间隔，也是读成功后的归位点。
    const BASE: Duration = Duration::from_secs(1);

    pub(crate) fn new() -> Self {
        Self(Self::BASE)
    }

    /// 当前跳间隔。
    pub(crate) fn delay(&self) -> Duration {
        self.0
    }

    /// 记一次失败：间隔翻倍，封顶 [`Self::CAP`]。
    pub(crate) fn fail(&mut self) {
        self.0 = Self::CAP.min(self.0.saturating_mul(2));
    }

    /// 记一次成功：间隔归位。
    pub(crate) fn reset(&mut self) {
        self.0 = Self::BASE;
    }
}
