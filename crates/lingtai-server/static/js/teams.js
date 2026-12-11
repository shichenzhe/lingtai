// 团队·项目（AntD 风格静态前端）：左栏团队清单 + 团队信息条 + Tab（成员 / 项目）
// 数据面：GET+POST /api/teams；PUT+DELETE /api/teams/{team}；
//        GET /api/teams/{team}/members、PUT/DELETE …/members/{user}；
//        GET+POST /api/projects；PUT+DELETE /api/projects/{project}；
//        GET /api/users（成员候选与姓名，403 容缺）
// 团队 = 共享范围的根（team:<代码>）；项目与团队一对一归属（project:<代码>，
// 可暂不归属——左栏「未归属项目」入口集中管理）。
// 代码建后不可改，名称用于界面显示；成员增删按人逐条请求，批量 = 并发 + 汇总。
import { $, api, apiMeta, esc, init, message, confirmAction, busy, modalForm, fieldTaken, loadScopeNames, rememberProjects, rememberTeams, rememberUsers, userLabel } from "./common.js";
import { t } from "./i18n.js";

const state = {
  teams: [], projects: [], users: [], members: [], counts: {},
  team: null, tab: "members", selected: new Set(), loading: true,
  mFilter: { q: "", role: "" }, pFilter: { q: "" },
};
const app = init({
  active: "/app/teams", area: t("nav.group.admin"), crumb: t("nav.teams"),
  title: t("nav.teams"), sub: t("team.page.sub"),
});
const { guard } = app;

const enc = encodeURIComponent;
const fmtAt = (s) => (s ? String(s).slice(0, 19).replace("T", " ") : "—");
const codeOf = (scope) => String(scope ?? "").replace(/^[a-z]+:/, "");
const teamRow = (scope) => state.teams.find((x) => x.team === scope) ?? null;
const teamName = (scope) => teamRow(scope)?.name || codeOf(scope);
const projectName = (slug) => state.projects.find((p) => p.project === slug)?.name || slug;
const projectsOf = (scope) => state.projects.filter((p) => (p.teams ?? []).includes(scope));
const unassignedProjects = () => state.projects.filter((p) => !(p.teams ?? []).length);
// 左栏「未归属项目」入口的哨兵（不是团队线值）
const UNASSIGNED = "__unassigned__";
// 代码线值规则与服务端一致（valid_username 白名单）；新建时代码先过格式、
// 再过占用预检（服务端 409 兜底——页面不知道的占用同样落到代码字段下）
const CODE_RULE = /^[a-z0-9][a-z0-9_-]{0,31}$/;
const codeCheck = (v, taken) => (!CODE_RULE.test(v.trim()) ? t("team.err.code") : taken(v.trim()) ? fieldTaken(t("team.f.code")) : "");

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
const VIS_OPTIONS = [
  ["internal", t("team.vis.internal")],
  ["private", t("team.vis.private")],
];
const visTag = (v) => (v === "private"
  ? `<span class="lt-tag red">${t("team.vis.private")}</span>`
  : `<span class="lt-tag default no-dot">${t("team.vis.internal")}</span>`);

const spinCard = () => `<div class="lt-card lt-spinmask"><div class="lt-card-body">
  <div class="skeleton" style="width:55%"></div><div class="skeleton" style="width:88%"></div>
</div><span class="lt-spin"></span></div>`;
const EMPTY = (text) => `<div class="lt-empty"><svg viewBox="0 0 64 48"><ellipse cx="32" cy="24" rx="28" ry="17"/>
<path d="M8 31c5-3 12-4.5 24-4.5S51 28 56 31"/></svg>${esc(text)}</div>`;

/* ---------- 数据 ---------- */

async function reload() {
  await guard(async () => {
    const [teams, projects, users] = await Promise.all([
      api("/api/teams"), api("/api/projects"), api("/api/users").catch(() => []), loadScopeNames(),
    ]);
    state.teams = [...teams].sort((a, b) => teamName(a.team).localeCompare(teamName(b.team), "zh"));
    state.projects = projects;
    state.users = users;
    rememberTeams(teams);
    rememberProjects(projects);
    rememberUsers(users);
    if (state.team !== UNASSIGNED && !teamRow(state.team)) {
      state.team = state.teams[0]?.team ?? UNASSIGNED;
    }
    await loadMembers();
    state.loading = false;
    render();
    loadCounts();
  });
  if (state.loading) state.loading = false;
}

