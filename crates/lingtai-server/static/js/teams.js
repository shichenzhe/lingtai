// 团队·项目（AntD 风格静态前端）：团队清单 + Tab（成员/项目）+ 模态表单 + 工具栏搜索
// 数据面：GET /api/teams、/api/project-team、/api/scope-meta、/api/users（下拉源，403 容缺）；
//        PUT/DELETE /api/teams/{team}/members/{user}；PUT/DELETE /api/project-team/{project}；
//        PUT /api/scope-meta/{scope}（档位）
import { $, api, esc, init, message, confirmAction, busy, modalForm } from "./common.js";
import { t } from "./i18n.js";

const state = { team: null, tab: "members", agg: [], mappings: [], metas: [], users: [], members: [],
  mFilter: { q: "", role: "" }, pFilter: { q: "" } };
const app = init({
  active: "/app/teams", area: t("nav.group.admin"), crumb: t("nav.teams"),
  title: t("nav.teams"),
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
    ...state.agg.map((tm) => tm.scope ?? tm.team),
    ...state.mappings.map((m) => m.team),
  ].filter(Boolean));
}
function memberCount(tm) {
  return state.agg.find((x) => (x.scope ?? x.team) === tm)?.members ?? 0;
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
    <div class="lt-card-head" style="font-size:14px">${t("team.head")}
      <span class="extra"><button class="lt-btn sm primary" id="btn-new-team" title="${t("team.btn.new.tip")}">✚ ${t("team.btn.new")}</button></span>
    </div>
    <div class="lt-card-body" style="padding:8px">
      <div class="lt-teamlist">${
        teams.map((tm) => `
        <button type="button" class="${tm === state.team ? "active" : ""}" data-team="${esc(tm)}"
          title="${esc(state.metas.find((m) => m.scope === tm)?.note ?? "")}">
          <span class="tname">${esc(tm)}</span>
          <span class="lt-tag default no-dot">${memberCount(tm)}</span>
        </button>`).join("") ||
        `<div class="lt-hint" style="padding:4px 8px">${t("team.empty.side")}</div>`
      }</div>
    </div>
  </div>
  <div>
    <div class="lt-tabs">
      <button data-tab="members" class="${state.tab === "members" ? "active" : ""}">${t("team.tab.members")}
        <span class="lt-tag default no-dot">${state.team ? memberCount(state.team) : 0}</span></button>
      <button data-tab="projects" class="${state.tab === "projects" ? "active" : ""}">${t("team.tab.projects")}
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
  ["reader", t("team.role.reader")],
  ["writer", t("team.role.writer")],
  ["admin", t("team.role.admin")],
];
const ROLE_TAG = {
  reader: `<span class="lt-tag default">${t("team.role.reader")}</span>`,
  writer: `<span class="lt-tag blue">${t("team.role.writer")}</span>`,
  admin: `<span class="lt-tag gold">${t("team.role.admin")}</span>`,
};
const roleTag = (r) => ROLE_TAG[r] ?? `<span class="lt-tag default">${esc(r)}</span>`;
const visTag = (v) => v === "private"
  ? `<span class="lt-tag red">${t("team.vis.private")}</span>`
  : `<span class="lt-tag default">${t("team.vis.internal")}</span>`;
const fmtAt = (s) => String(s ?? "").slice(0, 19).replace("T", " ");

