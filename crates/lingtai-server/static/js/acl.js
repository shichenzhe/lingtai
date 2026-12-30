// 范围授权（访问控制）：工具栏筛选 + 授权清单 + 新增 / 编辑弹框
// 数据面：GET /api/acl；PUT /api/acl/{scope} {user, role}；DELETE /api/acl/{scope}?user=
// 下拉源：在册团队 / 项目 / 用户 ∪ 既有授权行——全新范围请先建实体（团队 / 项目 / 用户）。
// 新增与更新是同一张表单（PUT 幂等覆盖），入口分两处：页头「新增授权」、行内「编辑」。
import { $, api, esc, init, message, confirmAction, busy, modalForm, loadScopeNames, loadView, rememberProjects, rememberTeams, rememberUsers, scopeHtml, scopeLabel, scopeOptions, userLabel, refetchOnReturn } from "./common.js";
import { t } from "./i18n.js";

const state = { rows: [], users: [], scopes: [], loading: false, loadError: null };
const filters = { scope: "", user: "", role: "" };

const app = init({
  active: "/app/acl", area: t("nav.group.admin"), crumb: t("nav.acl"),
  title: t("acl.title"),
});
const { guard, load } = app;

const ROLE_TAG = {
  reader: `<span class="lt-tag blue">${t("acl.role.reader")}</span>`,
  writer: `<span class="lt-tag green">${t("acl.role.writer")}</span>`,
  admin: `<span class="lt-tag purple">${t("acl.role.admin")}</span>`,
};
const ROLE_OPTIONS = [
  ["reader", t("acl.roleopt.reader")],
  ["writer", t("acl.roleopt.writer")],
  ["admin", t("acl.roleopt.admin")],
];

async function reload() {
  await load(state, render, async (signal) => {
    const [rows, users, teams, projects] = await Promise.all([
      api("/api/acl", { signal }),
      api("/api/users", { signal }).catch(() => []), // 普通用户 403 → 用户下拉退空（可手输）
      api("/api/teams", { signal }).catch(() => []),
      api("/api/projects", { signal }).catch(() => []),
      loadScopeNames(),
    ]);
    rememberUsers(users);
    rememberTeams(teams);
    rememberProjects(projects);
    return {
      rows,
      users,
      scopes: [...new Set([
        ...(teams ?? []).map((tm) => tm.team).filter(Boolean),
        ...(projects ?? []).map((p) => `project:${p.project}`),
        ...users.map((u) => `personal:${u.username}`),
        ...rows.map((r) => r.scope),
      ])].sort(),
    };
  });
}

const userCell = (u) => (userLabel(u) === u
  ? `<span class="strong">${esc(u)}</span>`
  : `<span class="strong" title="${esc(u)}">${esc(userLabel(u))}</span>`);

