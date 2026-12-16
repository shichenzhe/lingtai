//! handoffs 域 DAO（pg 侧真体）。镜像：`sqlite/handoffs.rs`
use super::*;

impl PgStore {
    /// PG 建交接单（sqlite 同形）：服务端生成小写 ULID id 与 `created_at`
    /// （纳秒定宽 RFC3339），初态 `pending`。写入校验
    /// [`ensure_handoff_input`]（backend.rs 两后端共用）；`parent_handoff_id`
    /// 有值时目标行必须在场、`to_team` 有值时目标团队必须注册（花名册行
    /// ∨ scope_meta 行——悬空 → `Invalid`——先查后插，FK 约束作库级
    /// 兜底；交接单无删除口、parent 行不消失，检查后间隙仅理论存在）。
    pub(crate) async fn create_handoff(&self, h: &NewHandoff) -> anyhow::Result<HandoffRecord> {
        ensure_handoff_input(h)?;
        let id = new_ulid();
        let now = ts_str(&Utc::now());
        if let Some(pid) = &h.parent_handoff_id {
            let present = sqlx::query("SELECT 1 FROM handoffs WHERE id = $1")
                .bind(pid)
                .fetch_optional(&self.pool)
                .await
                .context("check handoff parent presence")?;
            if present.is_none() {
                return Err(CoreError::Invalid(format!(
                    "handoff parent {pid} 不存在（parent 悬空拒绝）"
                ))
                .into());
            }
        }
        if let Some(team) = h.to_team.as_deref() {
            // 存在判据 = 花名册行 ∨ scope_meta 行（serve teams_list 的根
            // 集合同源——空团队是合法注册形态，只查花名册会漏）
            let present = sqlx::query(
                "SELECT 1 WHERE EXISTS (SELECT 1 FROM team_members WHERE team = $1)
                        OR EXISTS (SELECT 1 FROM scope_meta WHERE scope = $1)",
            )
            .bind(team)
            .fetch_optional(&self.pool)
            .await
            .context("check handoff to_team presence")?;
            if present.is_none() {
                return Err(CoreError::Invalid(format!(
                    "handoff to_team {team} 不存在（团队悬空拒绝）"
                ))
                .into());
            }
        }
        sqlx::query(
            "INSERT INTO handoffs (id, from_user, from_machine, from_agent, to_user, \
                 to_machine, to_agent, note, docs, memory_snapshots, session_refs, \
                 parent_handoff_id, status, created_at, accepted_at, closed_at, to_team)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, 'pending', $13, NULL, NULL, $14)",
        )
        .bind(&id)
        .bind(&h.from_user)
        .bind(&h.from_machine)
        .bind(&h.from_agent)
        .bind(&h.to_user)
        .bind(&h.to_machine)
        .bind(&h.to_agent)
        .bind(serde_json::to_string(&h.note)?)
        .bind(serde_json::to_string(&h.docs)?)
        .bind(serde_json::to_string(&h.memory_snapshots)?)
        .bind(serde_json::to_string(&h.session_refs)?)
        .bind(&h.parent_handoff_id)
        .bind(&now)
        .bind(&h.to_team)
        .execute(&self.pool)
        .await
        .context("insert handoff")?;
        Ok(HandoffRecord {
            id,
            from_user: h.from_user.clone(),
            from_machine: h.from_machine.clone(),
            from_agent: h.from_agent.clone(),
            to_user: h.to_user.clone(),
            to_machine: h.to_machine.clone(),
            to_agent: h.to_agent.clone(),
            to_team: h.to_team.clone(),
            note: h.note.clone(),
            docs: h.docs.clone(),
            memory_snapshots: h.memory_snapshots.clone(),
            session_refs: h.session_refs.clone(),
            parent_handoff_id: h.parent_handoff_id.clone(),
            status: HandoffStatus::Pending,
            created_at: now,
            accepted_at: None,
            closed_at: None,
        })
    }

