//! handoffs 域 DAO（sqlite 侧真体）。镜像：`pg/handoffs.rs`
use super::*;

impl SqliteStore {
    /// handoffs 表查询列（顺序与 [`SqliteStore::row_to_handoff`] 对应；
    /// `to_team` 尾列 = v29 表重建后的物理列序）。
    const HANDOFF_COLS: &str = "id, from_user, from_machine, from_agent, to_user, \
         to_machine, to_agent, note, docs, memory_snapshots, session_refs, \
         parent_handoff_id, status, created_at, accepted_at, closed_at, to_team";

    /// 行 → [`HandoffRecord`]：四个 JSON TEXT 列解析失败 → 数据损坏
    /// `CoreError::Invalid`（tags/sources 先例，[`from_sql_conv`] 包装）；
    /// status 坏值同 `Invalid`。
    fn row_to_handoff(r: &rusqlite::Row<'_>) -> rusqlite::Result<HandoffRecord> {
        let status_s: String = r.get(12)?;
        let status = HandoffStatus::parse(&status_s).ok_or_else(|| {
            from_sql_conv(
                12,
                CoreError::Invalid(format!("bad handoff status: {status_s}")),
            )
        })?;
        let parse_json =
            |idx: usize, col: &str, s: String| -> rusqlite::Result<serde_json::Value> {
                serde_json::from_str(&s).map_err(|e| {
                    from_sql_conv(idx, CoreError::Invalid(format!("bad {col} json: {e}")))
                })
            };
        let note_s: String = r.get(7)?;
        let docs_s: String = r.get(8)?;
        let snapshots_s: String = r.get(9)?;
        let refs_s: String = r.get(10)?;
        Ok(HandoffRecord {
            id: r.get(0)?,
            from_user: r.get(1)?,
            from_machine: r.get(2)?,
            from_agent: r.get(3)?,
            to_user: r.get(4)?,
            to_machine: r.get(5)?,
            to_agent: r.get(6)?,
            note: parse_json(7, "note", note_s)?,
            docs: parse_json(8, "docs", docs_s)?,
            memory_snapshots: parse_json(9, "memory_snapshots", snapshots_s)?,
            session_refs: parse_json(10, "session_refs", refs_s)?,
            parent_handoff_id: r.get(11)?,
            status,
            created_at: r.get(13)?,
            accepted_at: r.get(14)?,
            closed_at: r.get(15)?,
            to_team: r.get(16)?,
        })
    }

    /// 状态机转移合法性：`pending → accepted → done` 与
    /// `pending/accepted → cancelled`；其余（含同态重复、终态再动）
    /// 一律拒绝（建单面/redirect 的终态判定同源）。
    fn handoff_transition_legal(from: HandoffStatus, to: HandoffStatus) -> bool {
        matches!(
            (from, to),
            (HandoffStatus::Pending, HandoffStatus::Accepted)
                | (HandoffStatus::Accepted, HandoffStatus::Done)
                | (HandoffStatus::Pending, HandoffStatus::Cancelled)
                | (HandoffStatus::Accepted, HandoffStatus::Cancelled)
        )
    }

