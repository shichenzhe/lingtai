// 用户管理（AntD 风格静态前端）：工具栏搜索 + 清单；行点击进独立详情页
// 数据面：GET+POST /api/users（建号模态 → secret 一次可见）
// 详情/令牌族/操作 → /app/users/detail?username=（独立路由页）
import { $, api, esc, init, message, modalForm, showSecret } from "./common.js";

const state = { rows: [], loading: false };
const filters = { q: "", role: "", status: "" };

const app = init({
  active: "/app/users", area: "管理", crumb: "用户",
  title: "用户",
  sub: "账号 / 多令牌 / 超管角色与软禁用；点击行进详情（令牌族 / 导出 / 抹除）。",
});
const { guard } = app;

const fmtAt = (s) => String(s ?? "").slice(0, 19).replace("T", " ");

async function reload() {
  state.loading = true;
  render();
  await guard(async () => {
    state.rows = await api("/api/users");
    state.loading = false;
    render();
  });
  if (state.loading) state.loading = false;
}

function filtered() {
  return state.rows.filter((u) =>
    (!filters.q || u.username.includes(filters.q.trim())) &&
    (!filters.role || (filters.role === "admin" ? u.is_admin : !u.is_admin)) &&
    (!filters.status || (filters.status === "disabled" ? u.disabled_at : !u.disabled_at)));
}

function resetFilters() {
  filters.q = ""; filters.role = ""; filters.status = "";
  render();
}

function render() {
  const rows = filtered();
  const table = rows.length
    ? `<div class="lt-tablewrap"><table class="lt-table">
      <thead><tr><th>用户名</th><th>姓名</th><th>角色</th><th>状态</th>
        <th>创建时间</th></tr></thead>
      <tbody>${rows.map((u) => `
        <tr class="rowlink" data-x="${esc(u.username)}" title="点击进详情">
          <td class="strong">${esc(u.username)}</td>
          <td>${esc(u.display_name || "—")}</td>
          <td>${u.is_admin
            ? `<span class="lt-tag purple">超管</span>`
            : `<span class="lt-tag default">普通</span>`}</td>
          <td>${u.disabled_at
            ? `<span class="lt-tag red">禁用</span>`
            : `<span class="lt-tag green">启用</span>`}</td>
          <td class="text-body-3" style="white-space:nowrap">${esc(fmtAt(u.created_at))}</td>
        </tr>`).join("")}
      </tbody></table></div>`
    : `<div class="lt-empty">当前筛选下无用户</div>`;

  $("page-body").innerHTML = state.loading
    ? `<div class="lt-card lt-spinmask"><div class="lt-card-body">
        <div class="skeleton" style="width:60%"></div>
        <div class="skeleton" style="width:92%"></div>
      </div><span class="lt-spin"></span></div>`
    : `
<div class="lt-card">
  <div class="lt-card-head"><span>用户清单</span>
    <span class="extra lt-tag default no-dot">${state.rows.length} 人</span></div>
  <form id="toolbar" class="lt-toolbar">
    <div class="lt-field grow"><label>用户名</label>
      <input class="lt-input" name="q" value="${esc(filters.q)}" placeholder="用户名子串…"></div>
    <div class="lt-field"><label>角色</label>
      <select class="lt-select" name="role">
        <option value="">全部</option>
        <option value="admin"${filters.role === "admin" ? " selected" : ""}>超管</option>
        <option value="user"${filters.role === "user" ? " selected" : ""}>普通</option>
      </select></div>
    <div class="lt-field"><label>状态</label>
      <select class="lt-select" name="status">
        <option value="">全部</option>
        <option value="enabled"${filters.status === "enabled" ? " selected" : ""}>启用</option>
        <option value="disabled"${filters.status === "disabled" ? " selected" : ""}>禁用</option>
      </select></div>
    <button class="lt-btn primary" type="submit">搜 索</button>
    <button class="lt-btn" type="button" id="btn-reset">重 置</button>
  </form>
  <div class="lt-card-body p0">${table}</div>
</div>`;

  const tb = $("toolbar");
  if (tb) tb.onsubmit = (ev) => {
    ev.preventDefault();
    const f = new FormData(ev.target);
    filters.q = String(f.get("q") ?? "");
    filters.role = f.get("role") ?? "";
    filters.status = f.get("status") ?? "";
    render();
  };
  const rb = $("btn-reset");
  if (rb) rb.onclick = resetFilters;

  for (const tr of document.querySelectorAll("tr.rowlink")) {
    tr.onclick = () => { location.href = `/app/users/detail?username=${encodeURIComponent(tr.dataset.x)}`; };
  }
}

/* ---------- 建号模态（页头按钮） ---------- */

function openCreate() {
  modalForm({
    title: "新建用户", icon: "✚", okText: "建 号",
    fields: [
      { name: "username", label: "用户名", required: true,
        placeholder: "小写字母/数字开头，可含 - _，至多 32 字符" },
      { name: "display_name", label: "姓名（可选）", placeholder: "人读档案" },
      { name: "email", label: "邮箱（可选）", placeholder: "name@example.com" },
      { name: "is_admin", label: "全局超管（旁路 scope ACL）", type: "checkbox", span: 2 },
    ],
    onSubmit: async (v, h) => {
      try {
        const r = await api("/api/users", {
          method: "POST",
          body: JSON.stringify({
            username: v.username.trim(), is_admin: v.is_admin,
            display_name: v.display_name.trim() || null,
            email: v.email.trim() || null,
          }),
        });
        h.close();
        showSecret(`用户 ${r.username} 已创建`, r.token);
        await reload();
      } catch (e) { h.setError(e.message); }
    },
  });
}

app.actions.innerHTML = `<button class="lt-btn primary" id="btn-new">✚ 新建用户</button>`;
$("btn-new").onclick = openCreate;

reload();