function renderMembers() {
  const team = state.team;
  const panel = $("panel");
  if (!team) {
    panel.innerHTML = `<div class="lt-card"><div class="lt-card-body">${
      EMPTY(t("team.empty.panel"))}</div></div>`;
    return;
  }
  const rows = state.members.filter((m) =>
    (!state.mFilter.q || m.user.includes(state.mFilter.q.trim())) &&
    (!state.mFilter.role || m.role === state.mFilter.role));
  const table = rows.length
    ? `<div class="lt-tablewrap"><table class="lt-table">
      <thead><tr><th>${t("team.mh.user")}</th><th>${t("team.mh.role")}</th><th class="right">${t("team.mh.op")}</th></tr></thead>
      <tbody>${rows.map((m) => `
        <tr>
          <td class="strong">${esc(m.user)}</td>
          <td>${roleTag(m.role)}</td>
          <td class="right">
            <button class="lt-btn link" data-edit="${esc(m.user)}" data-role="${esc(m.role)}">${t("team.btn.edit")}</button>
            <button class="lt-btn link danger" data-del="${esc(m.user)}">${t("team.btn.remove")}</button></td>
        </tr>`).join("")}
      </tbody></table></div>`
    : EMPTY(state.mFilter.q || state.mFilter.role ? t("team.members.empty.filtered") : t("team.members.empty"));
  const tMeta = state.metas.find((m) => m.scope === team);
  panel.innerHTML = `
<div class="fade-in">
<div class="lt-card">
  <div class="lt-card-head">${t("team.members.title")}
    <span class="extra"><code>${esc(team)}</code>
      <span class="lt-tag default no-dot">${t("team.members.count", { n: esc(state.members.length) })}</span>
      <button class="lt-btn sm primary" id="btn-add-member">✚ ${t("team.member.new")}</button></span>
  </div>
  <div style="display:flex;gap:8px;align-items:center;padding:10px 16px;border-bottom:1px solid var(--ant-split)">
    <span class="text-body-3" style="flex:none">${t("team.note.label")}</span>
    <span style="flex:1;color:${tMeta?.note ? "var(--ant-text)" : "var(--ant-text-4)"}">${esc(tMeta?.note || t("team.note.unset"))}</span>
    <button class="lt-btn sm" id="btn-team-note">${tMeta?.note ? t("team.note.edit") : t("team.note.set")}</button>
  </div>
  <form id="m-toolbar" class="lt-toolbar">
    <div class="lt-field grow"><label>${t("team.mf.user")}</label>
      <input class="lt-input" name="q" value="${esc(state.mFilter.q)}" placeholder="${t("team.ph.user")}"></div>
    <div class="lt-field"><label>${t("team.mf.role")}</label>
      <select class="lt-select" name="role"><option value="">${t("team.opt.all")}</option>${
        ROLE_OPTIONS.map(([v, l]) => `<option value="${v}"${state.mFilter.role === v ? " selected" : ""}>${l}</option>`).join("")}</select></div>
    <button class="lt-btn primary" type="submit">${t("team.search")}</button>
    <button class="lt-btn" type="button" id="btn-m-reset">${t("team.reset")}</button>
  </form>
  <div class="lt-card-body p0">${table}</div>
</div>
</div>`;
  const mrst = $("btn-m-reset");
  if (mrst) mrst.onclick = () => { state.mFilter.q = ""; state.mFilter.role = ""; renderMembers(); };
  const tn = $("btn-team-note");
  if (tn) tn.onclick = () => openMeta(state.metas.find((m) => m.scope === team)
    ?? { scope: team, visibility: "internal" });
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
        title: t("team.member.del.title"),
        body: t("team.member.del.body", { team: esc(team), user: esc(b.dataset.del) }),
        danger: true, okText: t("team.member.del.ok"),
      }))) return;
      await guard(async () => {
        await api(`/api/teams/${encodeURIComponent(team)}/members/${encodeURIComponent(b.dataset.del)}`, { method: "DELETE" });
        message(t("team.member.del.done", { user: esc(b.dataset.del) }));
        await reload();
      });
    };
  }
}

