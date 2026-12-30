// 用户管理（AntD 风格静态前端）：工具栏搜索 + 清单；行点击进独立详情页
// 数据面：GET+POST /api/users（建号模态 → secret 一次可见）
// 详情/令牌族/操作 → /app/users/detail?username=（独立路由页）
import { $, api, esc, fmtAt, init, modalForm, fieldTaken, loadView, showSecret, refetchOnReturn } from "./common.js";
import { t } from "./i18n.js";

const state = { rows: [], loading: false, loadError: null };
const filters = { q: "", role: "", status: "" };

const app = init({
  active: "/app/users", area: t("nav.group.admin"), crumb: t("nav.users"),
  title: t("nav.users"),
  });
const { load } = app;


async function reload() {
  await load(state, render, async (signal) => {
    const rows = await api("/api/users", { signal });
    return { rows };
  });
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
      <thead><tr><th>${t("usr.h.username")}</th><th>${t("usr.h.displayname")}</th><th>${t("usr.h.role")}</th><th>${t("usr.h.status")}</th>
        <th>${t("usr.h.created")}</th></tr></thead>
      <tbody>${rows.map((u) => `
        <tr class="rowlink" data-x="${esc(u.username)}" title="${t("usr.rowdetail")}">
          <td class="strong">${esc(u.username)}</td>
          <td>${esc(u.display_name || u.username)}</td>
          <td>${u.is_admin
            ? `<span class="lt-tag purple">${t("usr.tag.admin")}</span>`
            : `<span class="lt-tag default">${t("usr.tag.user")}</span>`}</td>
          <td>${u.disabled_at
            ? `<span class="lt-tag red">${t("usr.tag.disabled")}</span>`
            : `<span class="lt-tag green">${t("usr.tag.enabled")}</span>`}</td>
          <td class="text-body-3" style="white-space:nowrap">${esc(fmtAt(u.created_at))}</td>
        </tr>`).join("")}
      </tbody></table></div>`
    : `<div class="lt-empty">${t("usr.empty")}</div>`;

  const pending = loadView(state, `<div class="lt-card lt-spinmask"><div class="lt-card-body">
        <div class="skeleton" style="width:60%"></div>
        <div class="skeleton" style="width:92%"></div>
      </div><span class="lt-spin"></span></div>`);
  if (pending) { $("page-body").innerHTML = pending; return; }
  $("page-body").innerHTML = `
<div class="lt-card">
  <div class="lt-card-head"><span>${t("usr.list.title")}</span>
    <span class="extra lt-tag default no-dot">${t("usr.count", { n: esc(state.rows.length) })}</span></div>
  <form id="toolbar" class="lt-toolbar">
    <div class="lt-field grow"><label>${t("usr.f.username")}</label>
      <input class="lt-input" name="q" value="${esc(filters.q)}" placeholder="${t("usr.ph.username")}"></div>
    <div class="lt-field"><label>${t("usr.f.role")}</label>
      <select class="lt-select" name="role">
        <option value="">${t("usr.opt.all")}</option>
        <option value="admin"${filters.role === "admin" ? " selected" : ""}>${t("usr.opt.admin")}</option>
        <option value="user"${filters.role === "user" ? " selected" : ""}>${t("usr.opt.user")}</option>
      </select></div>
    <div class="lt-field"><label>${t("usr.f.status")}</label>
      <select class="lt-select" name="status">
        <option value="">${t("usr.opt.all")}</option>
        <option value="enabled"${filters.status === "enabled" ? " selected" : ""}>${t("usr.opt.enabled")}</option>
        <option value="disabled"${filters.status === "disabled" ? " selected" : ""}>${t("usr.opt.disabled")}</option>
      </select></div>
    <button class="lt-btn primary" type="submit">${t("usr.search")}</button>
    <button class="lt-btn" type="button" id="btn-reset">${t("usr.reset")}</button>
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
    title: t("usr.new.title"),
    fields: [
      { name: "username", label: t("usr.f.username"), required: true, hint: t("usr.ph.username.rule"),
        validate: (v) => state.rows.some((u) => u.username === v.trim()) ? fieldTaken(t("usr.f.username")) : "" },
      { name: "display_name", label: t("usr.f.displayname"), required: true, placeholder: t("usr.ph.displayname") },
      { name: "email", label: t("usr.f.email"), html_type: "email", placeholder: t("usr.ph.email"),
        invalid: t("usr.err.email") },
      { name: "is_admin", label: t("usr.admin.label"), type: "checkbox" },
    ],
    onSubmit: async (v, h) => {
      const r = await api("/api/users", {
        method: "POST",
        body: JSON.stringify({
          username: v.username.trim(), is_admin: v.is_admin,
          display_name: v.display_name.trim(),
          email: v.email.trim() || null,
        }),
      });
      h.close();
      showSecret(t("usr.new.done", { user: esc(r.username) }), r.token);
      await reload();
    },
  });
}

app.actions.innerHTML = `<button class="lt-btn primary" id="btn-new">✚ ${t("usr.new.btn")}</button>`;
$("btn-new").onclick = openCreate;

reload();
refetchOnReturn(reload); // 回到本页（bfcache 恢复 / 切回标签页 / 网络恢复）时重验：走后台——没成功加载过的页面照首载分支重跑，见 common.js
