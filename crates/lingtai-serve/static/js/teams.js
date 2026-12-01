// 团队·项目（AntD 风格静态前端）：团队清单 + Tab（成员/项目）+ 模态表单 + 工具栏搜索
// 数据面：GET /api/teams、/api/project-team、/api/scope-meta、/api/users（下拉源，403 容缺）；
//        PUT/DELETE /api/teams/{team}/members/{user}；PUT/DELETE /api/project-team/{project}；
//        PUT /api/scope-meta/{scope}（档位）
import { $, api, esc, init, message, confirmAction, busy, modalForm } from "./common.js";

const state = { team: null, tab: "members", agg: [], mappings: [], metas: [], users: [], members: [],
  mFilter: { q: "", role: "" }, pFilter: { q: "" } };
const app = init({
  active: "/app/teams", area: "管理", crumb: "团队·项目",
  title: "团队·项目",
  sub: "团队身份是涌现的：成员 / 档位 / 归属任一行即存在，无独立建团实体。",
});

const { guard } = app;

async function reload() {
  await guard(async () => {
    [state.agg, state.mappings, state.metas, state.users] = await Promise.all([
      api("/api/teams"),
      api("/api/project-team"),
      api("/api/scope-meta"),
      api("/api/users").catch(() => []),
    ]);
    state.users = state.users.map((u) => u.username);
    const teams = teamSet();
    if (!state.team || !teams.has(state.team)) state.team = [...teams][0] ?? null;
    await loadMembers();
    render();
  });
}

async function loadMembers() {
  state.members = state.team
    ? await api(`/api/teams/${encodeURIComponent(state.team)}/members`).catch(() => [])
    : [];
}

function teamSet() {
  return new Set([
    ...state.agg.map((t) => t.scope ?? t.team),
    ...state.mappings.map((m) => m.team),
  ].filter(Boolean));
}
function memberCount(t) {
  return state.agg.find((x) => (x.scope ?? x.team) === t)?.members ?? 0;
}

const spinCard = () => `<div class="lt-card lt-spinmask"><div class="lt-card-body">
  <div class="skeleton" style="width:55%"></div>
  <div class="skeleton" style="width:88%"></div>
  <div class="skeleton" style="width:70%"></div>
</div><span class="lt-spin"></span></div>`;

function render() {
  const teams = [...teamSet()].sort();
  $("page-body").innerHTML = `
<div style="display:grid; grid-template-columns:216px 1fr; gap:16px; align-items:start" class="team-grid">
  <div class="lt-card" style="margin-bottom:0">
    <div class="lt-card-head" style="font-size:14px">团队
      <span class="extra"><button class="lt-btn sm primary" id="btn-new-team" title="建首行成员即成团">✚ 新建</button></span>
    </div>
    <div class="lt-card-body" style="padding:8px">
      <div class="lt-teamlist">${
        teams.map((t) => `
        <button type="button" class="${t === state.team ? "active" : ""}" data-team="${esc(t)}"
          title="${esc(state.metas.find((m) => m.scope === t)?.note ?? "")}">
          <span class="tname">${esc(t)}</span>
          <span class="lt-tag default no-dot">${memberCount(t)}</span>
        </button>`).join("") ||
        `<div class="lt-hint" style="padding:4px 8px">暂无团队——点右上「新建」录入首行成员即创建。</div>`
      }</div>
    </div>
  </div>
  <div>
    <div class="lt-tabs">
      <button data-tab="members" class="${state.tab === "members" ? "active" : ""}">团队成员
        <span class="lt-tag default no-dot">${state.team ? memberCount(state.team) : 0}</span></button>
      <button data-tab="projects" class="${state.tab === "projects" ? "active" : ""}">项目
        <span class="lt-tag default no-dot">${state.team
          ? state.mappings.filter((m) => m.team === state.team).length
          : state.mappings.length}</span></button>
    </div>
    <div id="panel">${spinCard()}</div>
  </div>
</div>`;
  $("btn-new-team").onclick = openNewTeam;
  for (const b of document.querySelectorAll("[data-team]")) {
    b.onclick = async () => {
      state.team = b.dataset.team;
      await loadMembers();
      render();
    };
  }
  for (const b of document.querySelectorAll(".lt-tabs [data-tab]")) {
    b.onclick = () => { state.tab = b.dataset.tab; render(); };
  }
  const mq = matchMedia("(max-width: 900px)");
  const sync = () => {
    document.querySelector(".team-grid").style.gridTemplateColumns =
      mq.matches ? "1fr" : "216px 1fr";
  };
  mq.addEventListener("change", sync);
  sync();
  state.tab === "members" ? renderMembers() : renderProjects();
}