async function loadMembers() {
  state.members = state.team && state.team !== UNASSIGNED
    ? await api(`/api/teams/${enc(state.team)}/members`).catch(() => [])
    : [];
  state.selected.clear();
}

const currentProjects = () => (state.team === UNASSIGNED ? unassignedProjects() : projectsOf(state.team ?? ""));

// 记忆数：团队范围 + 该团队各项目范围各取一次（X-Total-Count）；失败记「—」，
// 异步补齐不阻塞首屏
async function loadCounts() {
  const team = state.team;
  if (!team) return;
  const scopes = [
    ...(team === UNASSIGNED ? [] : [team]),
    ...currentProjects().map((p) => `project:${p.project}`),
  ];
  const settled = await Promise.allSettled(
    scopes.map((s) => apiMeta(`/api/memories?scope=${enc(s)}&limit=1`)),
  );
  if (team !== state.team) return; // 期间已切团队：旧读数丢弃
  const counts = {};
  settled.forEach((r, i) => {
    if (r.status === "fulfilled") {
      const n = parseInt(r.value.headers.get("x-total-count") ?? "", 10);
      counts[scopes[i]] = Number.isNaN(n) ? null : n;
    }
  });
  state.counts = counts;
  render();
}

// 逐人请求的汇总：全部成功 / 部分失败 / 全部失败 → 一句话提示
function report(results, done, partial) {
  const ok = results.filter((r) => r.status === "fulfilled").length;
  const fail = results.length - ok;
  if (!fail) message(done(ok));
  else {
    const first = results.find((r) => r.status === "rejected")?.reason?.message ?? "";
    message(partial({ ok, fail, first }), false);
  }
}

/* ---------- 骨架 ---------- */

function render() {
  if (state.loading) {
    $("page-body").innerHTML = `<div class="team-grid"><div>${spinCard()}</div><div>${spinCard()}</div></div>`;
    return;
  }
  const unassigned = state.team === UNASSIGNED;
  const cur = unassigned ? null : teamRow(state.team);
  const loose = unassignedProjects();
  $("page-body").innerHTML = `
<div class="team-grid">
  <div class="lt-card" style="margin-bottom:0">
    <div class="lt-card-head" style="font-size:14px">${t("team.head")}
      <span class="extra"><button class="lt-btn sm primary" id="btn-new-team">✚ ${t("team.btn.new")}</button></span>
    </div>
    <div class="lt-card-body" style="padding:8px">
      <div class="lt-teamlist">${state.teams.map((x) => `
        <button type="button" class="${x.team === state.team ? "active" : ""}" data-team="${esc(x.team)}">
          <span class="tname"><b>${esc(x.name || codeOf(x.team))}</b><small>${esc(x.team)}</small></span>
          <span class="lt-tag default no-dot">${x.members ?? 0}</span>
        </button>`).join("")}
        <div class="lt-teamlist-sep"></div>
        <button type="button" class="${unassigned ? "active" : ""}" data-team="${UNASSIGNED}" title="${t("team.unassigned.tip")}">
          <span class="tname"><b>${t("team.unassigned")}</b></span>
          <span class="lt-tag default no-dot">${loose.length}</span>
        </button></div>
    </div>
  </div>
  <div>${unassigned ? unassignedCard(loose) : cur ? infoCard(cur, currentProjects()) : ""}
    ${unassigned || cur ? `<div id="panel">${spinCard()}</div>`
      : `<div class="lt-card"><div class="lt-card-body">${EMPTY(t("team.empty.panel"))}</div></div>`}</div>
</div>`;
  $("btn-new-team").onclick = () => openTeamForm(null);
  for (const b of document.querySelectorAll(".lt-teamlist [data-team]")) {
    b.onclick = async () => {
      if (b.dataset.team === state.team) return;
      state.team = b.dataset.team;
      state.tab = "members";
      $("page-body").innerHTML = `<div class="team-grid"><div class="lt-card" style="margin-bottom:0"><div class="lt-card-body">${
        spinCard()}</div></div><div>${spinCard()}</div></div>`;
      await loadMembers();
      render();
      loadCounts();
    };
  }
  if (!unassigned && !cur) return;
  if (unassigned) {
    renderProjects();
    return;
  }
  $("btn-edit-team").onclick = () => openTeamForm(cur);
  $("btn-delete-team").onclick = () => deleteTeam(cur);
  for (const b of document.querySelectorAll(".lt-tabs [data-tab]")) {
    b.onclick = () => {
      state.tab = b.dataset.tab;
      b.parentElement.querySelectorAll("[data-tab]").forEach((x) => x.classList.toggle("active", x === b));
      if (state.tab === "members") renderMembers();
      else renderProjects();
    };
  }
  if (state.tab === "members") renderMembers();
  else renderProjects();
}