    /// PG 按 id 原样读交接单（sqlite 同形）：JSON 列解析失败 → 数据损坏
    /// `CoreError::Invalid`（tags/sources 先例——[`row_to_handoff`]）。
    pub(crate) async fn get_handoff(&self, id: &str) -> anyhow::Result<Option<HandoffRecord>> {
        let row = sqlx::query(&format!(
            "SELECT {HANDOFF_COLS} FROM handoffs WHERE id = $1"
        ))
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .context("get handoff")?;
        row.map(|r| row_to_handoff(&r)).transpose()
    }

    /// PG 用户向交接单列表（sqlite 同形）：方向过滤（[`handoff_direction_sql`]
    /// ，含池单支）+ 状态过滤（[`handoff_status_pg_sql`]——起始偏移随池单
    /// 支插参动态计算），确定性排序 `created_at DESC, id ASC`——
    /// `COLLATE "C"` 显式字节序（list_project_team 先例：PG 缺省排序随
    /// 库 locale 走，显式 C 序使两后端对同一行集给同一顺序，与 SQLite
    /// BINARY 同口径）。
    pub(crate) async fn list_handoffs(
        &self,
        user: &str,
        my_teams: &[String],
        direction: &str,
        statuses: &[HandoffStatus],
    ) -> anyhow::Result<Vec<HandoffRecord>> {
        let (dir_sql, pool_args) = handoff_direction_sql(direction, my_teams)?;
        let status_sql = handoff_status_pg_sql(statuses, 2 + pool_args);
        let sql = format!(
            "SELECT {HANDOFF_COLS} FROM handoffs WHERE {dir_sql}{status_sql} \
             ORDER BY created_at COLLATE \"C\" DESC, id COLLATE \"C\" ASC"
        );
        let mut q = sqlx::query(&sql).bind(user);
        // 池单支省略时（out 向 / 零团队）不绑 my_teams（PG 扩展协议
        // 占位稠密要求——多余绑定即报错）
        if pool_args > 0 {
            for t in my_teams {
                q = q.bind(t);
            }
        }
        for s in statuses {
            q = q.bind(s.as_str());
        }
        let rows = q.fetch_all(&self.pool).await.context("list handoffs")?;
        rows.iter().map(row_to_handoff).collect()
    }

    /// PG 全量交接单列表（超管面，sqlite 同形）：无 user 过滤，状态过滤
    /// 与排序同 [`Self::list_handoffs`]。调用方（serve）负责超管鉴权。
    pub(crate) async fn list_handoffs_all(
        &self,
        statuses: &[HandoffStatus],
    ) -> anyhow::Result<Vec<HandoffRecord>> {
        let status_sql = handoff_status_pg_sql(statuses, 1);
        // 状态过滤缺位时去掉前导 AND
        let where_sql = if status_sql.is_empty() {
            String::new()
        } else {
            format!(
                " WHERE{}",
                status_sql.strip_prefix(" AND").unwrap_or(&status_sql)
            )
        };
        let sql = format!(
            "SELECT {HANDOFF_COLS} FROM handoffs{where_sql} \
             ORDER BY created_at COLLATE \"C\" DESC, id COLLATE \"C\" ASC"
        );
        let mut q = sqlx::query(&sql);
        for s in statuses {
            q = q.bind(s.as_str());
        }
        let rows = q.fetch_all(&self.pool).await.context("list handoffs all")?;
        rows.iter().map(row_to_handoff).collect()
    }