const EMPTY = (text) => `<div class="lt-empty">
<svg viewBox="0 0 64 48"><ellipse cx="32" cy="24" rx="28" ry="17"/>
<path d="M8 31c5-3 12-4.5 24-4.5S51 28 56 31"/></svg>${esc(text)}</div>`;

const ROLE_OPTIONS = [
  ["reader", "读 reader"],
  ["writer", "写 writer"],
  ["admin", "管理 admin"],
];
const ROLE_TAG = {
  reader: `<span class="lt-tag default">读 reader</span>`,
  writer: `<span class="lt-tag blue">写 writer</span>`,
  admin: `<span class="lt-tag gold">管理 admin</span>`,
};
const roleTag = (r) => ROLE_TAG[r] ?? `<span class="lt-tag default">${esc(r)}</span>`;
const visTag = (v) => v === "private"
  ? `<span class="lt-tag red">私有 private</span>`
  : `<span class="lt-tag default">内部 internal</span>`;
const fmtAt = (s) => String(s ?? "").slice(0, 19).replace("T", " ");

function renderMembers() {
  const t = state.team;
  const panel = $("panel");
  if (!t) {
    panel.innerHTML = `<div class="lt-card"><div class="lt-card-body">${
      EMPTY("暂无团队——点左侧「新建」录入首行成员即创建")}</div></div>`;
    return;
  }
  const rows = state.members.filter((m) =>
    (!state.mFilter.q || m.user.includes(state.mFilter.q.trim())) &&
    (!state.mFilter.role || m.role === state.mFilter.role));
  const table = rows.length
    ? `<div class="lt-tablewrap"><table class="lt-table">
      <thead><tr><th>用户</th><th>角色</th><th class="right">操作</th></tr></thead>
      <tbody>${rows.map((m) => `
        <tr>
          <td class="strong">${esc(m.user)}</td>
          <td>${roleTag(m.role)}</td>
          <td class="right">
            <button class="lt-btn link" data-edit="${esc(m.user)}" data-role="${esc(m.role)}">编辑</button>
            <button class="lt-btn link danger" data-del="${esc(m.user)}">移除</button></td>
        </tr>`).join("")}
      </tbody></table></div>`
    : EMPTY(state.mFilter.q || state.mFilter.role ? "当前筛选下无成员" : "暂无成员行——该 team 子树无成员默认授权");
  const tMeta = state.metas.find((m) => m.scope === t);
  panel.innerHTML = `
<div class="fade-in">
<div class="lt-card">
  <div class="lt-card-head">成员名册
    <span class="extra"><code>${esc(t)}</code>
      <span class="lt-tag default no-dot">${state.members.length} 人</span>
      <button class="lt-btn sm primary" id="btn-add-member">✚ 新增 / 更新成员</button></span>
  </div>
  <div style="display:flex;gap:8px;align-items:center;padding:10px 16px;border-bottom:1px solid var(--ant-split)">
    <span class="text-body-3" style="flex:none">团队备注：</span>
    <span style="flex:1;color:${tMeta?.note ? "var(--ant-text)" : "var(--ant-text-4)"}">${esc(tMeta?.note || "未设置")}</span>
    <button class="lt-btn sm" id="btn-team-note">${tMeta?.note ? "编辑备注" : "设置备注"}</button>
  </div>
  <form id="m-toolbar" class="lt-toolbar">
    <div class="lt-field grow"><label>用户</label>
      <input class="lt-input" name="q" value="${esc(state.mFilter.q)}" placeholder="用户名子串…"></div>
    <div class="lt-field"><label>角色</label>
      <select class="lt-select" name="role"><option value="">全部</option>${
        ROLE_OPTIONS.map(([v, l]) => `<option value="${v}"${state.mFilter.role === v ? " selected" : ""}>${l}</option>`).join("")}</select></div>
    <button class="lt-btn primary" type="submit">搜 索</button>
    <button class="lt-btn" type="button" id="btn-m-reset">重 置</button>
  </form>
  <div class="lt-card-body p0">${table}</div>
</div>
<p class="text-body-3" style="margin:10px 2px 0">成员行决定 team 子树的默认可见主体（role_for 第三层成员通道）。</p>
</div>`;
  const mrst = $("btn-m-reset");
  if (mrst) mrst.onclick = () => { state.mFilter.q = ""; state.mFilter.role = ""; renderMembers(); };
  const tn = $("btn-team-note");
  if (tn) tn.onclick = () => openMeta(state.metas.find((m) => m.scope === t)
    ?? { scope: t, visibility: "internal" });
  const mtb = $("m-toolbar");
  if (mtb) mtb.onsubmit = (ev) => {
    ev.preventDefault();
    const f = new FormData(ev.target);
    state.mFilter.q = String(f.get("q") ?? "");
    state.mFilter.role = f.get("role") ?? "";
    renderMembers();
  };
  $("btn-add-member").onclick = () => openMember(null);
  for (const b of panel.querySelectorAll("[data-edit]")) {
    b.onclick = () => {
      const m = state.members.find((x) => x.user === b.dataset.edit);
      openMember(m);
    };
  }
  for (const b of panel.querySelectorAll("[data-del]")) {
    b.onclick = async () => {
      if (!(await confirmAction({
        title: "移除成员",
        body: `确定移除 ${t} 的成员 ${b.dataset.del} 吗？该操作幂等（缺行同成功）。`,
        danger: true, okText: "移 除",
      }))) return;
      await guard(async () => {
        await api(`/api/teams/${encodeURIComponent(t)}/members/${encodeURIComponent(b.dataset.del)}`, { method: "DELETE" });
        message(`已移除成员 ${b.dataset.del}`);
        await reload();
      });
    };
  }
}