    /// 建交接单：服务端生成小写 ULID id 与 `created_at`（纳秒定宽
    /// RFC3339），初态 `pending`。写入校验 [`ensure_handoff_input`]；
    /// `parent_handoff_id` 有值时目标行必须在场、`to_team` 有值时目标
    /// 团队必须注册（花名册行 ∨ scope_meta 行——悬空 → `Invalid`，同锁
    /// 内先查后插，单连接 Mutex 串行无竞态窗口）。
    pub(crate) fn create_handoff(&self, h: &NewHandoff) -> anyhow::Result<HandoffRecord> {
        ensure_handoff_input(h)?;
        let id = new_ulid();
        let now = now_rfc3339();
        let conn = self.inner.conn.lock().unwrap();
        if let Some(pid) = &h.parent_handoff_id {
            let present: Option<i64> = conn
                .query_row("SELECT 1 FROM handoffs WHERE id = ?1", params![pid], |r| {
                    r.get(0)
                })
                .optional()?;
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
            let present: Option<i64> = conn
                .query_row(
                    "SELECT 1 WHERE EXISTS (SELECT 1 FROM team_members WHERE team = ?1)
                            OR EXISTS (SELECT 1 FROM scope_meta WHERE scope = ?1)",
                    params![team],
                    |r| r.get(0),
                )
                .optional()?;
            if present.is_none() {
                return Err(CoreError::Invalid(format!(
                    "handoff to_team {team} 不存在（团队悬空拒绝）"
                ))
                .into());
            }
        }
        conn.execute(
            "INSERT INTO handoffs (id, from_user, from_machine, from_agent, to_user, \
                 to_machine, to_agent, note, docs, memory_snapshots, session_refs, \
                 parent_handoff_id, status, created_at, accepted_at, closed_at, to_team)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, 'pending', ?13, NULL, NULL, ?14)",
            params![
                id,
                h.from_user,
                h.from_machine,
                h.from_agent,
                h.to_user,
                h.to_machine,
                h.to_agent,
                serde_json::to_string(&h.note)?,
                serde_json::to_string(&h.docs)?,
                serde_json::to_string(&h.memory_snapshots)?,
                serde_json::to_string(&h.session_refs)?,
                h.parent_handoff_id,
                now,
                h.to_team,
            ],
        )?;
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

    /// 按 id 原样读（无副作用）；未命中 → None。
    pub(crate) fn get_handoff(&self, id: &str) -> anyhow::Result<Option<HandoffRecord>> {
        let conn = self.inner.conn.lock().unwrap();
        conn.query_row(
            &format!("SELECT {} FROM handoffs WHERE id = ?1", Self::HANDOFF_COLS),
            params![id],
            Self::row_to_handoff,
        )
        .optional()
        .map_err(anyhow::Error::from)
    }

    /// 方向过滤片段（池单支挂在 in/all）：`in`（收件箱）/ `out`（发件
    /// 箱，不含池单支）/ `all`（两向并集 + 池单支）；其他值 →
    /// `CoreError::Invalid`（serve 面转 400）。参数序 `?1` = user、池单
    /// 支消费 `?2..`（仅 in/all）；返回池单支占用的参数个数（status
    /// 占位起始偏移动态计算）。池单支 = `to_team IN my_teams ∧ status
    /// IN ('pending','accepted')`——**不带** `to_user IS NULL` 守卫
    /// （spec：认领不收窄可见性，认领后 to_user 已物化团队仍可见；
    /// done/cancelled 收窄）且 status 用字面量（池单只认活跃态，不受
    /// 调用方 statuses 过滤影响）。`my_teams` 为空切片 → 池单支整段
    /// 省略（零团队 = 旧态谓词）。
    fn handoff_direction_sql(
        direction: &str,
        my_teams: &[String],
    ) -> anyhow::Result<(String, usize)> {
        let base = match direction {
            "in" => "to_user = ?1",
            "out" => "from_user = ?1",
            "all" => "(to_user = ?1 OR from_user = ?1)",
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
            .map(|(i, _)| format!("?{}", 2 + i))
            .collect::<Vec<_>>()
            .join(", ");
        let pool = format!(
            "(to_team IN ({placeholders}) \
               AND status IN ('pending', 'accepted'))"
        );
        Ok((format!("({base} OR {pool})"), my_teams.len()))
    }

    /// 状态过滤片段：`?k` 编号占位从 `start` 起连续铺开（空切片 = 不过滤
    /// ——返回空片段）；占位与绑定序严格同构（[`rusqlite::params_from_iter`]）。
    fn handoff_status_sql(statuses: &[HandoffStatus], start: usize) -> String {
        if statuses.is_empty() {
            return String::new();
        }
        let placeholders = statuses
            .iter()
            .enumerate()
            .map(|(i, _)| format!("?{}", start + i))
            .collect::<Vec<_>>()
            .join(", ");
        format!(" AND status IN ({placeholders})")
    }

    /// 交接单列表：方向过滤（[`Self::handoff_direction_sql`]，含池单支）
    /// 叠加状态过滤（[`Self::handoff_status_sql`]——起始偏移随池单支插参
    /// 动态计算），确定性排序 `created_at DESC, id ASC`（最新在前，
    /// `list_recent_events` 同先例）。
    pub(crate) fn list_handoffs(
        &self,
        user: &str,
        my_teams: &[String],
        direction: &str,
        statuses: &[HandoffStatus],
    ) -> anyhow::Result<Vec<HandoffRecord>> {
        let conn = self.inner.conn.lock().unwrap();
        let (dir_sql, pool_args) = Self::handoff_direction_sql(direction, my_teams)?;
        let status_sql = Self::handoff_status_sql(statuses, 2 + pool_args);
        let sql = format!(
            "SELECT {} FROM handoffs WHERE {dir_sql}{status_sql} \
             ORDER BY created_at DESC, id ASC",
            Self::HANDOFF_COLS
        );
        let mut args = vec![user.to_string()];
        // 池单支省略时（out 向 / 零团队）不绑 my_teams（占位不在 SQL 里）
        if pool_args > 0 {
            args.extend(my_teams.iter().cloned());
        }
        args.extend(statuses.iter().map(|s| s.as_str().to_string()));
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(args), Self::row_to_handoff)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// 全量列表（超管面）：无 user 过滤，状态过滤与排序同 [`Self::list_handoffs`]。
    pub(crate) fn list_handoffs_all(
        &self,
        statuses: &[HandoffStatus],
    ) -> anyhow::Result<Vec<HandoffRecord>> {
        let conn = self.inner.conn.lock().unwrap();
        let status_sql = Self::handoff_status_sql(statuses, 1);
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
            "SELECT {} FROM handoffs{where_sql} ORDER BY created_at DESC, id ASC",
            Self::HANDOFF_COLS
        );
        let args: Vec<String> = statuses.iter().map(|s| s.as_str().to_string()).collect();
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(args), Self::row_to_handoff)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// 状态机转移：先读现态（缺行 → `CoreError::NotFound`），非法转移 →
    /// `CoreError::Invalid`（serve 转 409）；再条件 UPDATE（`WHERE
    /// status = 转移前值`）原子判定并发侧写，accepted 封 accepted_at、
    /// done/cancelled 封 closed_at。`actor` 不落库（表无 actor 列，审计
    /// 面由 serve 的事件流决定）。
    pub(crate) fn set_handoff_status(
        &self,
        id: &str,
        to: HandoffStatus,
        _actor: &str,
    ) -> anyhow::Result<HandoffRecord> {
        let now = now_rfc3339();
        let mut conn = self.inner.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let cur_s: String = tx
            .query_row(
                "SELECT status FROM handoffs WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| CoreError::NotFound(format!("handoff {id}")))?;
        let cur = HandoffStatus::parse(&cur_s)
            .ok_or_else(|| CoreError::Invalid(format!("bad handoff status: {cur_s}")))?;
        if !Self::handoff_transition_legal(cur, to) {
            return Err(CoreError::Invalid(format!(
                "handoff {id} 状态机拒绝：{} → {} 非法转移\
                 （pending→accepted→done；pending/accepted→cancelled）",
                cur.as_str(),
                to.as_str()
            ))
            .into());
        }
        let n = tx.execute(
            "UPDATE handoffs SET status = ?2,
               accepted_at = CASE WHEN ?2 = 'accepted' THEN ?3 ELSE accepted_at END,
               closed_at = CASE WHEN ?2 IN ('done', 'cancelled') THEN ?3 ELSE closed_at END
             WHERE id = ?1 AND status = ?4",
            params![id, to.as_str(), now, cur_s],
        )?;
        if n == 0 {
            // 存在性已由前置 SELECT 判定——0 行命中只可能是并发改写拦下
            return Err(
                CoreError::Invalid(format!("handoff {id} 状态已并发变化，转移未生效")).into(),
            );
        }
        let updated = tx.query_row(
            &format!("SELECT {} FROM handoffs WHERE id = ?1", Self::HANDOFF_COLS),
            params![id],
            Self::row_to_handoff,
        )?;
        tx.commit()?;
        Ok(updated)
    }

    /// 池单认领（CAS，契约源 = trait 文档）：先读现态（缺行 →
    /// `CoreError::NotFound`），非 pending → `Invalid`（serve 转 409）；
    /// 再条件 UPDATE `WHERE status = 'pending'` 原子判定并发认领侧写
    /// （两成员并发认领只有一人成功），物化 `to_user = claimer`、封
    /// `accepted_at`；`to_team` 保留（池单出身标记）。`actor` 不落库
    /// （审计面由 serve 的事件流决定）。
    pub(crate) fn claim_handoff(
        &self,
        id: &str,
        claimer: &str,
        _actor: &str,
    ) -> anyhow::Result<HandoffRecord> {
        let now = now_rfc3339();
        let mut conn = self.inner.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let cur_s: String = tx
            .query_row(
                "SELECT status FROM handoffs WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| CoreError::NotFound(format!("handoff {id}")))?;
        if cur_s != "pending" {
            return Err(CoreError::Invalid(format!(
                "handoff {id} 非 pending（当前 {cur_s}），认领被拒（仅 pending 可认领）"
            ))
            .into());
        }
        let n = tx.execute(
            "UPDATE handoffs SET status = 'accepted', accepted_at = ?2, to_user = ?3
             WHERE id = ?1 AND status = 'pending'",
            params![id, now, claimer],
        )?;
        if n == 0 {
            // 存在性已由前置 SELECT 判定——0 行命中只可能是并发认领拦下
            return Err(
                CoreError::Invalid(format!("handoff {id} 状态已并发变化，认领未生效")).into(),
            );
        }
        let updated = tx.query_row(
            &format!("SELECT {} FROM handoffs WHERE id = ?1", Self::HANDOFF_COLS),
            params![id],
            Self::row_to_handoff,
        )?;
        tx.commit()?;
        Ok(updated)
    }

    /// 重定向：`new_to_user` 过 username 形态白名单（非法 → `Invalid`）；
    /// 仅 pending/accepted 可改（终态 → `Invalid`，缺行 → `NotFound`）；
    /// 改写 to_user 并清空 to_machine/to_agent（原受赠人的机器/代理提示
    /// 对新受赠人不再成立）。`expect_status` 期望态 CAS——
    /// 当前态 ≠ 期望态（并发 accept 翻态 / 并发改派）→ 条件 UPDATE
    /// `AND status = expect` 0 行命中 → `Invalid`（serve 转 409，客户端
    /// 重读重判）；终态判定先行（沿用"已终态不可 redirect"专项文案）。
    pub(crate) fn redirect_handoff(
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
        let mut conn = self.inner.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let cur_s: String = tx
            .query_row(
                "SELECT status FROM handoffs WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| CoreError::NotFound(format!("handoff {id}")))?;
        if cur_s != "pending" && cur_s != "accepted" {
            return Err(CoreError::Invalid(format!(
                "handoff {id} 已终态（{cur_s}），不可 redirect（仅 pending/accepted）"
            ))
            .into());
        }
        if cur_s != expect_status.as_str() {
            // CAS 预检：期望态与当前态不符 = 读值已陈旧（并发翻态）——
            // set_handoff_status 的并发语义同形（事务 + 连接锁下预检
            // 即终判；WHERE 守卫仍兜底防路径内漂移）
            return Err(CoreError::Invalid(format!(
                "handoff {id} 状态已并发变化（期望 {}，实际 {cur_s}），redirect 未生效",
                expect_status.as_str()
            ))
            .into());
        }
        let n = tx.execute(
            "UPDATE handoffs SET to_user = ?2, to_machine = NULL, to_agent = NULL
             WHERE id = ?1 AND status = ?3",
            params![id, new_to_user, expect_status.as_str()],
        )?;
        if n == 0 {
            return Err(CoreError::Invalid(format!(
                "handoff {id} 状态已并发变化，redirect 未生效"
            ))
            .into());
        }
        let updated = tx.query_row(
            &format!("SELECT {} FROM handoffs WHERE id = ?1", Self::HANDOFF_COLS),
            params![id],
            Self::row_to_handoff,
        )?;
        tx.commit()?;
        Ok(updated)
    }

    /// 会话放行查询（Task 5 判权原语）：单条 EXISTS——活跃单
    /// （pending/accepted）from_user 对位且（to_user 对位 ∨ 池单支
    /// `to_user IS NULL ∧ to_team IN my_teams ∧ status='pending'`——认领
    /// 前团队成员的预览上下文）且 session_refs 某项 `{machine,
    /// session_id}` 命中。池单支 IN 占位 `?5..` 逐个展开（固定参
    /// ?1-?4 前置，machine/session_id 锚位不动）；`my_teams` 空切片 →
    /// 池单支拼 `1=0` 恒 false 占位（`IN ()` 非法）。脏行防御
    /// （与 pg.rs 的 `jsonb_typeof` 谓词对称）：非对象元素
    /// 不参与命中——`je.type` 是 json_each 的元素类型列（免二次解析），
    /// CASE 作 json_extract 的**实参**求值序确定（WHERE 项序不保证；
    /// TEXT 标量元素的裸词值喂 json_extract 会 malformed JSON 报错，
    /// 实参级守卫使其恒 NULL 提取 → 不命中不报错）。整列非数组的脏行
    /// 由 json_each 自身逐值产出（标量/对象键值均非 'object' 元素），
    /// 同被守卫过滤。
    pub(crate) fn handoff_reachable(
        &self,
        to_user: &str,
        my_teams: &[String],
        row_owner: &str,
        machine: &str,
        session_id: &str,
    ) -> anyhow::Result<bool> {
        // 空切片 → 恒 false 占位（IN () 两后端均非法；1=0 作独立谓词
        // 而非 IN 列元素——与 pg 侧同形）
        let team_sql = if my_teams.is_empty() {
            "1=0".to_string()
        } else {
            let placeholders = my_teams
                .iter()
                .enumerate()
                .map(|(i, _)| format!("?{}", 5 + i))
                .collect::<Vec<_>>()
                .join(", ");
            format!("h.to_team IN ({placeholders})")
        };
        let conn = self.inner.conn.lock().unwrap();
        let hit: i64 = conn.query_row(
            &format!(
                "SELECT EXISTS(
                   SELECT 1 FROM handoffs h, json_each(h.session_refs) je
                   WHERE h.status IN ('pending', 'accepted')
                     AND h.from_user = ?2
                     AND (h.to_user = ?1
                          OR (h.to_user IS NULL AND {team_sql}
                              AND h.status = 'pending'))
                     AND json_extract(CASE WHEN je.type = 'object' THEN je.value END,
                                      '$.machine') = ?3
                     AND json_extract(CASE WHEN je.type = 'object' THEN je.value END,
                                      '$.session_id') = ?4
                 )"
            ),
            rusqlite::params_from_iter(
                [to_user, row_owner, machine, session_id]
                    .into_iter()
                    .map(str::to_string)
                    .chain(my_teams.iter().cloned()),
            ),
            |r| r.get(0),
        )?;
        Ok(hit != 0)
    }

    // ---- 向量缓存 DAO（v5 起落 sqlite-vec vec0 表 mem_vec） ----
}