    /// PG 状态机转移（sqlite 同形）：先读现态（缺行 → `CoreError::NotFound`），
    /// 非法转移 → `CoreError::Invalid`（serve 转 409）；再条件 UPDATE
    /// （`WHERE status = 转移前值`）原子判定并发侧写，accepted 封
    /// accepted_at、done/cancelled 封 closed_at。`actor` 不落库（表无
    /// actor 列，审计面由 serve 的事件流决定）。
    pub(crate) async fn set_handoff_status(
        &self,
        id: &str,
        to: HandoffStatus,
        _actor: &str,
    ) -> anyhow::Result<HandoffRecord> {
        let now = ts_str(&Utc::now());
        let mut tx = self
            .pool
            .begin()
            .await
            .context("begin tx for set_handoff_status")?;
        let cur_s: String = sqlx::query("SELECT status FROM handoffs WHERE id = $1")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await
            .context("read handoff status")?
            .ok_or_else(|| CoreError::NotFound(format!("handoff {id}")))?
            .try_get(0)
            .context("decode handoff status")?;
        let cur = HandoffStatus::parse(&cur_s)
            .ok_or_else(|| CoreError::Invalid(format!("bad handoff status: {cur_s}")))?;
        if !handoff_transition_legal(cur, to) {
            return Err(CoreError::Invalid(format!(
                "handoff {id} 状态机拒绝：{} → {} 非法转移\
                 （pending→accepted→done；pending/accepted→cancelled）",
                cur.as_str(),
                to.as_str()
            ))
            .into());
        }
        let n = sqlx::query(
            "UPDATE handoffs SET status = $2::text, \
               accepted_at = CASE WHEN $2::text = 'accepted' THEN $3::text ELSE accepted_at END, \
               closed_at = CASE WHEN $2::text IN ('done', 'cancelled') THEN $3::text \
                                ELSE closed_at END \
             WHERE id = $1::text AND status = $4::text",
        )
        .bind(id)
        .bind(to.as_str())
        .bind(&now)
        .bind(&cur_s)
        .execute(&mut *tx)
        .await
        .context("guarded handoff status update")?
        .rows_affected();
        if n == 0 {
            // 存在性已由前置 SELECT 判定——0 行命中只可能是并发改写拦下
            return Err(
                CoreError::Invalid(format!("handoff {id} 状态已并发变化，转移未生效")).into(),
            );
        }
        let row = sqlx::query(&format!(
            "SELECT {HANDOFF_COLS} FROM handoffs WHERE id = $1"
        ))
        .bind(id)
        .fetch_one(&mut *tx)
        .await
        .context("read updated handoff")?;
        let updated = row_to_handoff(&row)?;
        tx.commit().await.context("commit set_handoff_status")?;
        Ok(updated)
    }

    /// PG 池单认领（CAS，sqlite 同形，契约源 = trait 文档）：先读现态
    /// （缺行 → `CoreError::NotFound`），非 pending → `Invalid`（serve 转
    /// 409）；再条件 UPDATE `WHERE status = 'pending'` 原子判定并发认领
    /// 侧写，物化 `to_user = claimer`、封 `accepted_at`；`to_team` 保留。
    /// `actor` 不落库（审计面由 serve 的事件流决定）。
    pub(crate) async fn claim_handoff(
        &self,
        id: &str,
        claimer: &str,
        _actor: &str,
    ) -> anyhow::Result<HandoffRecord> {
        let now = ts_str(&Utc::now());
        let mut tx = self
            .pool
            .begin()
            .await
            .context("begin tx for claim_handoff")?;
        let cur_s: String = sqlx::query("SELECT status FROM handoffs WHERE id = $1")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await
            .context("read handoff status")?
            .ok_or_else(|| CoreError::NotFound(format!("handoff {id}")))?
            .try_get(0)
            .context("decode handoff status")?;
        if cur_s != "pending" {
            return Err(CoreError::Invalid(format!(
                "handoff {id} 非 pending（当前 {cur_s}），认领被拒（仅 pending 可认领）"
            ))
            .into());
        }
        let n = sqlx::query(
            "UPDATE handoffs SET status = 'accepted', accepted_at = $2, to_user = $3 \
             WHERE id = $1 AND status = 'pending'",
        )
        .bind(id)
        .bind(&now)
        .bind(claimer)
        .execute(&mut *tx)
        .await
        .context("guarded handoff claim")?
        .rows_affected();
        if n == 0 {
            // 存在性已由前置 SELECT 判定——0 行命中只可能是并发认领拦下
            return Err(
                CoreError::Invalid(format!("handoff {id} 状态已并发变化，认领未生效")).into(),
            );
        }
        let row = sqlx::query(&format!(
            "SELECT {HANDOFF_COLS} FROM handoffs WHERE id = $1"
        ))
        .bind(id)
        .fetch_one(&mut *tx)
        .await
        .context("read claimed handoff")?;
        let updated = row_to_handoff(&row)?;
        tx.commit().await.context("commit claim_handoff")?;
        Ok(updated)
    }