function renderProjects() {
  const t = state.team;
  const rows0 = t ? state.mappings.filter((m) => m.team === t) : state.mappings;
  const rows = rows0.filter((r) =>
    !state.pFilter.q || r.project.includes(state.pFilter.q.trim()));
  const metaScopes = t ? [t, ...rows0.map((r) => `project:${r.project}`)] : state.metas.map((m) => m.scope);
  const metas = state.metas.filter((m) => metaScopes.includes(m.scope));
  const noteOf = (scope) => state.metas.find((m) => m.scope === scope)?.note ?? "";
  const mapTable = rows.length
    ? `<div class="lt-tablewrap"><table class="lt-table">
      <thead><tr><th>项目</th><th>团队</th><th>备注</th><th>修改时间</th><th class="right">操作</th></tr></thead>
      <tbody>${rows.map((r) => `
        <tr>
          <td class="strong">${esc(r.project)}</td>
          <td><code>${esc(r.team)}</code></td>
          <td style="max-width:220px; overflow:hidden; text-overflow:ellipsis; white-space:nowrap"
            title="${esc(noteOf(`project:${r.project}`))}">${esc(noteOf(`project:${r.project}`) || "—")}</td>
          <td>${esc(fmtAt(r.modified_at))}</td>
          <td class="right"><button class="lt-btn link" data-editp="${esc(r.project)}">编辑</button>
            <button class="lt-btn link danger" data-unmap="${esc(r.project)}">解除</button></td>
        </tr>`).join("")}
      </tbody></table></div>`
    : EMPTY(state.pFilter.q ? "当前筛选下无项目" : "暂无归属行——该项目尚未映射团队 scope");
  const metaTable = metas.length
    ? `<div class="lt-tablewrap"><table class="lt-table">
      <thead><tr><th>范围</th><th>可见性</th><th>备注</th><th class="right">操作</th></tr></thead>
      <tbody>${metas.map((m) => `
        <tr><td><code>${esc(m.scope)}</code></td><td>${visTag(m.visibility)}</td>
          <td style="max-width:220px; overflow:hidden; text-overflow:ellipsis; white-space:nowrap"
            title="${esc(m.note ?? "")}">${esc(m.note ?? "") || "—"}</td>
          <td class="right"><button class="lt-btn link" data-editm="${esc(m.scope)}" data-vis="${esc(m.visibility)}">编辑</button></td></tr>`).join("")}
      </tbody></table></div>`
    : EMPTY("暂无档位行——共享 scope 根均走 internal 缺省档");
  $("panel").innerHTML = `
<div class="fade-in">
<div class="lt-card">
  <div class="lt-card-head">项目归属
    <span class="extra"><code>${esc(t ?? "全部")}</code>
      <span class="lt-tag default no-dot">${rows0.length} 项</span>
      <button class="lt-btn sm primary" id="btn-add-project">✚ 新建项目归属</button></span>
  </div>
  <form id="p-toolbar" class="lt-toolbar">
    <div class="lt-field grow"><label>项目</label>
      <input class="lt-input" name="q" value="${esc(state.pFilter.q)}" placeholder="项目 slug 子串…"></div>
    <button class="lt-btn primary" type="submit">搜 索</button>
    <button class="lt-btn" type="button" id="btn-p-reset">重 置</button>
  </form>
  <div class="lt-card-body p0">${mapTable}</div>
</div>
<div class="lt-card">
  <div class="lt-card-head">共享 scope 档位
    <span class="extra"><button class="lt-btn sm" id="btn-add-meta">✚ 设置档位</button></span></div>
  <div class="lt-card-body p0">${metaTable}</div>
</div>
<p class="text-body-3" style="margin:10px 2px 0">映射是 L2 泛化的目标解析源；project 档位不得超过映射 team（违例 409 拒写）。</p>
</div>`;
  const prst = $("btn-p-reset");
  if (prst) prst.onclick = () => { state.pFilter.q = ""; renderProjects(); };
  const ptb = $("p-toolbar");
  if (ptb) ptb.onsubmit = (ev) => {
    ev.preventDefault();
    const f = new FormData(ev.target);
    state.pFilter.q = String(f.get("q") ?? "");
    renderProjects();
  };
  $("btn-add-project").onclick = () => openProject(null);
  $("btn-add-meta").onclick = () => openMeta(null);
  for (const b of $("panel").querySelectorAll("[data-editp]")) {
    b.onclick = () => {
      const r = rows0.find((x) => x.project === b.dataset.editp);
      openProject(r);
    };
  }
  for (const b of $("panel").querySelectorAll("[data-editm]")) {
    b.onclick = () => openMeta(
      state.metas.find((m) => m.scope === b.dataset.editm)
        ?? { scope: b.dataset.editm, visibility: b.dataset.vis },
    );
  }
  for (const b of $("panel").querySelectorAll("[data-unmap]")) {
    b.onclick = async () => {
      if (!(await confirmAction({
        title: "解除项目归属",
        body: `确定解除项目 ${b.dataset.unmap} 的团队映射吗？`,
        danger: true, okText: "解 除",
      }))) return;
      await guard(async () => {
        await api(`/api/project-team/${encodeURIComponent(b.dataset.unmap)}`, { method: "DELETE" });
        message(`已解除 ${b.dataset.unmap} 的归属`);
        await reload();
      });
    };
  }
}