function renderProjects() {
  const team = state.team;
  const rows0 = team ? state.mappings.filter((m) => m.team === team) : state.mappings;
  const rows = rows0.filter((r) =>
    !state.pFilter.q || r.project.includes(state.pFilter.q.trim()));
  const metaScopes = team ? [team, ...rows0.map((r) => `project:${r.project}`)] : state.metas.map((m) => m.scope);
  const metas = state.metas.filter((m) => metaScopes.includes(m.scope));
  const noteOf = (scope) => state.metas.find((m) => m.scope === scope)?.note ?? "";
  const mapTable = rows.length
    ? `<div class="lt-tablewrap"><table class="lt-table">
      <thead><tr><th>${t("team.pth.project")}</th><th>${t("team.pth.team")}</th><th>${t("team.pth.note")}</th><th>${t("team.pth.modified")}</th><th class="right">${t("team.pth.op")}</th></tr></thead>
      <tbody>${rows.map((r) => `
        <tr>
          <td class="strong">${esc(r.project)}</td>
          <td><code>${esc(r.team)}</code></td>
          <td style="max-width:220px; overflow:hidden; text-overflow:ellipsis; white-space:nowrap"
            title="${esc(noteOf(`project:${r.project}`))}">${esc(noteOf(`project:${r.project}`)) || "—"}</td>
          <td>${esc(fmtAt(r.modified_at))}</td>
          <td class="right"><button class="lt-btn link" data-editp="${esc(r.project)}">${t("team.btn.edit")}</button>
            <button class="lt-btn link danger" data-unmap="${esc(r.project)}">${t("team.btn.unmap")}</button></td>
        </tr>`).join("")}
      </tbody></table></div>`
    : EMPTY(state.pFilter.q ? t("team.projects.empty.filtered") : t("team.projects.empty"));
  const metaTable = metas.length
    ? `<div class="lt-tablewrap"><table class="lt-table">
      <thead><tr><th>${t("team.mth.scope")}</th><th>${t("team.mth.vis")}</th><th>${t("team.mth.note")}</th><th class="right">${t("team.mth.op")}</th></tr></thead>
      <tbody>${metas.map((m) => `
        <tr><td><code>${esc(m.scope)}</code></td><td>${visTag(m.visibility)}</td>
          <td style="max-width:220px; overflow:hidden; text-overflow:ellipsis; white-space:nowrap"
            title="${esc(m.note ?? "")}">${esc(m.note ?? "") || "—"}</td>
          <td class="right"><button class="lt-btn link" data-editm="${esc(m.scope)}" data-vis="${esc(m.visibility)}">${t("team.btn.edit")}</button></td></tr>`).join("")}
      </tbody></table></div>`
    : EMPTY(t("team.meta.empty"));
  $("panel").innerHTML = `
<div class="fade-in">
<div class="lt-card">
  <div class="lt-card-head">${t("team.projects.title")}
    <span class="extra"><code>${esc(team ?? t("team.all"))}</code>
      <span class="lt-tag default no-dot">${t("team.projects.count", { n: esc(rows0.length) })}</span>
      <button class="lt-btn sm primary" id="btn-add-project">✚ ${t("team.project.new")}</button></span>
  </div>
  <form id="p-toolbar" class="lt-toolbar">
    <div class="lt-field grow"><label>${t("team.pf.project")}</label>
      <input class="lt-input" name="q" value="${esc(state.pFilter.q)}" placeholder="${t("team.ph.project")}"></div>
    <button class="lt-btn primary" type="submit">${t("team.search")}</button>
    <button class="lt-btn" type="button" id="btn-p-reset">${t("team.reset")}</button>
  </form>
  <div class="lt-card-body p0">${mapTable}</div>
</div>
<div class="lt-card">
  <div class="lt-card-head">${t("team.meta.title")}
    <span class="extra"><button class="lt-btn sm" id="btn-add-meta">✚ ${t("team.meta.btn")}</button></span></div>
  <div class="lt-card-body p0">${metaTable}</div>
</div>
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
        title: t("team.unmap.title"),
        body: t("team.unmap.body", { project: esc(b.dataset.unmap) }),
        danger: true, okText: t("team.unmap.ok"),
      }))) return;
      await guard(async () => {
        await api(`/api/project-team/${encodeURIComponent(b.dataset.unmap)}`, { method: "DELETE" });
        message(t("team.unmap.done", { project: esc(b.dataset.unmap) }));
        await reload();
      });
    };
  }
}

/* ---------- 模态表单 ---------- */

function openNewTeam() {
  modalForm({
    title: t("team.new.title"), icon: "✚", okText: t("team.new.ok"),
    fields: [
      { name: "team", label: t("team.new.f.scope"), required: true, value: "team:", span: 2,
        placeholder: "team:eng" },
      { name: "user", label: t("team.new.f.user"), required: true, span: 2,
        type: state.users.length ? "select" : "text", options: state.users.map((u) => [u, u]),
        placeholder: t("team.new.ph.identity") },
      { name: "role", label: t("team.new.f.role"), type: "select", value: "reader", options: ROLE_OPTIONS },
      { name: "note", label: t("team.new.f.note"), type: "textarea",
        value: "", rows: 2, span: 2, placeholder: t("team.ph.note") },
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
        message(v.note.trim()
          ? t("team.new.done.note", { team: esc(team), user: esc(v.user) })
          : t("team.new.done", { team: esc(team), user: esc(v.user) }));
        h.close();
        await reload();
      } catch (e) { h.setError(e.message); }
    },
  });
}

function openMember(m) {
  const team = state.team;
  modalForm({
    title: m ? t("team.member.edit.title", { user: esc(m.user) }) : t("team.member.new.title", { team: esc(team) }),
    icon: m ? "✎" : "✚", okText: t("common.save"),
    fields: [
      { name: "team", label: t("team.member.f.team"), required: true, value: m ? team : team, span: 2 },
      { name: "user", label: t("team.mf.user"), required: true, value: m?.user,
        type: !m && state.users.length ? "select" : "text",
        options: state.users.map((u) => [u, u]), placeholder: "username" },
      { name: "role", label: t("team.mf.role"), type: "select", value: m?.role ?? "reader", options: ROLE_OPTIONS },
    ],
    onSubmit: async (v, h) => {
      try {
        await api(
          `/api/teams/${encodeURIComponent(v.team)}/members/${encodeURIComponent(v.user)}`,
          { method: "PUT", body: JSON.stringify({ role: v.role }) },
        );
        state.team = v.team;
        message(t("team.member.done", { user: esc(v.user) }));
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
    title: r ? t("team.project.edit.title", { project: esc(r.project) }) : t("team.project.new.title"),
    icon: r ? "✎" : "✚", okText: t("common.save"),
    fields: [
      { name: "project", label: t("team.project.f.slug"), required: true, value: r?.project, placeholder: "alpha" },
      { name: "team", label: t("team.project.f.team"), required: true, value: r?.team ?? state.team ?? "",
        type: "select", options: [...teamSet()].sort().map((s) => [s, s]) },
      { name: "note", label: t("team.project.f.note"), type: "textarea",
        value: metaRow?.note ?? "", rows: 3, span: 2, placeholder: t("team.ph.pnote") },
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
        message(v.note.trim()
          ? t("team.project.done.note", { slug: esc(slug), team: esc(v.team) })
          : t("team.project.done", { slug: esc(slug), team: esc(v.team) }));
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
    title: m ? t("team.meta.edit.title", { scope: esc(m.scope) }) : t("team.meta.new.title"),
    icon: "🎚", okText: t("common.save"),
    fields: [
      { name: "scope", label: t("team.meta.f.scope"), required: true, value: m?.scope,
        type: "select", options: scopes.map((s) => [s, s]) },
      { name: "visibility", label: t("team.meta.f.vis"), type: "select", value: m?.visibility ?? "internal",
        options: [["internal", t("team.meta.opt.internal")], ["private", t("team.meta.opt.private")]] },
      { name: "note", label: t("team.meta.f.note"), type: "textarea",
        value: m?.note ?? "", rows: 3, span: 2, placeholder: t("team.ph.pnote") },
    ],
    onSubmit: async (v, h) => {
      try {
        await api(`/api/scope-meta/${encodeURIComponent(v.scope)}`, {
          method: "PUT",
          // note 显式传（含空串）= 覆盖/清空；服务端缺键才保留旧值
          body: JSON.stringify({ visibility: v.visibility, note: v.note }),
        });
        message(t("team.meta.done", { scope: esc(v.scope) }));
        h.close();
        await reload();
      } catch (e) { h.setError(e.message); }
    },
  });
}

reload();