function infoCard(cur, projs) {
  return `
<div class="lt-card" id="team-info">
  <div class="lt-card-body team-info">
    <div class="team-main">
      <div class="team-name"><span>${esc(cur.name || codeOf(cur.team))}</span><code>${esc(cur.team)}</code>${visTag(cur.visibility)}</div>
      <div class="team-sub text-body-3">${t("team.info.summary", {
        members: esc(cur.members ?? 0), projects: esc(projs.length),
      })}</div>
      <div class="team-note${cur.note ? "" : " text-body-3"}">${esc(cur.note || t("team.info.nonote"))}</div>
    </div>
    <div class="team-acts">
      <button class="lt-btn" id="btn-edit-team">✎ ${t("team.btn.edit.info")}</button>
      <button class="lt-btn danger-ghost" id="btn-delete-team">${t("team.btn.delete.team")}</button>
    </div>
  </div>
</div>
<div class="lt-tabs">
  <button data-tab="members" class="${state.tab === "members" ? "active" : ""}">${t("team.tab.members")}
    <span class="lt-tag default no-dot">${cur.members ?? 0}</span></button>
  <button data-tab="projects" class="${state.tab === "projects" ? "active" : ""}">${t("team.tab.projects")}
    <span class="lt-tag default no-dot">${projs.length}</span></button>
</div>
<div id="panel">${spinCard()}</div>`;
}

// 未归属项目：没有团队的孤立项目集中在这里（可再挂回团队或删除）
function unassignedCard(loose) {
  return `
<div class="lt-card">
  <div class="lt-card-head">${t("team.unassigned")}
    <span class="extra"><span class="lt-tag default no-dot">${t("team.projects.count", { n: esc(loose.length) })}</span>
      <button class="lt-btn sm primary" id="btn-new-project">✚ ${t("team.projects.add")}</button></span></div>
  ${state.teams.length ? "" : `<div class="lt-card-body" style="padding-bottom:0"><div class="lt-form-note">${t("team.empty.side")}</div></div>`}
  <div class="lt-card-body" style="padding:12px 20px 0"><p class="lt-hint" style="margin:0">${t("team.unassigned.tip")}</p></div>
</div>`;
}

/* ---------- 成员 ---------- */

function filteredMembers() {
  const f = state.mFilter;
  const q = f.q.trim().toLowerCase();
  return state.members.filter((m) =>
    (!q || m.user.toLowerCase().includes(q) || userLabel(m.user).toLowerCase().includes(q))
    && (!f.role || m.role === f.role));
}

