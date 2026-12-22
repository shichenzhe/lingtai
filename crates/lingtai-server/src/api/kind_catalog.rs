//! 事件 kind 目录：审计浏览（类型标题 / 域分组）、Webhooks 订阅选择
//! （可选项清单）与采集面保留集共用的单点——每个可订阅的事件 kind 配
//! 所属域与中英标题。kind 值引用各域常量（与落库点同源）；标题是用户
//! 面文案，两种语言同表维护。`GET /api/events/kinds` 原样下发。

use super::admin::{
    PROJECT_TEAM_EVENT_DELETE, PROJECT_TEAM_EVENT_SET, SCOPE_META_EVENT_VISIBILITY_CHANGED,
    TEAM_EVENT_MEMBER_ADDED, TEAM_EVENT_MEMBER_REMOVED, TEAM_EVENT_MEMBER_ROLE_CHANGED,
};
use super::entities::{ENTITIES_EVENT_ALIAS_LINKED, ENTITIES_EVENT_ALIAS_UNLINKED};
use super::handoffs::{
    HANDOFF_DECLINED_EVENT, HANDOFF_EVENT_ACCEPTED, HANDOFF_EVENT_CANCELLED, HANDOFF_EVENT_DONE,
    HANDOFF_EVENT_REDIRECTED,
};
use super::team_project::{
    PROJECT_EVENT_CREATED, PROJECT_EVENT_DELETED, PROJECT_EVENT_UPDATED, TEAM_EVENT_CREATED,
    TEAM_EVENT_DELETED, TEAM_EVENT_UPDATED,
};
use super::users::{
    USER_EVENT_CREATED, USER_EVENT_DELETED, USER_EVENT_DISABLED, USER_EVENT_ENABLED,
    USER_EVENT_PROFILE_UPDATED, USER_EVENT_ROLE_CHANGED, USER_EVENT_TOKEN_RESET,
    USER_EVENT_TOKEN_REVOKED,
};

/// 一个事件 kind 的目录项：kind 线值 + 中英标题（标题进 UI，不进
/// 事件）。所属域不单存——**域 = kind 线值首段**（`team.created` →
/// `team`），由端点按约定下发。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub(crate) struct EventKindInfo {
    pub kind: &'static str,
    pub zh: &'static str,
    pub en: &'static str,
}

/// 事件域（kind 线值的首段；UI 下拉 / 多选的分组标题）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub(crate) struct EventDomainInfo {
    pub id: &'static str,
    pub zh: &'static str,
    pub en: &'static str,
}

/// 域表单源：UI 分组 + 采集面保留集（[`reserved_capture_domain`]）——加域即收紧 `POST /api/capture`。
pub(crate) const DOMAINS: &[EventDomainInfo] = &[
    EventDomainInfo {
        id: "memories",
        zh: "记忆",
        en: "Memory",
    },
    EventDomainInfo {
        id: "memory",
        zh: "提案与反馈",
        en: "Proposals & feedback",
    },
    EventDomainInfo {
        id: "conflicts",
        zh: "矛盾",
        en: "Conflicts",
    },
    EventDomainInfo {
        id: "settings",
        zh: "系统设置",
        en: "System settings",
    },
    EventDomainInfo {
        id: "monitor",
        zh: "监控",
        en: "Monitoring",
    },
    EventDomainInfo {
        id: "events",
        zh: "事件保留",
        en: "Event retention",
    },
    EventDomainInfo {
        id: "user",
        zh: "用户",
        en: "Users",
    },
    EventDomainInfo {
        id: "dream",
        zh: "提炼",
        en: "Refinement",
    },
    EventDomainInfo {
        id: "webhook",
        zh: "订阅",
        en: "Webhook",
    },
    EventDomainInfo {
        id: "entities",
        zh: "实体",
        en: "Entities",
    },
    EventDomainInfo {
        id: "team",
        zh: "团队",
        en: "Teams",
    },
    EventDomainInfo {
        id: "project",
        zh: "项目",
        en: "Projects",
    },
    EventDomainInfo {
        id: "scope_meta",
        zh: "范围可见性",
        en: "Scope visibility",
    },
    EventDomainInfo {
        id: "handoff",
        zh: "交接",
        en: "Handoffs",
    },
    EventDomainInfo {
        id: "transcripts",
        zh: "会话底账",
        en: "Transcripts",
    },
    EventDomainInfo {
        id: "ingest",
        zh: "采集",
        en: "Ingest",
    },
];