    /// PG 重定向（sqlite 同形）：`new_to_user` 过 username 形态白名单
    /// （[`valid_username_shape`]，非法 → `Invalid`）；仅 pending/accepted
    /// 可改（终态 → `Invalid`，缺行 → `NotFound`）；改写 to_user 并清空
    /// to_machine/to_agent（原受赠人的机器/代理提示对新受赠人不再成立）。
    /// `expect_status` 期望态 CAS——当前态 ≠ 期望态 → 预检 /
    /// 条件 UPDATE `AND status = expect` 0 行命中 → `Invalid`（serve 转
    /// 409，客户端重读重判）；PG READ COMMITTED 下预检与 UPDATE 间的
    /// 并发翻态由 WHERE 守卫拦下（EvalPlanQual 重评最新行版本）。
    pub(crate) async fn redirect_handoff(
        &self,
        id: &str,
        new_to_user: &str,
        expect_status: HandoffStatus,
        _actor: &str,
    ) -> anyhow::Result<HandoffRecord> {
        if !valid_username_shape(new_to_user) {
            return Err(CoreError::Invalid(format!(
                "redirect 目标 username {new_to_user:?} 非法：须匹配白名单 \
                 ^[a-z0-9][a-z0-9_-]{{0,31}}$（小写字母/数字开头，可含连字符与下划线，至多 32 字符）"
            ))
            .into());
        }
        let mut tx = self
            .pool
            .begin()
            .await
            .context("begin tx for redirect_handoff")?;
        let cur_s: String = sqlx::query("SELECT status FROM handoffs WHERE id = $1")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await
            .context("read handoff status")?
            .ok_or_else(|| CoreError::NotFound(format!("handoff {id}")))?
            .try_get(0)
            .context("decode handoff status")?;
        if cur_s != "pending" && cur_s != "accepted" {
            return Err(CoreError::Invalid(format!(
                "handoff {id} 已终态（{cur_s}），不可 redirect（仅 pending/accepted）"
            ))
            .into());
        }
        if cur_s != expect_status.as_str() {
            // CAS 预检：期望态与当前态不符 = 读值已陈旧（并发翻态）
            return Err(CoreError::Invalid(format!(
                "handoff {id} 状态已并发变化（期望 {}，实际 {cur_s}），redirect 未生效",
                expect_status.as_str()
            ))
            .into());
        }
        let n = sqlx::query(
            "UPDATE handoffs SET to_user = $2::text, to_machine = NULL, to_agent = NULL \
             WHERE id = $1::text AND status = $3::text",
        )
        .bind(id)
        .bind(new_to_user)
        .bind(expect_status.as_str())
        .execute(&mut *tx)
        .await
        .context("guarded handoff redirect")?
        .rows_affected();
        if n == 0 {
            return Err(CoreError::Invalid(format!(
                "handoff {id} 状态已并发变化，redirect 未生效"
            ))
            .into());
        }
        let row = sqlx::query(&format!(
            "SELECT {HANDOFF_COLS} FROM handoffs WHERE id = $1"
        ))
        .bind(id)
        .fetch_one(&mut *tx)
        .await
        .context("read redirected handoff")?;
        let updated = row_to_handoff(&row)?;
        tx.commit().await.context("commit redirect_handoff")?;
        Ok(updated)
    }