function renderMembers() {
  const panel = $("panel");
  if (!panel) return;
  const rows = filteredMembers();
  const allSel = rows.length > 0 && rows.every((m) => state.selected.has(m.user));
  const n = state.selected.size;
  panel.innerHTML = `
<div class="lt-card fade-in">
  <div class="lt-card-head">${t("team.tab.members")}
    <span class="extra">
      <span class="lt-tag default no-dot">${t("team.members.count", { n: esc(state.members.length) })}</span>
      <button class="lt-btn sm primary" id="btn-add-members">✚ ${t("team.btn.add.members")}</button>
      <button class="lt-btn sm danger-ghost" id="btn-remove-members"${n ? "" : " disabled"}>${t("team.btn.remove.members")}${n ? ` (${esc(n)})` : ""}</button>
    </span></div>
  <form id="m-toolbar" class="lt-toolbar">
    <div class="lt-field grow"><label>${t("team.mf.user")}</label>
      <input class="lt-input" name="q" value="${esc(state.mFilter.q)}" placeholder="${t("team.ph.user")}"></div>
    <div class="lt-field"><label>${t("team.mf.role")}</label>
      <select class="lt-select" name="role"><option value="">${t("team.opt.all")}</option>${
        ROLE_OPTIONS.map(([v, l]) => `<option value="${v}"${state.mFilter.role === v ? " selected" : ""}>${l}</option>`).join("")}</select></div>
    <button class="lt-btn primary" type="submit">${t("team.search")}</button>
    <button class="lt-btn" type="button" id="btn-m-reset">${t("team.reset")}</button>
  </form>
  <div class="lt-card-body p0">${rows.length
    ? `<div class="lt-tablewrap"><table class="lt-table">
      <thead><tr><th style="width:36px"><input type="checkbox" id="sel-all" aria-label="${t("team.sel.all")}"${allSel ? " checked" : ""}></th>
        <th>${t("team.mh.user")}</th><th>${t("team.mh.role")}</th><th>${t("team.mh.joined")}</th>
        <th class="right">${t("team.mh.op")}</th></tr></thead>
      <tbody>${rows.map((m) => `
        <tr data-user="${esc(m.user)}">
          <td><input type="checkbox" data-sel="${esc(m.user)}" aria-label="${t("team.sel.one")}"${state.selected.has(m.user) ? " checked" : ""}></td>
          <td><span class="cell-main">${esc(userLabel(m.user))}</span>${userLabel(m.user) !== m.user
            ? `<span class="cell-sub">${esc(m.user)}</span>` : ""}</td>
          <td>${roleTag(m.role)}</td>
          <td class="text-body-3" style="white-space:nowrap">${esc(fmtAt(m.created_at))}</td>
          <td class="right" style="white-space:nowrap">
            <button class="lt-btn link" data-edit="${esc(m.user)}">${t("team.btn.edit")}</button>
            <button class="lt-btn link danger" data-del="${esc(m.user)}">${t("team.btn.remove")}</button></td>
        </tr>`).join("")}
      </tbody></table></div>`
    : EMPTY(state.mFilter.q || state.mFilter.role ? t("team.members.empty.filtered") : t("team.members.empty"))}
  </div>
</div>`;
  // 面板每次重建：先摘旧监听再挂，避免叠加
  if (panel.__ltOnChange) panel.removeEventListener("change", panel.__ltOnChange);
  panel.__ltOnChange = (ev) => {
    const cb = ev.target.closest('input[type="checkbox"]');
    if (!cb) return;
    if (cb.id === "sel-all") filteredMembers().forEach((m) => (cb.checked ? state.selected.add(m.user) : state.selected.delete(m.user)));
    else if (cb.checked) state.selected.add(cb.dataset.sel);
    else state.selected.delete(cb.dataset.sel);
    renderMembers();
  };
  panel.addEventListener("change", panel.__ltOnChange);

  $("btn-add-members").onclick = openAddMembers;
  $("btn-remove-members").onclick = () => removeMembers([...state.selected]);
  $("btn-m-reset").onclick = () => { state.mFilter = { q: "", role: "" }; renderMembers(); };
  $("m-toolbar").onsubmit = (ev) => {
    ev.preventDefault();
    const f = new FormData(ev.target);
    state.mFilter = { q: String(f.get("q") ?? ""), role: f.get("role") ?? "" };
    renderMembers();
  };
  for (const b of panel.querySelectorAll("[data-edit]")) {
    b.onclick = () => {
      const m = state.members.find((x) => x.user === b.dataset.edit);
      if (m) openMemberForm(m);
    };
  }
  for (const b of panel.querySelectorAll("[data-del]")) {
    b.onclick = () => removeMembers([b.dataset.del]);
  }
}

const memberApi = (team, method, user, role) =>
  api(`/api/teams/${enc(team)}/members${user ? `/${enc(user)}` : ""}`, {
    method,
    ...(role ? { body: JSON.stringify({ role }) } : {}),
  });