/// 采集域三事件（ingest_sched / CLI session ingest 落库；不在审计浏览
/// 白名单内，但 Webhooks 可订阅——故进目录）。
pub(crate) const INGEST_EVENT_SCAN: &str = "ingest.scan";
pub(crate) const INGEST_EVENT_IMAGES: &str = "ingest.images";
pub(crate) const INGEST_EVENT_SUMMARY: &str = "ingest.summary";

/// 事件 kind 目录（按域分组，组内保持落库常量声明序）。
pub(crate) const KIND_CATALOG: &[EventKindInfo] = &[
    // ---- memories 域 ----
    EventKindInfo {
        kind: lingtai_memory::events::EVENT_MEMORIES_ADDED,
        zh: "记忆待审核",
        en: "Memory pending review",
    },
    EventKindInfo {
        kind: lingtai_memory::events::EVENT_MEMORIES_APPROVED,
        zh: "记忆已批准",
        en: "Memory approved",
    },
    EventKindInfo {
        kind: lingtai_memory::events::EVENT_MEMORIES_INVALIDATED,
        zh: "记忆已失效",
        en: "Memories invalidated",
    },
    EventKindInfo {
        kind: lingtai_memory::events::EVENT_MEMORIES_ROLLED_BACK,
        zh: "记忆已回滚",
        en: "Memory rolled back",
    },
    // ---- memory 提案 / 反馈 / 到期域 ----
    EventKindInfo {
        kind: lingtai_memory::events::EVENT_MEMORY_EDIT_PROPOSED,
        zh: "编辑提案已提交",
        en: "Edit proposed",
    },
    EventKindInfo {
        kind: lingtai_memory::events::EVENT_MEMORY_EDIT_APPLIED,
        zh: "编辑提案已应用",
        en: "Edit applied",
    },
    EventKindInfo {
        kind: lingtai_memory::events::EVENT_MEMORY_DEPRECATE_PROPOSED,
        zh: "弃用提案已提交",
        en: "Deprecation proposed",
    },
    EventKindInfo {
        kind: lingtai_memory::events::EVENT_MEMORY_DEPRECATE_APPLIED,
        zh: "弃用提案已应用",
        en: "Deprecation applied",
    },
    // 种类已退役：目录项保留，旧事件仍可按种类筛选
    EventKindInfo {
        kind: lingtai_memory::events::EVENT_MEMORY_FEEDBACK,
        zh: "检索反馈",
        en: "Search feedback",
    },
    // 种类已退役：目录项保留，旧事件仍可按种类筛选
    EventKindInfo {
        kind: lingtai_memory::events::EVENT_MEMORY_EXPOSED,
        zh: "检索曝光",
        en: "Search exposure",
    },
    EventKindInfo {
        kind: lingtai_memory::events::EVENT_MEMORY_DUE,
        zh: "记忆到期",
        en: "Memory due",
    },
    EventKindInfo {
        kind: lingtai_memory::events::EVENT_MEMORY_ACK,
        zh: "到期已确认",
        en: "Due acknowledged",
    },
    // ---- conflicts 域 ----
    EventKindInfo {
        kind: lingtai_memory::events::EVENT_CONFLICT_OPENED,
        zh: "矛盾已登记",
        en: "Conflict opened",
    },
    EventKindInfo {
        kind: lingtai_memory::events::EVENT_CONFLICT_RESOLVED,
        zh: "矛盾已裁决",
        en: "Conflict resolved",
    },
    // ---- monitor / events 自审计域 ----
    EventKindInfo {
        kind: lingtai_memory::events::EVENT_MONITOR_ALERT,
        zh: "监控告警",
        en: "Monitor alert",
    },
    EventKindInfo {
        kind: lingtai_memory::events::EVENT_EVENTS_PRUNED,
        zh: "事件已清理",
        en: "Events pruned",
    },
    // ---- user 账号域 ----
    EventKindInfo {
        kind: USER_EVENT_CREATED,
        zh: "用户已创建",
        en: "User created",
    },
    EventKindInfo {
        kind: USER_EVENT_TOKEN_RESET,
        zh: "令牌已重置",
        en: "Token reset",
    },
    EventKindInfo {
        kind: USER_EVENT_DISABLED,
        zh: "用户已禁用",
        en: "User disabled",
    },
    EventKindInfo {
        kind: USER_EVENT_ENABLED,
        zh: "用户已启用",
        en: "User enabled",
    },
    EventKindInfo {
        kind: USER_EVENT_DELETED,
        zh: "用户已删除",
        en: "User deleted",
    },
    EventKindInfo {
        kind: USER_EVENT_ROLE_CHANGED,
        zh: "用户角色已变更",
        en: "User role changed",
    },
    EventKindInfo {
        kind: USER_EVENT_PROFILE_UPDATED,
        zh: "用户资料已更新",
        en: "Profile updated",
    },
    EventKindInfo {
        kind: USER_EVENT_TOKEN_REVOKED,
        zh: "令牌已吊销",
        en: "Token revoked",
    },
    EventKindInfo {
        kind: "user.ldap_login",
        zh: "LDAP 登录",
        en: "LDAP login",
    },
    EventKindInfo {
        kind: "user.token_issued",
        zh: "令牌已签发",
        en: "Token issued",
    },
    EventKindInfo {
        kind: "user.login_failed",
        zh: "登录失败",
        en: "Login failed",
    },
    EventKindInfo {
        kind: lingtai_store::backend::EVENT_USER_PURGED,
        zh: "用户数据已清除",
        en: "User data purged",
    },
    // ---- dream 域 ----
    EventKindInfo {
        kind: lingtai_dream::EVENT_DREAM_ENCODE,
        zh: "会话编码",
        en: "Transcript encoding",
    },
    // pass 已退役：目录项保留，旧事件靠它取标题
    EventKindInfo {
        kind: lingtai_dream::EVENT_DREAM_AUDIT,
        zh: "质量抽查",
        en: "Quality audit",
    },
    EventKindInfo {
        kind: lingtai_dream::EVENT_DREAM_UPGRADE,
        zh: "记忆升级",
        en: "Memory upgrade",
    },
    EventKindInfo {
        kind: lingtai_dream::EVENT_DREAM_MERGE,
        zh: "记忆归并",
        en: "Memory merge",
    },
    // pass 已退役：目录项保留，旧事件靠它取标题
    EventKindInfo {
        kind: lingtai_dream::EVENT_DREAM_DECAY,
        zh: "记忆衰减",
        en: "Memory decay",
    },
    EventKindInfo {
        kind: lingtai_dream::EVENT_DREAM_PROFILE,
        zh: "画像归纳",
        en: "Profile synthesis",
    },
    // pass 已退役：目录项保留，旧事件靠它取标题
    EventKindInfo {
        kind: lingtai_dream::EVENT_DREAM_LINK,
        zh: "记忆关联",
        en: "Memory linking",
    },
    EventKindInfo {
        kind: lingtai_dream::EVENT_DREAM_ENTITY,
        zh: "实体抽取",
        en: "Entity extraction",
    },
    // pass 已退役：目录项保留，旧事件靠它取标题
    EventKindInfo {
        kind: lingtai_dream::EVENT_DREAM_FEEDBACK,
        zh: "反馈学习",
        en: "Feedback learning",
    },
    EventKindInfo {
        kind: lingtai_dream::EVENT_DREAM_PROMOTE,
        zh: "记忆晋升",
        en: "Memory promotion",
    },
    // pass 已退役：目录项保留，旧事件靠它取标题
    EventKindInfo {
        kind: lingtai_dream::EVENT_DREAM_QUALITY,
        zh: "质量评估",
        en: "Quality scoring",
    },
    // ---- webhook 域 ----
    EventKindInfo {
        kind: "webhook.created",
        zh: "订阅已创建",
        en: "Webhook created",
    },
    EventKindInfo {
        kind: "webhook.updated",
        zh: "订阅已更新",
        en: "Webhook updated",
    },
    EventKindInfo {
        kind: "webhook.deleted",
        zh: "订阅已删除",
        en: "Webhook deleted",
    },
    EventKindInfo {
        kind: "webhook.replayed",
        zh: "订阅已回放",
        en: "Webhook replayed",
    },
    EventKindInfo {
        kind: "webhook.skipped",
        zh: "订阅投递已跳过",
        en: "Webhook delivery skipped",
    },
    EventKindInfo {
        kind: "webhook.disabled",
        zh: "订阅已自动停用",
        en: "Webhook auto-disabled",
    },
    // ---- entities 域 ----
    EventKindInfo {
        kind: ENTITIES_EVENT_ALIAS_LINKED,
        zh: "实体别名已关联",
        en: "Entity alias linked",
    },
    EventKindInfo {
        kind: ENTITIES_EVENT_ALIAS_UNLINKED,
        zh: "实体别名已解除",
        en: "Entity alias unlinked",
    },
    // ---- team / scope_meta 域 ----
    EventKindInfo {
        kind: TEAM_EVENT_MEMBER_ADDED,
        zh: "成员已加入团队",
        en: "Team member added",
    },
    EventKindInfo {
        kind: TEAM_EVENT_MEMBER_REMOVED,
        zh: "成员已移出团队",
        en: "Team member removed",
    },
    EventKindInfo {
        kind: TEAM_EVENT_MEMBER_ROLE_CHANGED,
        zh: "成员角色已变更",
        en: "Team member role changed",
    },
    EventKindInfo {
        kind: TEAM_EVENT_CREATED,
        zh: "团队已创建",
        en: "Team created",
    },
    EventKindInfo {
        kind: TEAM_EVENT_UPDATED,
        zh: "团队信息已更新",
        en: "Team updated",
    },
    EventKindInfo {
        kind: TEAM_EVENT_DELETED,
        zh: "团队已删除",
        en: "Team deleted",
    },
    EventKindInfo {
        kind: PROJECT_EVENT_CREATED,
        zh: "项目已创建",
        en: "Project created",
    },
    EventKindInfo {
        kind: PROJECT_EVENT_UPDATED,
        zh: "项目信息已更新",
        en: "Project updated",
    },
    EventKindInfo {
        kind: PROJECT_EVENT_DELETED,
        zh: "项目已删除",
        en: "Project deleted",
    },
    EventKindInfo {
        kind: PROJECT_TEAM_EVENT_SET,
        zh: "项目归属已设置",
        en: "Project team set",
    },
    EventKindInfo {
        kind: PROJECT_TEAM_EVENT_DELETE,
        zh: "项目归属已解除",
        en: "Project team removed",
    },
    EventKindInfo {
        kind: SCOPE_META_EVENT_VISIBILITY_CHANGED,
        zh: "范围可见性已变更",
        en: "Scope visibility changed",
    },
    // ---- handoff 域 ----
    EventKindInfo {
        kind: "handoff.created",
        zh: "交接单已创建",
        en: "Handoff created",
    },
    EventKindInfo {
        kind: HANDOFF_EVENT_ACCEPTED,
        zh: "交接单已接受",
        en: "Handoff accepted",
    },
    EventKindInfo {
        kind: HANDOFF_EVENT_DONE,
        zh: "交接单已完成",
        en: "Handoff completed",
    },
    EventKindInfo {
        kind: HANDOFF_EVENT_CANCELLED,
        zh: "交接单已取消",
        en: "Handoff cancelled",
    },
    EventKindInfo {
        kind: HANDOFF_EVENT_REDIRECTED,
        zh: "交接单已转派",
        en: "Handoff redirected",
    },
    EventKindInfo {
        kind: HANDOFF_DECLINED_EVENT,
        zh: "交接单已婉拒",
        en: "Handoff declined",
    },
    // ---- 系统设置域 ----
    EventKindInfo {
        kind: crate::llm_settings::SETTINGS_EVENT_UPDATED,
        zh: "系统设置已更新",
        en: "System settings updated",
    },
    // ---- transcripts 自审计域 ----
    EventKindInfo {
        kind: "transcripts.purged",
        zh: "会话底账已清理",
        en: "Transcripts purged",
    },
    // ---- ingest 域（审计浏览白名单外；Webhooks 可订阅） ----
    EventKindInfo {
        kind: INGEST_EVENT_SCAN,
        zh: "会话采集扫描",
        en: "Ingest scan",
    },
    EventKindInfo {
        kind: INGEST_EVENT_IMAGES,
        zh: "图片描述回填",
        en: "Image description backfill",
    },
    EventKindInfo {
        kind: INGEST_EVENT_SUMMARY,
        zh: "采集摘要",
        en: "Ingest summary",
    },
];