/* ---------- 模态表单 ---------- */

function openNewTeam() {
  modalForm({
    title: "新建团队", icon: "✚", okText: "创 建",
    fields: [
      { name: "team", label: "团队 scope（team: 前缀）", required: true, value: "team:", span: 2,
        placeholder: "team:eng" },
      { name: "user", label: "首名成员（username）", required: true, span: 2,
        type: state.users.length ? "select" : "text", options: state.users.map((u) => [u, u]),
        placeholder: "团队身份由成员/档位/归属任一行涌现" },
      { name: "role", label: "成员角色", type: "select", value: "reader", options: ROLE_OPTIONS },
      { name: "note", label: "团队备注（可选；后续可编辑）", type: "textarea",
        value: "", rows: 2, span: 2, placeholder: "团队定位 / 负责人 / 备注…" },
    ],
    onSubmit: async (v, h) => {
      const team = v.team.trim();
      try {
        await api(`/api/teams/${encodeURIComponent(team)}/members/${encodeURIComponent(v.user)}`, {
          method: "PUT", body: JSON.stringify({ role: v.role }),
        });
        if (v.note.trim()) {
          await api(`/api/scope-meta/${encodeURIComponent(team)}`, {
            method: "PUT", body: JSON.stringify({ visibility: "internal", note: v.note.trim() }),
          });
        }
        state.team = team;
        message(`团队 ${team} 已创建（首成员 ${v.user}${v.note.trim() ? " + 备注" : ""}）`);
        h.close();
        await reload();
      } catch (e) { h.setError(e.message); }
    },
  });
}

