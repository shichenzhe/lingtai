// scope ACL 治理（AntD 风格静态前端）：工具栏搜索 + 授权表 + 模态新增/更新
// 数据面：GET /api/acl；PUT /api/acl/{scope} {user, role}；DELETE /api/acl/{scope}?user=
// 下拉源：users（personal:* / 用户名）、teams（team:*）、project-team（project:*）、
//        scope-meta 与既有 ACL 行并集——全新 scope 请先建实体（团队/项目/用户）。
import { $, api, esc, init, message, confirmAction, busy, modalForm } from "./common.js";

const state = { rows: [], users: [], teams: [], projects: [], loading: false };
const filters = { scope: "", user: "", role: "" };

const app = init({
  active: "/app/acl", area: "管理", crumb: "ACL 治理",
  title: "scope ACL",
  sub: "范围级授权行——显式行覆盖默认策略；同 (scope, user) 再保存即改角色。",
});
const { guard } = app;

const ROLE_TAG = {
  reader: `<span class="lt-tag blue">读 reader</span>`,
  writer: `<span class="lt-tag green">写 writer</span>`,
  admin: `<span class="lt-tag purple">治 admin</span>`,
};
const ROLE_OPTIONS = [
  ["reader", "读 reader（检索 / gen / index）"],
  ["writer", "写 writer（读 + 写入 / 编辑 / embed）"],
  ["admin", "治 admin（写 + 裁决 / 回滚 / ACL）"],
];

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
    state.teams = (teams ?? []).map((t) => t.scope ?? t.team).filter(Boolean);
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
  return withBlank ? [["", "全部范围"], ...opts] : opts;
}

function render() {
  $("page-body").innerHTML = state.loading
    ? `<div class="lt-card lt-spinmask"><div class="lt-card-body">
        <div class="skeleton" style="width:60%"></div>
        <div class="skeleton" style="width:85%"></div>
      </div><span class="lt-spin"></span></div>`
    : `
<div class="lt-card">
  <div class="lt-card-head"><span>授权行</span>
    <span class="extra"><button class="lt-btn sm primary" id="btn-new">✚ 新增 / 更新授权</button></span></div>
  <form id="toolbar" class="lt-toolbar">
    <div class="lt-field"><label>范围</label>
      <select class="lt-select" name="scope">${scopeOptions().map(([v, l]) =>
        `<option value="${esc(v)}"${filters.scope === v ? " selected" : ""}>${esc(l)}</option>`).join("")}</select></div>
    <div class="lt-field"><label>用户</label>
      <select class="lt-select" name="user"><option value="">全部用户</option>${
        state.users.map((u) => `<option value="${esc(u)}"${filters.user === u ? " selected" : ""}>${esc(u)}</option>`).join("")}</select></div>
    <div class="lt-field"><label>角色</label>
      <select class="lt-select" name="role"><option value="">全部角色</option>${
        ROLE_OPTIONS.map(([v, l]) => `<option value="${v}"${filters.role === v ? " selected" : ""}>${esc(l.split("（")[0])}</option>`).join("")}</select></div>
    <button class="lt-btn primary" type="submit">搜 索</button>
    <button class="lt-btn" type="button" id="btn-reset">重 置</button>
  </form>
  <div class="lt-card-body p0">${filtered().length
    ? `<div class="lt-tablewrap"><table class="lt-table">
      <thead><tr><th>范围 scope</th><th>用户</th><th>角色</th><th style="text-align:right">操作</th></tr></thead>
      <tbody>${filtered().map((r) => `
        <tr>
          <td><code>${esc(r.scope)}</code></td>
          <td class="strong">${esc(r.user)}</td>
          <td>${ROLE_TAG[r.role] ?? esc(r.role)}</td>
          <td style="white-space:nowrap; text-align:right">
            <button class="lt-btn sm" data-edit data-scope="${esc(r.scope)}" data-user="${esc(r.user)}" data-role="${esc(r.role)}">编辑</button>
            <button class="lt-btn sm danger-ghost" data-del data-scope="${esc(r.scope)}" data-user="${esc(r.user)}">删除</button>
          </td>
        </tr>`).join("")}
      </tbody></table></div>`
    : `<div class="lt-empty">当前筛选下无授权行</div>`}
  </div>
</div>
<p class="text-body-3" style="margin:10px 2px 0">默认策略（无行时）：personal:&lt;user&gt; 仅本人 admin，其余用户无权限；
team:* 及其余共享 scope 已认证 reader；超管恒 admin。显式行覆盖默认。范围下拉 = 团队 / 项目 / 用户实体并集——全新 scope 须先建实体。</p>`;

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
        title: "删除授权行",
        body: `移除 ${b.dataset.scope} × ${b.dataset.user} 的显式授权？该用户回到默认策略。`,
        danger: true, okText: "删 除",
      }))) return;
      const restore = busy(b);
      await guard(async () => {
        await api(`/api/acl/${encodeURIComponent(b.dataset.scope)}?user=${encodeURIComponent(b.dataset.user)}`, {
          method: "DELETE",
        });
        message("授权行已删除");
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
    title: row ? `编辑授权：${row.scope} × ${row.user}` : "新增 / 更新授权",
    icon: "🛡", okText: "保 存",
    fields: [
      { name: "scope", label: "范围 scope", type: "select", required: true, value: row?.scope,
        options: scopes },
      { name: "user", label: "用户", type: state.users.length ? "select" : "text", required: true,
        value: row?.user, options: state.users.map((u) => [u, u]), placeholder: "username" },
      { name: "role", label: "角色", type: "select", value: row?.role ?? "reader", options: ROLE_OPTIONS, span: 2 },
    ],
    onSubmit: async (v, h) => {
      try {
        await api(`/api/acl/${encodeURIComponent(v.scope)}`, {
          method: "PUT", body: JSON.stringify({ user: v.user, role: v.role }),
        });
        message("授权已保存");
        h.close();
        await reload();
      } catch (e) { h.setError(e.message); }
    },
  });
}

reload();