/// 采集面的保留事件域：kind 首段落在域表里即返回该域（服务端自有的事件
/// kind 全部在这些域里，采集入口据此拒绝 writer 冒写）。逐字节比对——
/// 区分大小写、不 trim，与各读面的匹配同口径；`transcript` 无点，不在域表里。
pub(crate) fn reserved_capture_domain(kind: &str) -> Option<&'static str> {
    kind.split('.')
        .next()
        .and_then(|head| DOMAINS.iter().map(|d| d.id).find(|id| *id == head))
}

/// 采集入口拒绝保留域 kind 的应答文案（协议层英文）：回显的 kind 截到
/// 64 个字符——它来自请求体（采集路由上限 64 MiB），错误正文不跟着放大。
pub(crate) fn reserved_capture_kind_msg(kind: &str, domain: &str) -> String {
    let mut shown: String = kind.chars().take(64).collect();
    if shown.chars().count() < kind.chars().count() {
        shown.push('…');
    }
    format!("kind uses a reserved event domain ({domain}): {shown}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::audit::AUDIT_KINDS;

    /// 目录 kind 值唯一（重复项会让下拉出现两个同名选项）。
    #[test]
    fn catalog_kinds_are_unique() {
        let mut kinds: Vec<&str> = KIND_CATALOG.iter().map(|k| k.kind).collect();
        kinds.sort_unstable();
        let dups: Vec<&str> = kinds
            .windows(2)
            .filter(|w| w[0] == w[1])
            .map(|w| w[0])
            .collect();
        assert!(dups.is_empty(), "目录 kind 重复：{dups:?}");
    }

    /// 目录无空标题（两个语言都要有——UI 按语言取值，空串等于上屏空白）。
    #[test]
    fn catalog_titles_are_non_empty() {
        for k in KIND_CATALOG {
            assert!(
                !k.zh.trim().is_empty() && !k.en.trim().is_empty(),
                "{:?} 缺标题",
                k.kind
            );
        }
        for d in DOMAINS {
            assert!(
                !d.zh.trim().is_empty() && !d.en.trim().is_empty(),
                "{:?} 缺标题",
                d.id
            );
        }
    }

    /// 每个目录项的域（= kind 线值首段）都在域表里（分组标题才对得上）；
    /// 域表无死项（没有目录项的域会让分组出现空组）。
    #[test]
    fn catalog_domains_cover_every_kind_prefix() {
        let ids: Vec<&str> = DOMAINS.iter().map(|d| d.id).collect();
        let mut used: Vec<&str> = KIND_CATALOG
            .iter()
            .filter_map(|k| k.kind.split('.').next())
            .collect();
        used.sort_unstable();
        used.dedup();
        let orphan: Vec<&&str> = ids.iter().filter(|id| !used.contains(id)).collect();
        assert!(orphan.is_empty(), "域表死项：{orphan:?}");
        for prefix in &used {
            assert!(ids.contains(prefix), "域 {prefix} 不在域表");
        }
    }

    /// 审计白名单 ⊆ 目录：审计页的每个类型都有标题，Webhook 选择器
    /// 不会漏掉任一可审计事件。
    #[test]
    fn audit_kinds_are_all_in_the_catalog() {
        let missing: Vec<&str> = AUDIT_KINDS
            .iter()
            .filter(|k| !KIND_CATALOG.iter().any(|c| c.kind == **k))
            .copied()
            .collect();
        assert!(missing.is_empty(), "审计白名单 kind 不在目录：{missing:?}");
    }

    /// 中文标题里没有通用译名的专有名词（协议 / 产品名）——登记在此，
    /// 其余拉丁字母一律视为中英混排。
    const ZH_PROPER_NOUNS: &[&str] = &["LDAP"];

    /// 中文标题不中英混排：下拉与多选里按语言只显示一种（zh 值去掉登记
    /// 的专有名词后不得再含拉丁字母）。
    #[test]
    fn catalog_zh_titles_do_not_mix_languages() {
        let bad: Vec<(&str, &str)> = KIND_CATALOG
            .iter()
            .map(|k| (k.kind, k.zh))
            .chain(DOMAINS.iter().map(|d| (d.id, d.zh)))
            .filter(|(_, zh)| {
                let rest = ZH_PROPER_NOUNS
                    .iter()
                    .fold((*zh).to_string(), |s, w| s.replace(w, ""));
                rest.chars().any(|c| c.is_ascii_alphabetic())
            })
            .collect();
        assert!(bad.is_empty(), "中文标题中英混排：{bad:?}");
    }

    /// 采集面的保留域 = 域表全表：每个域 id 都命中（裸域名 / 带动作）。
    #[test]
    fn reserved_capture_domain_covers_every_domain() {
        for d in DOMAINS {
            assert_eq!(
                reserved_capture_domain(d.id),
                Some(d.id),
                "裸域名 {:?}",
                d.id
            );
            let dotted = format!("{}.probe", d.id);
            assert_eq!(reserved_capture_domain(&dotted), Some(d.id), "{dotted}");
        }
    }

    /// 不在域表里的首段不保留：`transcript`（无点）与 writer 自有 kind
    /// （无点 / 带点）放行；形似值（大小写、前导空白）不折叠、照样放行。
    #[test]
    fn reserved_capture_domain_leaves_writer_kinds_alone() {
        for free in [
            "transcript",
            "hook",
            "note",
            "tool.x",
            "memories2.x",
            "",
            ".x",
        ] {
            assert_eq!(reserved_capture_domain(free), None, "{free:?}");
        }
        for lookalike in ["Memories.rolled_back", " memories.rolled_back"] {
            assert_eq!(reserved_capture_domain(lookalike), None, "{lookalike:?}");
        }
    }

    /// `capture_event` 的调用点唯一、引用点恰两处（serve 的采集 handler——保留域的
    /// 判定在那里）：别名导入、函数值、再导出即红。这是文本绊线——绕开它直接
    /// 写 events 的路径、`crates/*/tests` 与 `examples/` 都不在扫描面里。
    #[test]
    fn capture_event_has_a_single_production_call_site() {
        fn rs_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for entry in std::fs::read_dir(dir).expect("read_dir") {
                let path = entry.expect("entry").path();
                if path.is_dir() {
                    rs_files(&path, out);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    out.push(path);
                }
            }
        }
        fn hit(crates: &std::path::Path, f: &std::path::Path, n: usize) -> Option<String> {
            (n > 0).then(|| format!("{}×{n}", f.strip_prefix(crates).expect("前缀").display()))
        }
        let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates");
        let mut files = Vec::new();
        for entry in std::fs::read_dir(&crates).expect("read_dir") {
            let src = entry.expect("entry").path().join("src");
            if src.is_dir() {
                rs_files(&src, &mut files);
            }
        }
        files.sort();
        // 两根针都在运行时拼——源码里不出现连续字面量，本文件不把自己数进去
        let call = ["capture_", "event("].concat();
        let name = ["capture_", "event"].concat();
        // 引用形态 = 名字后面既不是左括号（那是调用）也不是标识符字符（那是别的名字）
        let bare = |l: &str| {
            l.match_indices(name.as_str())
                .filter(|(i, _)| {
                    l.as_bytes()
                        .get(i + name.len())
                        .is_none_or(|&b| !(b == b'(' || b == b'_' || b.is_ascii_alphanumeric()))
                })
                .count()
        };
        let mut calls = Vec::new();
        let mut refs = Vec::new();
        for f in &files {
            let src = std::fs::read_to_string(f).expect("read_to_string");
            if let Some(h) = hit(&crates, f, src.matches(call.as_str()).count()) {
                calls.push(h);
            }
            // 引用只数代码行——`//` 起头的注释行不算
            let n = src
                .lines()
                .filter(|l| !l.trim_start().starts_with("//"))
                .map(bare)
                .sum::<usize>();
            if let Some(h) = hit(&crates, f, n) {
                refs.push(h);
            }
        }
        assert_eq!(
            calls,
            [
                "lingtai-mcp/src/direct.rs×1",
                "lingtai-server/src/api/memories.rs×1"
            ]
        );
        assert_eq!(
            refs,
            [
                "lingtai-mcp/src/lib.rs×1",
                "lingtai-server/src/api/memories.rs×1"
            ]
        );
    }

    /// 拒绝文案点名域与 kind；回显的 kind 截到 64 个字符——它来自请求体
    /// （采集路由上限 64 MiB），错误正文不跟着放大。
    #[test]
    fn reserved_capture_kind_msg_names_domain_and_truncates_kind() {
        let msg = reserved_capture_kind_msg("memories.rolled_back", "memories");
        assert_eq!(
            msg,
            "kind uses a reserved event domain (memories): memories.rolled_back"
        );

        let long = format!("memories.{}", "x".repeat(300));
        let msg = reserved_capture_kind_msg(&long, "memories");
        let head: String = long.chars().take(64).collect();
        assert_eq!(
            msg,
            format!("kind uses a reserved event domain (memories): {head}…")
        );

        // 截断的两个边界值：恰 64 个字符原样回显、不补省略号；第 65 个字符起补
        let exact = format!("memories.{}", "x".repeat(55));
        assert_eq!(exact.chars().count(), 64, "夹具自检");
        assert_eq!(
            reserved_capture_kind_msg(&exact, "memories"),
            format!("kind uses a reserved event domain (memories): {exact}")
        );
        let one_over = format!("{exact}y");
        assert_eq!(
            reserved_capture_kind_msg(&one_over, "memories"),
            format!("kind uses a reserved event domain (memories): {exact}…")
        );
    }
}