function openMember(m) {
  const t = state.team;
  modalForm({
    title: m ? `编辑成员：${m.user}` : `新增 / 更新成员（${t}）`, icon: m ? "✎" : "✚", okText: "保 存",
    fields: [
      { name: "team", label: "团队", required: true, value: m ? t : t, span: 2 },
      { name: "user", label: "用户", required: true, value: m?.user,
        type: !m && state.users.length ? "select" : "text",
        options: state.users.map((u) => [u, u]), placeholder: "username" },
      { name: "role", label: "角色", type: "select", value: m?.role ?? "reader", options: ROLE_OPTIONS },
    ],
    onSubmit: async (v, h) => {
      try {
        await api(
          `/api/teams/${encodeURIComponent(v.team)}/members/${encodeURIComponent(v.user)}`,
          { method: "PUT", body: JSON.stringify({ role: v.role }) },
        );
        state.team = v.team;
        message(`成员 ${v.user} 已保存`);
        h.close();
        await reload();
      } catch (e) { h.setError(e.message); }
    },
  });
}

function openProject(r) {
  // 备注回填：project:<slug> 的 scope_meta 行（无行 = 空）；档位沿旧值
  // （无行 = internal 缺省）——备注与归属一步完成，档位卡仍可单独细调
  const pScope = r ? `project:${r.project}` : null;
  const metaRow = pScope ? state.metas.find((m) => m.scope === pScope) : null;
  modalForm({
    title: r ? `编辑项目：${r.project}` : "新建项目", icon: r ? "✎" : "✚", okText: "保 存",
    fields: [
      { name: "project", label: "项目（slug）", required: true, value: r?.project, placeholder: "alpha" },
      { name: "team", label: "目标团队", required: true, value: r?.team ?? state.team ?? "",
        type: "select", options: [...teamSet()].sort().map((s) => [s, s]) },
      { name: "note", label: "备注（项目说明；清空即删）", type: "textarea",
        value: metaRow?.note ?? "", rows: 3, span: 2, placeholder: "项目定位 / 负责人 / 备注…" },
    ],
    onSubmit: async (v, h) => {
      const slug = v.project.trim();
      const scope = `project:${slug}`;
      // 档位沿旧值（无行 = internal 缺省）；note 显式传（含空串 = 清空）
      const vis = state.metas.find((m) => m.scope === scope)?.visibility ?? "internal";
      try {
        await api(`/api/project-team/${encodeURIComponent(slug)}`, {
          method: "PUT", body: JSON.stringify({ team: v.team }),
        });
        await api(`/api/scope-meta/${encodeURIComponent(scope)}`, {
          method: "PUT", body: JSON.stringify({ visibility: vis, note: v.note }),
        });
        state.team = v.team;
        message(`项目 ${slug} 已保存（归属 ${v.team}${v.note.trim() ? " + 备注" : ""}）`);
        h.close();
        await reload();
      } catch (e) { h.setError(e.message); }
    },
  });
}

function openMeta(m) {
  const scopes = [...new Set([
    ...teamSet(),
    ...state.mappings.map((r) => `project:${r.project}`),
    ...(m ? [m.scope] : []),
  ])].sort();
  modalForm({
    title: m ? `编辑档位与备注：${m.scope}` : "设置共享 scope 档位", icon: "🎚", okText: "保 存",
    fields: [
      { name: "scope", label: "范围（两段根）", required: true, value: m?.scope,
        type: "select", options: scopes.map((s) => [s, s]) },
      { name: "visibility", label: "可见性", type: "select", value: m?.visibility ?? "internal",
        options: [["internal", "内部 internal（缺省档）"], ["private", "私有 private（更收紧）"]] },
      { name: "note", label: "备注（项目/团队说明；清空即删）", type: "textarea",
        value: m?.note ?? "", rows: 3, span: 2, placeholder: "项目定位 / 负责人 / 备注…" },
    ],
    onSubmit: async (v, h) => {
      try {
        await api(`/api/scope-meta/${encodeURIComponent(v.scope)}`, {
          method: "PUT",
          // note 显式传（含空串）= 覆盖/清空；服务端缺键才保留旧值
          body: JSON.stringify({ visibility: v.visibility, note: v.note }),
        });
        message(`档位已保存：${v.scope}`);
        h.close();
        await reload();
      } catch (e) { h.setError(e.message); }
    },
  });
}

reload();
