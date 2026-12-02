// scope ACL 治理（AntD 风格静态前端）：工具栏搜索 + 授权表 + 模态新增/更新
// 数据面：GET /api/acl；PUT /api/acl/{scope} {user, role}；DELETE /api/acl/{scope}?user=
// 下拉源：users（personal:* / 用户名）、teams（team:*）、project-team（project:*）、
//        scope-meta 与既有 ACL 行并集——全新 scope 请先建实体（团队/项目/用户）。
import { $, api, esc, init, message, confirmAction, busy, modalForm } from "./common.js";
import { t } from "./i18n.js";

const state = { rows: [], users: [], teams: [], projects: [], loading: false };
const filters = { scope: "", user: "", role: "" };

const app = init({
  active: "/app/acl", area: t("nav.group.admin"), crumb: t("nav.acl"),
  title: "scope ACL",
  });
const { guard } = app;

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
const ROLE_SHORT = {
  reader: t("acl.role.short.reader"),
  writer: t("acl.role.short.writer"),
  admin: t("acl.role.short.admin"),
};

async function reload() {
  state.loading = true;
  render();
  await guard(async () => {
    const [rows, users, teams, projects] = await Promise.all([
      api("/api/acl"),
      api("/api/users").catch(() => []),       // 普通用户 403 → 下拉退空（可手输）
      api("/api/teams").catch(() => []),
      api("/api/project-team").catch(() => []),
    ]);
    state.rows = rows;
    state.users = users.map((u) => u.username);
    state.teams = (teams ?? []).map((tm) => tm.scope ?? tm.team).filter(Boolean);
    state.projects = (projects ?? []).map((p) => `project:${p.project}`);
    state.loading = false;
    render();
  });
  if (state.loading) state.loading = false;
}

/* scope 候选全集：实体域并集（新 scope 须先建实体） */
function scopeOptions(withBlank = true) {
  const set = new Set([
    ...state.teams,
    ...state.projects,
    ...state.users.map((u) => `personal:${u}`),
    ...state.rows.map((r) => r.scope),
  ]);
  const opts = [...set].sort().map((s) => [s, s]);
  return withBlank ? [["", t("acl.opt.scope")], ...opts] : opts;
}

function render() {
  $("page-body").innerHTML = state.loading
    ? `<div class="lt-card lt-spinmask"><div class="lt-card-body">
        <div class="skeleton" style="width:60%"></div>
        <div class="skeleton" style="width:85%"></div>
      </div><span class="lt-spin"></span></div>`
    : `
<div class="lt-card">
  <div class="lt-card-head"><span>${t("acl.list.title")}</span>
    <span class="extra"><button class="lt-btn sm primary" id="btn-new">✚ ${t("acl.btn.new")}</button></span></div>
  <form id="toolbar" class="lt-toolbar">
    <div class="lt-field"><label>${t("acl.f.scope")}</label>
      <select class="lt-select" name="scope">${scopeOptions().map(([v, l]) =>
        `<option value="${esc(v)}"${filters.scope === v ? " selected" : ""}>${esc(l)}</option>`).join("")}</select></div>
    <div class="lt-field"><label>${t("acl.f.user")}</label>
      <select class="lt-select" name="user"><option value="">${t("acl.opt.user")}</option>${
        state.users.map((u) => `<option value="${esc(u)}"${filters.user === u ? " selected" : ""}>${esc(u)}</option>`).join("")}</select></div>
    <div class="lt-field"><label>${t("acl.f.role")}</label>
      <select class="lt-select" name="role"><option value="">${t("acl.opt.role")}</option>${
        ROLE_OPTIONS.map(([v]) => `<option value="${v}"${filters.role === v ? " selected" : ""}>${esc(ROLE_SHORT[v])}</option>`).join("")}</select></div>
    <button class="lt-btn primary" type="submit">${t("acl.search")}</button>
    <button class="lt-btn" type="button" id="btn-reset">${t("acl.reset")}</button>
  </form>
  <div class="lt-card-body p0">${filtered().length
    ? `<div class="lt-tablewrap"><table class="lt-table">
      <thead><tr><th>${t("acl.col.scope")}</th><th>${t("acl.col.user")}</th><th>${t("acl.col.role")}</th><th style="text-align:right">${t("acl.col.op")}</th></tr></thead>
      <tbody>${filtered().map((r) => `
        <tr>
          <td><code>${esc(r.scope)}</code></td>
          <td class="strong">${esc(r.user)}</td>
          <td>${ROLE_TAG[r.role] ?? esc(r.role)}</td>
          <td style="white-space:nowrap; text-align:right">
            <button class="lt-btn sm" data-edit data-scope="${esc(r.scope)}" data-user="${esc(r.user)}" data-role="${esc(r.role)}">${t("acl.btn.edit")}</button>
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
      openForm(r);
    };
  }
  for (const b of document.querySelectorAll("[data-del]")) {
    b.onclick = async () => {
      if (!(await confirmAction({
        title: t("acl.del.title"),
        body: t("acl.del.body", { scope: esc(b.dataset.scope), user: esc(b.dataset.user) }),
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
  const scopes = scopeOptions(false);
  modalForm({
    title: row ? t("acl.edit.title", { scope: esc(row.scope), user: esc(row.user) }) : t("acl.btn.new"),
    icon: "🛡", okText: t("common.save"),
    fields: [
      { name: "scope", label: t("acl.col.scope"), type: "select", required: true, value: row?.scope,
        options: scopes },
      { name: "user", label: t("acl.col.user"), type: state.users.length ? "select" : "text", required: true,
        value: row?.user, options: state.users.map((u) => [u, u]), placeholder: "username" },
      { name: "role", label: t("acl.col.role"), type: "select", value: row?.role ?? "reader", options: ROLE_OPTIONS, span: 2 },
    ],
    onSubmit: async (v, h) => {
      try {
        await api(`/api/acl/${encodeURIComponent(v.scope)}`, {
          method: "PUT", body: JSON.stringify({ user: v.user, role: v.role }),
        });
        message(t("acl.edit.done"));
        h.close();
        await reload();
      } catch (e) { h.setError(e.message); }
    },
  });
}

reload();