    /// PG 会话放行查询（Task 5 判权原语，sqlite 同形）：单条 EXISTS——
    /// 活跃单（pending/accepted）from_user 对位且（to_user 对位 ∨ 池单支
    /// `to_user IS NULL ∧ to_team IN my_teams ∧ status='pending'`——认领
    /// 前团队成员的预览上下文）且 session_refs 某项 `{machine,
    /// session_id}` 命中。池单支 IN 占位 `$5..` 逐个展开（固定参 $1-$4
    /// 前置，machine/session_id 锚位不动）；`my_teams` 空切片 → 池单支拼
    /// `1=0` 恒 false 占位（`IN ()` 非法）。JSON 列 TEXT 存，
    /// `::jsonb` 转换仅在查询内（`jsonb_array_elements` SQL——sqlite
    /// json_each 的 PG 等价）。脏行防御（与 sqlite
    /// 的 `je.type` 守卫对称）：`jsonb_typeof(je.value)='object'` 谓词
    /// 把非对象元素挡在 `->>` 提取之外；外层 CASE 守卫整列**非数组**
    /// 的脏行（`jsonb_array_elements` 原样会报 cannot extract——CASE 作
    /// 函数实参求值序确定，WHERE 项序不保证；非数组 → NULL 实参 → 空集
    /// → false）。
    pub(crate) async fn handoff_reachable(
        &self,
        to_user: &str,
        my_teams: &[String],
        row_owner: &str,
        machine: &str,
        session_id: &str,
    ) -> anyhow::Result<bool> {
        // 空切片 → 恒 false 占位（IN () 两后端均非法；1=0 作独立谓词
        // 而非 IN 列元素——PG 的 text = boolean 无隐式转换）
        let team_sql = if my_teams.is_empty() {
            "1=0".to_string()
        } else {
            let placeholders = my_teams
                .iter()
                .enumerate()
                .map(|(i, _)| format!("${}", 5 + i))
                .collect::<Vec<_>>()
                .join(", ");
            format!("h.to_team IN ({placeholders})")
        };
        let sql = format!(
            "SELECT EXISTS(
               SELECT 1 FROM handoffs h
               WHERE h.status IN ('pending', 'accepted')
                 AND h.from_user = $2
                 AND (h.to_user = $1
                      OR (h.to_user IS NULL AND {team_sql}
                          AND h.status = 'pending'))
                 AND EXISTS (SELECT 1 FROM jsonb_array_elements(
                               CASE WHEN jsonb_typeof(h.session_refs::jsonb) = 'array'
                                    THEN h.session_refs::jsonb END) je
                             WHERE jsonb_typeof(je.value) = 'object'
                               AND je->>'machine' = $3 AND je->>'session_id' = $4)
             )"
        );
        let mut q = sqlx::query_scalar(&sql)
            .bind(to_user)
            .bind(row_owner)
            .bind(machine)
            .bind(session_id);
        for t in my_teams {
            q = q.bind(t);
        }
        let hit: bool = q.fetch_one(&self.pool).await.context("handoff_reachable")?;
        Ok(hit)
    }
}

/// handoffs 表查询列（顺序与 [`row_to_handoff`] 取列对应，sqlite
/// `HANDOFF_COLS` 同形；`to_team` 尾列 = v30 ALTER 后的物理列序）。
const HANDOFF_COLS: &str = "id, from_user, from_machine, from_agent, to_user, \
     to_machine, to_agent, note, docs, memory_snapshots, session_refs, \
     parent_handoff_id, status, created_at, accepted_at, closed_at, to_team";

/// 行 → [`HandoffRecord`]（sqlite 同名 fn 同形）：四个 JSON TEXT 列解析
/// 失败 → 数据损坏 `CoreError::Invalid`（tags/sources 先例）；status 坏值
/// 同 `Invalid`。
fn row_to_handoff(r: &sqlx::postgres::PgRow) -> anyhow::Result<HandoffRecord> {
    let status_s: String = r.try_get(12).context("decode handoffs.status")?;
    let status = HandoffStatus::parse(&status_s)
        .ok_or_else(|| CoreError::Invalid(format!("bad handoff status: {status_s}")))?;
    let parse_json = |idx: usize, col: &'static str| -> anyhow::Result<serde_json::Value> {
        let s: String = r
            .try_get(idx)
            .with_context(|| format!("decode handoffs.{col}"))?;
        serde_json::from_str(&s)
            .map_err(|e| CoreError::Invalid(format!("bad {col} json: {e}")).into())
    };
    Ok(HandoffRecord {
        id: r.try_get(0).context("decode handoffs.id")?,
        from_user: r.try_get(1).context("decode handoffs.from_user")?,
        from_machine: r.try_get(2).context("decode handoffs.from_machine")?,
        from_agent: r.try_get(3).context("decode handoffs.from_agent")?,
        to_user: r.try_get(4).context("decode handoffs.to_user")?,
        to_machine: r.try_get(5).context("decode handoffs.to_machine")?,
        to_agent: r.try_get(6).context("decode handoffs.to_agent")?,
        note: parse_json(7, "note")?,
        docs: parse_json(8, "docs")?,
        memory_snapshots: parse_json(9, "memory_snapshots")?,
        session_refs: parse_json(10, "session_refs")?,
        parent_handoff_id: r.try_get(11).context("decode handoffs.parent_handoff_id")?,
        status,
        created_at: r.try_get(13).context("decode handoffs.created_at")?,
        accepted_at: r.try_get(14).context("decode handoffs.accepted_at")?,
        closed_at: r.try_get(15).context("decode handoffs.closed_at")?,
        to_team: r.try_get(16).context("decode handoffs.to_team")?,
    })
}