// 批量添加：候选 = 在册用户里排除既有成员（选集是 Set，天然去重）；用户清单
// 取不到时退化为文本框，按分隔符拆分后同样去重并排除既有成员。
function openAddMembers() {
  const team = state.team;
  const existing = new Set(state.members.map((m) => m.user));
  const pick = state.users.length > 0;
  modalForm({
    title: t("team.members.add.title", { team: esc(teamName(team)) }),
    fields: [
      pick
        ? { name: "users", label: t("team.members.pick"), type: "multiselect", required: true,
            options: state.users.filter((u) => !existing.has(u.username)).map((u) => [u.username, userLabel(u.username)]),
            placeholder: t("team.members.pick.ph") }
        : { name: "users", label: t("team.members.pick"), type: "textarea", required: true,
            placeholder: "alice, bob", hint: t("team.members.pick.hint") },
      { name: "role", label: t("team.members.f.role"), type: "select", value: "reader", options: ROLE_OPTIONS },
    ],
    onSubmit: async (v, h) => {
      const typed = pick ? v.users : String(v.users).split(/[\s,，;；]+/).map((s) => s.trim()).filter(Boolean);
      const list = [...new Set(typed)].filter((u) => !existing.has(u));
      if (!list.length) { message(t("team.members.add.none"), false); h.close(); return; }
      const results = await Promise.allSettled(list.map((u) => memberApi(team, "PUT", u, v.role)));
      h.close();
      await reload();
      report(results,
        (ok) => t("team.members.add.done", { n: ok }),
        ({ ok, fail, first }) => t("team.members.add.partial", { ok, fail, first }));
    },
  });
}

function openMemberForm(m) {
  modalForm({
    title: t("team.member.edit.title", { user: esc(userLabel(m.user)) }),
    fields: [
      { name: "user", label: t("team.member.f.user"), value: userLabel(m.user), disabled: true },
      { name: "role", label: t("team.members.f.role"), type: "select", value: m.role, options: ROLE_OPTIONS },
    ],
    onSubmit: async (v, h) => {
      await memberApi(state.team, "PUT", m.user, v.role);
      message(t("team.member.done", { user: esc(userLabel(m.user)) }));
      h.close();
      await reload();
    },
  });
}

async function removeMembers(users) {
  if (!users.length) return;
  const team = state.team;
  const bulk = users.length > 1;
  if (!(await confirmAction({
    title: bulk ? t("team.members.del.title") : t("team.member.del.title"),
    body: bulk
      ? t("team.members.del.body", { team: esc(teamName(team)), n: esc(users.length) })
      : t("team.member.del.body", { team: esc(teamName(team)), user: esc(userLabel(users[0])) }),
    danger: true, okText: t("team.btn.remove"),
  }))) return;
  const results = await Promise.allSettled(users.map((u) => memberApi(team, "DELETE", u)));
  await reload();
  report(results,
    (ok) => t("team.members.del.done", { n: ok }),
    ({ ok, fail, first }) => t("team.members.del.partial", { ok, fail, first }));
}

/* ---------- 项目 ---------- */

