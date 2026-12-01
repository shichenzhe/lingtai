// 用户管理（AntD 风格静态前端）：工具栏搜索 + 清单 + 模态建号 + 令牌族 + GDPR
// 数据面：GET+POST /api/users；POST {u}/reset-token|disable|enable；
//        PATCH+DELETE /api/users/{u}；GET {u}/tokens + DELETE tokens/{id}；
//        GET {u}/export?format=jsonl|md；POST {u}/purge
import { $, api, esc, init, message, confirmAction, busy, modalForm, showSecret } from "./common.js";

const state = { rows: [], loading: false, expanded: new Set(), tokens: new Map() };
const filters = { q: "", role: "", status: "" };

const app = init({
  active: "/app/users", area: "管理", crumb: "用户",
  title: "用户",
  sub: "账号 / 多令牌 / 超管角色与软禁用；令牌明文仅签发时一次可见。导出与抹除为 GDPR 面（M56）。",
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

function render() {
  const rows = filtered();
  const table = rows.length
    ? `<div class="lt-tablewrap"><table class="lt-table">
      <thead><tr><th style="width:30px"></th><th>用户名</th><th>角色</th><th>状态</th>
        <th>创建时间</th><th style="text-align:right">操作</th></tr></thead>
      <tbody>${rows.map((u) => {
        const open = state.expanded.has(u.username);
        const disabled = !!u.disabled_at;
        return `
        <tr class="expandable" data-x="${esc(u.username)}">
          <td><span class="caret ${open ? "open" : ""}">›</span></td>
          <td class="strong">${esc(u.username)}</td>
          <td>${u.is_admin
            ? `<span class="lt-tag purple">超管</span>`
            : `<span class="lt-tag default">普通</span>`}</td>
          <td>${disabled
            ? `<span class="lt-tag red">禁用</span>`
            : `<span class="lt-tag green">启用</span>`}</td>
          <td class="text-body-3" style="white-space:nowrap">${esc(fmtAt(u.created_at))}</td>
          <td style="white-space:nowrap; text-align:right">
            <button class="lt-btn sm" data-op="reset" data-u="${esc(u.username)}">重置令牌</button>
            <button class="lt-btn sm" data-op="toggle-admin" data-u="${esc(u.username)}">${u.is_admin ? "撤超管" : "设超管"}</button>
            <button class="lt-btn sm ${disabled ? "" : "danger-ghost"}" data-op="toggle-disable" data-u="${esc(u.username)}">${disabled ? "启用" : "禁用"}</button>
            <a class="lt-btn sm link" href="/api/users/${encodeURIComponent(u.username)}/export?format=md" target="_blank">导出 MD</a>
            <a class="lt-btn sm link" href="/api/users/${encodeURIComponent(u.username)}/export?format=jsonl" target="_blank">JSONL</a>
          </td>
        </tr>
        ${open ? `<tr><td></td><td colspan="5" class="detail-cell">${userDetail(u)}</td></tr>` : ""}`;
      }).join("")}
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

  for (const tr of document.querySelectorAll("tr.expandable")) {
    tr.onclick = async (ev) => {
      if (ev.target.closest("[data-op],[data-tk],[data-danger]")) return;
      const u = tr.dataset.x;
      state.expanded.has(u) ? state.expanded.delete(u) : state.expanded.add(u);
      render();
      if (state.expanded.has(u) && !state.tokens.has(u)) {
        try {
          const tks = await api(`/api/users/${encodeURIComponent(u)}/tokens`);
          state.tokens.set(u, tks);
          if (state.expanded.has(u)) render();
        } catch (e) { app.banner(e.message); }
      }
    };
  }
}

function userDetail(u) {
  const tks = state.tokens.get(u.username);
  const tkRows = tks
    ? (tks.length ? tks.map((t) => `
      <tr>
        <td><code>#${t.id}</code></td>
        <td>${esc(t.label)}</td>
        <td class="text-body-3">${esc(fmtAt(t.created_at))}</td>
        <td class="text-body-3">${t.expires_at ? esc(fmtAt(t.expires_at)) : "永久"}</td>
        <td style="text-align:right"><button class="lt-btn sm danger-ghost" data-tk="${t.id}" data-u="${esc(u.username)}">吊销</button></td>
      </tr>`).join("")
      : `<tr><td colspan="5" class="text-body-3" style="padding:10px 14px">（无令牌）</td></tr>`)
    : `<tr><td colspan="5"><div class="lt-spinmask" style="min-height:50px"><span class="lt-spin"></span></div></td></tr>`;
  return `
<div class="mem-detail">
  <div class="kv"><span class="k">令牌</span><span class="v">
    <div class="lt-tablewrap"><table class="lt-table">
      <thead><tr><th>ID</th><th>标签</th><th>签发</th><th>到期</th><th style="text-align:right">操作</th></tr></thead>
      <tbody>${tkRows}</tbody></table></div>
    <p class="text-body-3" style="margin:6px 0 0">hash 不出门——列表仅标签面；吊销幂等（204）。</p></span></div>
  <div class="actions-row">
    <span class="text-body-3">危险区：</span>
    <button class="lt-btn sm danger" data-danger="delete" data-u="${esc(u.username)}">删除用户</button>
    <button class="lt-btn sm danger" data-danger="purge" data-u="${esc(u.username)}">抹除全部数据（GDPR）</button>
  </div>
</div>`;
}

/* ---------- 建号模态（页头按钮） ---------- */

function openCreate() {
  modalForm({
    title: "新建用户", icon: "✚", okText: "建 号",
    fields: [
      { name: "username", label: "用户名", required: true, span: 2,
        placeholder: "小写字母/数字开头，可含 - _，至多 32 字符" },
      { name: "is_admin", label: "全局超管（旁路 scope ACL）", type: "checkbox", span: 2 },
    ],
    onSubmit: async (v, h) => {
      try {
        const r = await api("/api/users", {
          method: "POST", body: JSON.stringify({ username: v.username.trim(), is_admin: v.is_admin }),
        });
        h.close();
        showSecret(`用户 ${r.username} 已创建`, r.token);
        await reload();
      } catch (e) { h.setError(e.message); }
    },
  });
}

/* ---------- 操作 ---------- */

async function runOp(op, username, btn) {
  const enc = encodeURIComponent(username);
  if (op === "reset") {
    if (!(await confirmAction({
      title: "重置令牌确认",
      body: `${username} 的全部既有令牌将立即失效（多令牌一并重置），新令牌随即签发。`,
      danger: true, okText: "重 置",
    }))) return;
    const restore = busy(btn);
    await guard(async () => {
      const r = await api(`/api/users/${enc}/reset-token`, { method: "POST" });
      showSecret(`用户 ${r.username} 的新令牌`, r.token);
      state.tokens.delete(username);
      await reload();
    });
    restore();
    return;
  }
  if (op === "toggle-admin") {
    const target = !state.rows.find((u) => u.username === username)?.is_admin;
    const restore = busy(btn);
    await guard(async () => {
      await api(`/api/users/${enc}`, { method: "PATCH", body: JSON.stringify({ is_admin: target }) });
      message(target ? "已设为超管" : "已撤销超管");
      await reload();
    });
    restore();
    return;
  }
  if (op === "toggle-disable") {
    const disabled = !!state.rows.find((u) => u.username === username)?.disabled_at;
    if (!disabled && !(await confirmAction({
      title: "禁用确认", body: `${username} 将立即认证失效（软禁用，可再启用）。`, danger: true, okText: "禁 用",
    }))) return;
    const restore = busy(btn);
    await guard(async () => {
      await api(`/api/users/${enc}/${disabled ? "enable" : "disable"}`, { method: "POST" });
      message(disabled ? "已启用" : "已禁用");
      await reload();
    });
    restore();
  }
}

async function runDanger(kind, username, btn) {
  const enc = encodeURIComponent(username);
  const conf = kind === "delete"
    ? { title: "删除用户确认", body: `删除账号 ${username}（含令牌族）？记忆与底账数据保留（孤儿归 default 域）。`, danger: true, okText: "删 除" }
    : { title: "抹除全部数据确认", body: `GDPR 分层抹除 ${username} 的记忆 / 底账 / 图谱 / 索引全部数据（不可恢复）！账号一并移除。`, danger: true, okText: "抹 除" };
  if (!(await confirmAction(conf))) return;
  const restore = busy(btn);
  await guard(async () => {
    if (kind === "delete") await api(`/api/users/${enc}`, { method: "DELETE" });
    else await api(`/api/users/${enc}/purge`, { method: "POST" });
    message(kind === "delete" ? "用户已删除" : "数据已抹除");
    state.expanded.delete(username);
    state.tokens.delete(username);
    await reload();
  });
  restore();
}

async function revokeToken(username, id, btn) {
  const restore = busy(btn);
  await guard(async () => {
    await api(`/api/users/${encodeURIComponent(username)}/tokens/${id}`, { method: "DELETE" });
    message("令牌已吊销");
    const tks = await api(`/api/users/${encodeURIComponent(username)}/tokens`);
    state.tokens.set(username, tks);
    render();
  });
  restore();
}

$("page-body").addEventListener("click", (ev) => {
  const op = ev.target.closest("[data-op]");
  if (op) { ev.stopPropagation(); runOp(op.dataset.op, op.dataset.u, op); return; }
  const tk = ev.target.closest("[data-tk]");
  if (tk) { ev.stopPropagation(); revokeToken(tk.dataset.u, tk.dataset.tk, tk); return; }
  const dg = ev.target.closest("[data-danger]");
  if (dg) { ev.stopPropagation(); runDanger(dg.dataset.danger, dg.dataset.u, dg); }
});

app.actions.innerHTML = `<button class="lt-btn primary" id="btn-new">✚ 新建用户</button>`;
$("btn-new").onclick = openCreate;

reload();