/// 状态机转移合法性（与 sqlite 侧同名 fn 逐字同形——契约源 =
/// backend.rs trait 文档）：`pending → accepted → done` 与
/// `pending/accepted → cancelled`；其余（含同态重复、终态再动）一律拒绝
/// （建单面/redirect 的终态判定同源）。
fn handoff_transition_legal(from: HandoffStatus, to: HandoffStatus) -> bool {
    matches!(
        (from, to),
        (HandoffStatus::Pending, HandoffStatus::Accepted)
            | (HandoffStatus::Accepted, HandoffStatus::Done)
            | (HandoffStatus::Pending, HandoffStatus::Cancelled)
            | (HandoffStatus::Accepted, HandoffStatus::Cancelled)
    )
}

/// 方向过滤片段（sqlite 同名 fn 同形，池单支挂在 in/all）：`in`（收件
/// 箱）/ `out`（发件箱，不含池单支）/ `all`（两向并集 + 池单支）；其他
/// 值 → `CoreError::Invalid`（serve 面转 400）。参数序 `$1` = user、池单
/// 支消费 `$2..`（仅 in/all，占位稠密——PG 扩展协议要求）；返回池单支
/// 占用的参数个数（status 占位起始偏移动态计算）。池单支 = `to_team IN
/// my_teams ∧ status IN ('pending','accepted')`——**不带** `to_user IS
/// NULL` 守卫（spec：认领不收窄可见性，认领后 to_user 已物化团队仍可
/// 见；done/cancelled 收窄）且 status 用字面量（池单只认活跃态，不受
/// 调用方 statuses 过滤影响）。`my_teams` 为空切片 → 池单支整段省略
/// （零团队 = 旧态谓词）。
fn handoff_direction_sql(direction: &str, my_teams: &[String]) -> anyhow::Result<(String, usize)> {
    let base = match direction {
        "in" => "to_user = $1",
        "out" => "from_user = $1",
        "all" => "(to_user = $1 OR from_user = $1)",
        other => {
            return Err(CoreError::Invalid(format!(
                "list_handoffs direction {other:?} 非法（in | out | all）"
            ))
            .into());
        }
    };
    if direction == "out" || my_teams.is_empty() {
        return Ok((base.to_string(), 0));
    }
    let placeholders = my_teams
        .iter()
        .enumerate()
        .map(|(i, _)| format!("${}", 2 + i))
        .collect::<Vec<_>>()
        .join(", ");
    let pool = format!(
        "(to_team IN ({placeholders}) \
           AND status IN ('pending', 'accepted'))"
    );
    Ok((format!("({base} OR {pool})"), my_teams.len()))
}

/// 状态过滤片段（sqlite `handoff_status_sql` 同形，占位换 PG `$k`）：
/// 编号占位从 `start` 起连续铺开（空切片 = 不过滤——返回空片段）；占位
/// 与绑定序严格同构（PG 扩展协议占位稠密要求，list_memories_inner 同注记）。
fn handoff_status_pg_sql(statuses: &[HandoffStatus], start: usize) -> String {
    if statuses.is_empty() {
        return String::new();
    }
    let placeholders = statuses
        .iter()
        .enumerate()
        .map(|(i, _)| format!("${}", start + i))
        .collect::<Vec<_>>()
        .join(", ");
    format!(" AND status IN ({placeholders})")
}