function renderProjects() {
  const panel = $("panel");
  if (!panel) return;
  const unassigned = state.team === UNASSIGNED;
  const all = currentProjects();
  const q = state.pFilter.q.trim().toLowerCase();
  const rows = all.filter((p) =>
    !q || p.project.toLowerCase().includes(q) || projectName(p.project).toLowerCase().includes(q));
  panel.innerHTML = `
<div class="lt-card fade-in">
  <div class="lt-card-head">${t("team.tab.projects")}
    <span class="extra"><span class="lt-tag default no-dot">${t("team.projects.count", { n: esc(all.length) })}</span>
      <button class="lt-btn sm primary" id="btn-new-project">✚ ${t("team.projects.add")}</button></span></div>
  <form id="p-toolbar" class="lt-toolbar">
    <div class="lt-field grow"><label>${t("team.pf.project")}</label>
      <input class="lt-input" name="q" value="${esc(state.pFilter.q)}" placeholder="${t("team.ph.project")}"></div>
    <button class="lt-btn primary" type="submit">${t("team.search")}</button>
    <button class="lt-btn" type="button" id="btn-p-reset">${t("team.reset")}</button>
  </form>
  <div class="lt-card-body p0">${rows.length
    ? `<div class="lt-tablewrap"><table class="lt-table">
      <thead><tr><th>${t("team.pth.project")}</th><th>${t("team.pth.note")}</th><th>${t("team.pth.vis")}</th>
        <th class="right">${t("team.pth.memories")}</th><th>${t("team.pth.modified")}</th>
        <th class="right">${t("team.pth.op")}</th></tr></thead>
      <tbody>${rows.map((p) => {
        const count = state.counts[`project:${p.project}`];
        return `
        <tr data-project="${esc(p.project)}">
          <td><span class="cell-main">${esc(projectName(p.project))}</span><span class="cell-sub">${esc(`project:${p.project}`)}</span></td>
          <td style="max-width:240px; overflow:hidden; text-overflow:ellipsis; white-space:nowrap" title="${esc(p.note ?? "")}">${esc(p.note) || "—"}</td>
          <td>${visTag(p.visibility)}</td>
          <td class="right">${count == null ? "—" : esc(count)}</td>
          <td class="text-body-3" style="white-space:nowrap">${esc(fmtAt(p.modified_at))}</td>
          <td class="right" style="white-space:nowrap">
            <button class="lt-btn link" data-editp="${esc(p.project)}">${t("team.btn.edit")}</button>
            ${unassigned ? "" : `<button class="lt-btn link" data-detach="${esc(p.project)}">${t("team.btn.detach")}</button>`}
            <button class="lt-btn link danger" data-delp="${esc(p.project)}">${t("team.btn.delete")}</button></td>
        </tr>`;
      }).join("")}
      </tbody></table></div>`
    : EMPTY(q ? t("team.projects.empty.filtered") : t("team.projects.empty"))}
  </div>
</div>`;
  $("btn-new-project").onclick = () => openProjectForm(null);
  $("btn-p-reset").onclick = () => { state.pFilter.q = ""; renderProjects(); };
  $("p-toolbar").onsubmit = (ev) => {
    ev.preventDefault();
    state.pFilter.q = String(new FormData(ev.target).get("q") ?? "");
    renderProjects();
  };
  for (const b of panel.querySelectorAll("[data-editp]")) {
    b.onclick = () => {
      const p = state.projects.find((x) => x.project === b.dataset.editp);
      if (p) openProjectForm(p);
    };
  }
  for (const b of panel.querySelectorAll("[data-detach]")) {
    b.onclick = () => detachProject(b.dataset.detach, b);
  }
  for (const b of panel.querySelectorAll("[data-delp]")) {
    b.onclick = () => deleteProject(b.dataset.delp, b);
  }
}

function openProjectForm(p) {
  const taken = (code) => (state.projects.some((x) => x.project === code.trim())
    ? fieldTaken(t("team.project.f.code")) : "");
  modalForm({
    title: p ? t("team.project.edit.title", { name: esc(projectName(p.project)) }) : t("team.project.new.title"),
    fields: [
      { name: "code", label: t("team.project.f.code"), addon_before: "project:", required: true,
        value: p?.project ?? "", disabled: !!p, placeholder: t("team.ph.pcode"),
        validate: p ? undefined : (v) => codeCheck(v, taken) },
      { name: "name", label: t("team.project.f.name"), required: true, value: p?.name ?? "", placeholder: t("team.ph.pname") },
      { name: "team", label: t("team.project.f.teams"), type: "select",
        options: [["", t("team.project.no.team")], ...state.teams.map((x) => [x.team, teamName(x.team)])],
        value: p ? (p.teams ?? [])[0] ?? "" : state.team === UNASSIGNED ? "" : state.team ?? "" },
      { name: "visibility", label: t("team.project.f.visibility"), type: "select",
        value: p?.visibility ?? "internal", options: VIS_OPTIONS, hint: t("team.project.hint.vis") },
      { name: "note", label: t("team.project.f.note"), type: "textarea", rows: 3,
        value: p?.note ?? "", placeholder: t("team.ph.pnote") },
    ],
    onSubmit: async (v, h) => {
      // 归属走 teams 线位（0 或 1 个团队——一对一）
      const body = {
        name: v.name.trim(), teams: v.team ? [v.team] : [], visibility: v.visibility, note: v.note.trim(),
      };
      if (p) await api(`/api/projects/${enc(p.project)}`, { method: "PUT", body: JSON.stringify(body) });
      else await api("/api/projects", { method: "POST", body: JSON.stringify({ code: v.code.trim(), ...body }) });
      message(t("team.project.done", { name: esc(v.name.trim()) }));
      h.close();
      await reload();
    },
  });
}

