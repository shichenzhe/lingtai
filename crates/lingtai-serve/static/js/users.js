// 用户管理（AntD 风格静态前端）：建号 / 令牌族 / 角色 / 软禁用 / 导出 / 抹除
// 数据面：GET+POST /api/users；POST {u}/reset-token|disable|enable；
//        PATCH+DELETE /api/users/{u}；GET {u}/tokens + DELETE tokens/{id}；
//        GET {u}/export?format=jsonl|md；POST {u}/purge
// 用户族管理门（仅超管；无鉴权信任态放行同源）——403 由服务端裁定横幅提示。
import { $, api, esc, init, message, confirmAction, busy } from "./common.js";

const state = { rows: [], loading: false, expanded: new Set(), tokens: new Map() };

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

function render() {
  const createCard = `
<div class="lt-card" style="margin-bottom:16px">
  <div class="lt-card-head"><span>新建用户</span></div>
  <div class="lt-card-body" style="padding:14px 20px">
    <form id="user-form" class="lt-form" style="grid-template-columns: 1fr auto auto">
      <div class="lt-field"><label>用户名 <span class="req">*</span></label>
        <input class="lt-input" name="username" required placeholder="小写字母/数字开头，可含 - _，至多 32 字符"></div>
      <div class="lt-field" style="justify-self:end"><label>超管</label>
        <label style="display:flex;gap:6px;align-items:center;padding-top:6px">
          <input type="checkbox" name="is_admin"> 全局超管（旁路 scope ACL）</label></div>
      <div class="lt-field"><button class="lt-btn primary" type="submit">建 号</button></div>
    </form>
  </div>
</div>`;

  const table = state.rows.length
    ? `<div class="lt-tablewrap"><table class="lt-table">
      <thead><tr><th style="width:30px"></th><th>用户名</th><th>角色</th><th>状态</th>
        <th>创建时间</th><th style="text-align:right">操作</th></tr></thead>
      <tbody>${state.rows.map((u) => {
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
    : `<div class="lt-empty">暂无用户</div>`;

  $("page-body").innerHTML = state.loading
    ? `<div class="lt-card lt-spinmask"><div class="lt-card-body">
        <div class="skeleton" style="width:60%"></div>
        <div class="skeleton" style="width:92%"></div>
      </div><span class="lt-spin"></span></div>`
    : `${createCard}
<div class="lt-card"><div class="lt-card-head"><span>用户清单</span>
  <span class="extra lt-tag default no-dot">${state.rows.length} 人</span></div>
  <div class="lt-card-body p0">${table}</div></div>`;

  const form = $("user-form");
  if (form) form.onsubmit = async (ev) => {
    ev.preventDefault();
    const f = new FormData(ev.target);
    const username = String(f.get("username") ?? "").trim();
    const is_admin = Boolean(f.get("is_admin"));
    const restore = busy(ev.target.querySelector("button[type=submit]"));
    await guard(async () => {
      const r = await api("/api/users", {
        method: "POST", body: JSON.stringify({ username, is_admin }),
      });
      form.reset();
      showToken(`用户 ${r.username} 已创建`, r.token);
      await reload();
    });
    restore();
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

/* ---------- 令牌一次可见模态 ---------- */

function showToken(title, token) {
  let dlg = $("lt-token");
  if (!dlg) {
    dlg = document.createElement("dialog");
    dlg.id = "lt-token";
    dlg.className = "lt-modal";
    dlg.innerHTML = `
      <div class="lt-modal-head"><span class="icon">🔑</span><span data-title></span></div>
      <div class="lt-modal-body">
        <p class="text-body-3" style="margin:0 0 10px">令牌明文仅此一次可见（服务端只存 hash）；请立即复制保存：</p>
        <div style="display:flex;gap:8px;align-items:center">
          <code data-token style="flex:1; word-break:break-all; padding:8px 10px;
            background:var(--ant-bg-spotlight); border-radius:6px"></code>
          <button class="lt-btn sm" id="token-copy">复制</button>
        </div>
      </div>
      <div class="lt-modal-foot"><button class="lt-btn primary" id="token-close">我已保存</button></div>`;
    document.body.appendChild(dlg);
    $("token-copy").onclick = async () => {
      try { await navigator.clipboard.writeText(dlg.querySelector("[data-token]").textContent); message("已复制到剪贴板"); }
      catch { message("复制失败，请手动选择复制", false); }
    };
    $("token-close").onclick = () => dlg.close();
  }
  dlg.querySelector("[data-title]").textContent = title;
  dlg.querySelector("[data-token]").textContent = token;
  dlg.showModal();
}

/* ---------- 操作 ---------- */

async function runOp(op, username, btn) {
  const enc = encodeURIComponent(username);
  // confirm 先行（取消不进 busy），通过后 busy → guard → restore
  if (op === "reset") {
    if (!(await confirmAction({
      title: "重置令牌确认",
      body: `${username} 的全部既有令牌将立即失效（多令牌一并重置），新令牌随即签发。`,
      danger: true, okText: "重 置",
    }))) return;
    const restore = busy(btn);
    await guard(async () => {
      const r = await api(`/api/users/${enc}/reset-token`, { method: "POST" });
      showToken(`用户 ${r.username} 的新令牌`, r.token);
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

app.actions.innerHTML = `<button class="lt-btn" id="btn-refresh">↻ 刷新</button>`;
$("btn-refresh").onclick = () => reload();

reload();