function render() {
  const pending = loadView(state, `<div class="lt-card lt-spinmask"><div class="lt-card-body">
        <div class="skeleton" style="width:60%"></div>
        <div class="skeleton" style="width:85%"></div>
      </div><span class="lt-spin"></span></div>`);
  if (pending) { $("page-body").innerHTML = pending; return; }
  $("page-body").innerHTML = `
<div class="lt-card">
  <div class="lt-card-head"><span>${t("acl.list.title")}</span>
    <span class="extra"><button class="lt-btn sm primary" id="btn-new">✚ ${t("acl.btn.new")}</button></span></div>
  <form id="toolbar" class="lt-toolbar">
    <div class="lt-field"><label>${t("acl.f.scope")}</label>
      <select class="lt-select" name="scope">${[["", t("acl.opt.scope")], ...scopeOptions(state.scopes)].map(([v, l]) =>
        `<option value="${esc(v)}"${filters.scope === v ? " selected" : ""}>${esc(l)}</option>`).join("")}</select></div>
    <div class="lt-field"><label>${t("acl.f.user")}</label>
      <select class="lt-select" name="user"><option value="">${t("acl.opt.user")}</option>${
        state.users.map((u) => `<option value="${esc(u.username)}"${filters.user === u.username ? " selected" : ""}>${esc(userLabel(u.username))}</option>`).join("")}</select></div>
    <div class="lt-field"><label>${t("acl.f.role")}</label>
      <select class="lt-select" name="role"><option value="">${t("acl.opt.role")}</option>${
        ROLE_OPTIONS.map(([v, l]) => `<option value="${v}"${filters.role === v ? " selected" : ""}>${esc(l)}</option>`).join("")}</select></div>
    <button class="lt-btn primary" type="submit">${t("acl.search")}</button>
    <button class="lt-btn" type="button" id="btn-reset">${t("acl.reset")}</button>
  </form>
  <div class="lt-card-body p0">${filtered().length
    ? `<div class="lt-tablewrap"><table class="lt-table">
      <thead><tr><th>${t("acl.col.scope")}</th><th>${t("acl.col.user")}</th><th>${t("acl.col.role")}</th><th style="text-align:right">${t("acl.col.op")}</th></tr></thead>
      <tbody>${filtered().map((r) => `
        <tr>
          <td>${scopeHtml(r.scope, { code: true })}</td>
          <td>${userCell(r.user)}</td>
          <td>${ROLE_TAG[r.role] ?? `<span class="lt-tag default">${esc(r.role)}</span>`}</td>
          <td style="white-space:nowrap; text-align:right">
            <button class="lt-btn sm" data-edit data-scope="${esc(r.scope)}" data-user="${esc(r.user)}">${t("acl.btn.edit")}</button>
            <button class="lt-btn sm danger-ghost" data-del data-scope="${esc(r.scope)}" data-user="${esc(r.user)}">${t("acl.btn.delete")}</button>
          </td>
        </tr>`).join("")}
      </tbody></table></div>`
    : `<div class="lt-empty">${t("acl.empty")}</div>`}
  </div>
</div>
`;

  const rst = $("btn-reset");
  if (rst) rst.onclick = () => { filters.scope = ""; filters.user = ""; filters.role = ""; render(); };
  const tb = $("toolbar");
  if (tb) tb.onsubmit = (ev) => {
    ev.preventDefault();
    const f = new FormData(ev.target);
    filters.scope = f.get("scope") ?? "";
    filters.user = f.get("user") ?? "";
    filters.role = f.get("role") ?? "";
    render();
  };
  const nb = $("btn-new");
  if (nb) nb.onclick = () => openForm(null);
  for (const b of document.querySelectorAll("[data-edit]")) {
    b.onclick = () => {
      const r = state.rows.find((x) => x.scope === b.dataset.scope && x.user === b.dataset.user);
      if (r) openForm(r);
    };
  }
  for (const b of document.querySelectorAll("[data-del]")) {
    b.onclick = async () => {
      if (!(await confirmAction({
        title: t("acl.del.title"),
        body: t("acl.del.body", { scope: esc(scopeLabel(b.dataset.scope)), user: esc(userLabel(b.dataset.user)) }),
        danger: true, okText: t("acl.del.ok"),
      }))) return;
      const restore = busy(b);
      await guard(async () => {
        await api(`/api/acl/${encodeURIComponent(b.dataset.scope)}?user=${encodeURIComponent(b.dataset.user)}`, {
          method: "DELETE",
        });
        message(t("acl.del.done"));
        await reload();
      });
      restore();
    };
  }
}

function filtered() {
  return state.rows.filter((r) =>
    (!filters.scope || r.scope === filters.scope) &&
    (!filters.user || r.user === filters.user) &&
    (!filters.role || r.role === filters.role));
}

function openForm(row) {
  // 既有行的范围不在候选内（通配 / 已下线实体）时补进下拉，免得静默换成首项
  const scopes = row && !state.scopes.includes(row.scope) ? [...state.scopes, row.scope].sort() : state.scopes;
  modalForm({
    title: row
      ? t("acl.edit.title", { scope: esc(scopeLabel(row.scope)), user: esc(userLabel(row.user)) })
      : t("acl.btn.new"),
    fields: [
      { name: "scope", label: t("acl.col.scope"), type: "select", required: true, value: row?.scope,
        options: scopeOptions(scopes) },
      { name: "user", label: t("acl.col.user"), type: state.users.length ? "select" : "text", required: true,
        value: row?.user, options: state.users.map((u) => [u.username, userLabel(u.username)]), placeholder: "username" },
      { name: "role", label: t("acl.col.role"), type: "select", value: row?.role ?? "reader", options: ROLE_OPTIONS },
    ],
    onSubmit: async (v, h) => {
      await api(`/api/acl/${encodeURIComponent(v.scope)}`, {
        method: "PUT", body: JSON.stringify({ user: v.user, role: v.role }),
      });
      message(t("acl.edit.done"));
      h.close();
      await reload();
    },
  });
}

reload();
refetchOnReturn(reload); // 回到本页（bfcache 恢复 / 切回标签页 / 网络恢复）时重验：走后台——没成功加载过的页面照首载分支重跑，见 common.js