// 移出本团队：归属一对一，移出即成为未归属项目（记忆留在原范围）
async function detachProject(slug, btn) {
  if (!(await confirmAction({
    title: t("team.detach.title"),
    body: t("team.detach.body", { project: esc(projectName(slug)), team: esc(teamName(state.team)) }),
    danger: true, okText: t("team.detach.ok"),
  }))) return;
  const restore = busy(btn);
  await guard(async () => {
    await api(`/api/projects/${enc(slug)}`, { method: "PUT", body: JSON.stringify({ teams: [] }) });
    message(t("team.detach.done"));
    await reload();
  });
  restore();
}

async function deleteProject(slug, btn) {
  if (!(await confirmAction({
    title: t("team.project.del.title"),
    body: t("team.project.del.body", { project: esc(projectName(slug)) }),
    danger: true, okText: t("team.btn.delete"),
  }))) return;
  const restore = busy(btn);
  await guard(async () => {
    try {
      await api(`/api/projects/${enc(slug)}`, { method: "DELETE" });
    } catch (e) {
      // 范围下仍有记忆：服务端 409 带条数——点名条数而不是甩一行协议错误
      if (Number.isInteger(e.body?.memories)) throw new Error(t("team.project.del.refused", { n: e.body.memories }));
      throw e;
    }
    message(t("team.project.del.done"));
    await reload();
  });
  restore();
}

/* ---------- 团队：新建 / 编辑信息 / 删除 ---------- */

function openTeamForm(row) {
  const taken = (code) => (state.teams.some((x) => codeOf(x.team) === code.trim())
    ? fieldTaken(t("team.f.code")) : "");
  modalForm({
    title: row ? t("team.edit.title") : t("team.new.title"),
    fields: [
      { name: "code", label: t("team.f.code"), addon_before: "team:", required: true,
        value: row ? codeOf(row.team) : "", disabled: !!row, placeholder: t("team.ph.code"),
        validate: row ? undefined : (v) => codeCheck(v, taken) },
      { name: "name", label: t("team.f.name"), required: true, value: row?.name ?? "", placeholder: t("team.ph.name") },
      { name: "visibility", label: t("team.f.visibility"), type: "select",
        value: row?.visibility ?? "internal", options: VIS_OPTIONS, hint: t("team.hint.vis") },
      { name: "note", label: t("team.f.note"), type: "textarea", rows: 3,
        value: row?.note ?? "", placeholder: t("team.ph.note") },
    ],
    onSubmit: async (v, h) => {
      if (row) {
        await api(`/api/teams/${enc(row.team)}`, {
          method: "PUT", body: JSON.stringify({ name: v.name.trim(), visibility: v.visibility, note: v.note.trim() }),
        });
        message(t("team.edit.done"));
      } else {
        const r = await api("/api/teams", {
          method: "POST",
          body: JSON.stringify({ code: v.code.trim(), name: v.name.trim(), visibility: v.visibility, note: v.note.trim() }),
        });
        state.team = r.team;
        message(t("team.new.done", { name: esc(v.name.trim()) }));
      }
      h.close();
      await reload();
    },
  });
}

async function deleteTeam(row) {
  if (!(await confirmAction({
    title: t("team.del.title"),
    body: t("team.del.body", { team: esc(teamName(row.team)) }),
    danger: true, okText: t("team.btn.delete"),
  }))) return;
  await guard(async () => {
    try {
      await api(`/api/teams/${enc(row.team)}`, { method: "DELETE" });
    } catch (e) {
      // 仍被项目引用：服务端 409 带项目清单——点名项目
      if (Array.isArray(e.body?.projects)) {
        throw new Error(t("team.del.refused", { projects: esc(e.body.projects.join(", ")) }));
      }
      throw e;
    }
    message(t("team.del.done"));
    state.team = null;
    await reload();
  });
}

render(); // 先出骨架，数据到位后整体重绘
reload();
