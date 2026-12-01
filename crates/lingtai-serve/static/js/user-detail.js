// 用户详情页（独立路由 /app/users/detail?username=）：账号信息 + 令牌族 + 操作 + 危险区
// 数据面：GET /api/users + /api/users/{u}/tokens；POST reset-token|disable|enable；
//        PATCH+DELETE /api/users/{u}；DELETE tokens/{id}；GET export；POST purge
import { $, api, esc, init, message, confirmAction, busy, showSecret, modalForm } from "./common.js";

const username = new URLSearchParams(location.search).get("username") ?? "";
const state = { u: null, tokens: [], loading: true };

const app = init({
  active: "/app/users", area: "管理", crumb: "用户详情",
  title: "用户详情",
  sub: username ? "" : "缺少 username 参数",
});
const { guard } = app;
const fmtAt = (s) => (s ? String(s).slice(0, 19).replace("T", " ") : "—");

async function reload() {
  if (!username) return;
  state.loading = true;
  render();
  await guard(async () => {
    const [rows, tokens] = await Promise.all([
      api("/api/users"),
      api(`/api/users/${encodeURIComponent(username)}/tokens`),
    ]);
    state.u = rows.find((r) => r.username === username) ?? null;
    state.tokens = tokens;
    state.loading = false;
    render();
  });
  if (state.loading) state.loading = false;
}

function render() {
  if (state.loading) {
    $("page-body").innerHTML = `<div class="lt-card lt-spinmask"><div class="lt-card-body">
      <div class="skeleton" style="width:50%"></div><div class="skeleton" style="width:85%"></div>
    </div><span class="lt-spin"></span></div>`;
    return;
  }
  if (!state.u) { $("page-body").innerHTML = `<div class="lt-empty">未找到该用户</div>`; return; }
  const u = state.u;
  const disabled = !!u.disabled_at;
  const enc = encodeURIComponent(u.username);
  $("page-body").innerHTML = `
<div class="lt-card" style="margin-bottom:16px">
  <div class="lt-card-head"><span>${esc(u.username)}</span>
    <span class="extra">${u.is_admin
      ? `<span class="lt-tag purple">超管</span>` : `<span class="lt-tag default">普通</span>`}
      ${disabled ? `<span class="lt-tag red">禁用</span>` : `<span class="lt-tag green">启用</span>`}
      <button class="lt-btn sm" id="btn-back">← 返回列表</button></span></div>
  <div class="lt-card-body">
    <div class="mem-detail">
      <div class="kv"><span class="k">用户名</span><span class="v"><b>${esc(u.username)}</b></span></div>
      <div class="kv"><span class="k">姓名</span><span class="v">${esc(u.display_name || "—")}</span></div>
      <div class="kv"><span class="k">邮箱</span><span class="v">${esc(u.email || "—")}</span></div>
      <div class="kv"><span class="k">角色</span><span class="v">${u.is_admin ? "全局超管（旁路 scope ACL）" : "普通用户"}</span></div>
      <div class="kv"><span class="k">状态</span><span class="v">${disabled ? `禁用（${esc(fmtAt(u.disabled_at))}）` : "启用中"}</span></div>
      <div class="kv"><span class="k">创建时间</span><span class="v">${esc(fmtAt(u.created_at))}</span></div>
      <div class="kv"><span class="k">令牌</span><span class="v">${state.tokens.length} 枚（hash 不出门，列表仅标签面）</span></div>
      <div class="actions-row">
        <button class="lt-btn primary sm" id="btn-edit">✎ 编辑</button>
        <button class="lt-btn sm" id="btn-reset">重置令牌</button>
        <button class="lt-btn sm ${disabled ? "" : "danger-ghost"}" id="btn-disable">${disabled ? "启用" : "禁用"}</button>
        <a class="lt-btn sm link" href="/api/users/${enc}/export?format=md" target="_blank">导出 MD</a>
        <a class="lt-btn sm link" href="/api/users/${enc}/export?format=jsonl" target="_blank">JSONL</a>
      </div>
      <div class="actions-row">
        <span class="text-body-3">危险区：</span>
        <button class="lt-btn sm danger" id="btn-delete">删除用户</button>
        <button class="lt-btn sm danger" id="btn-purge">抹除全部数据（GDPR）</button>
      </div>
    </div>
  </div>
</div>
<div class="lt-card">
  <div class="lt-card-head"><span>令牌族（${state.tokens.length} 枚）</span></div>
  <div class="lt-card-body p0">${state.tokens.length
    ? `<div class="lt-tablewrap"><table class="lt-table">
      <thead><tr><th>ID</th><th>标签</th><th>签发</th><th>到期</th><th style="text-align:right">操作</th></tr></thead>
      <tbody>${state.tokens.map((t) => `
        <tr>
          <td><code>#${t.id}</code></td>
          <td>${esc(t.label)}</td>
          <td class="text-body-3">${esc(fmtAt(t.created_at))}</td>
          <td class="text-body-3">${t.expires_at ? esc(fmtAt(t.expires_at)) : "永久"}</td>
          <td style="text-align:right"><button class="lt-btn sm danger-ghost" data-tk="${t.id}">吊销</button></td>
        </tr>`).join("")}
      </tbody></table></div>`
    : `<div class="lt-empty">无令牌（认证不可用——重置令牌可再签发）</div>`}
  </div>
</div>`;

  $("btn-back").onclick = () => { location.href = "/app/users"; };
  $("btn-edit").onclick = () => {
    modalForm({
      title: `编辑用户：${u.username}`, icon: "✎", okText: "保 存",
      fields: [
        { name: "display_name", label: "姓名", value: u.display_name ?? "", placeholder: "人读档案（可选）" },
        { name: "email", label: "邮箱", value: u.email ?? "", placeholder: "name@example.com（可选）" },
        { name: "is_admin", label: "全局超管（旁路 scope ACL）", type: "checkbox", value: u.is_admin, span: 2 },
      ],
      onSubmit: async (v, h) => {
        // is_admin 必填（wire 契约）恒带现值；档案字段仅在变化时携带
        const body = { is_admin: v.is_admin };
        if (v.display_name.trim() !== (u.display_name ?? "")) body.display_name = v.display_name.trim();
        if (v.email.trim() !== (u.email ?? "")) body.email = v.email.trim();
        try {
          await api(`/api/users/${encodeURIComponent(u.username)}`, {
            method: "PATCH", body: JSON.stringify(body),
          });
          message("用户已保存");
          h.close();
          await reload();
        } catch (e) { h.setError(e.message); }
      },
    });
  };
  $("btn-reset").onclick = async (ev) => {
    if (!(await confirmAction({
      title: "重置令牌确认",
      body: `${u.username} 的全部既有令牌将立即失效（多令牌一并重置），新令牌随即签发。`,
      danger: true, okText: "重 置",
    }))) return;
    const restore = busy(ev.target);
    await guard(async () => {
      const r = await api(`/api/users/${enc}/reset-token`, { method: "POST" });
      showSecret(`用户 ${r.username} 的新令牌`, r.token);
      await reload();
    });
    restore();
  };
  $("btn-disable").onclick = async (ev) => {
    if (!disabled && !(await confirmAction({
      title: "禁用确认", body: `${u.username} 将立即认证失效（软禁用，可再启用）。`, danger: true, okText: "禁 用",
    }))) return;
    const restore = busy(ev.target);
    await guard(async () => {
      await api(`/api/users/${enc}/${disabled ? "enable" : "disable"}`, { method: "POST" });
      message(disabled ? "已启用" : "已禁用");
      await reload();
    });
    restore();
  };
  $("btn-delete").onclick = () => runDanger("delete");
  $("btn-purge").onclick = () => runDanger("purge");
  for (const b of document.querySelectorAll("[data-tk]")) {
    b.onclick = async () => {
      const restore = busy(b);
      await guard(async () => {
        await api(`/api/users/${enc}/tokens/${b.dataset.tk}`, { method: "DELETE" });
        message("令牌已吊销");
        await reload();
      });
      restore();
    };
  }
}

async function runDanger(kind) {
  const conf = kind === "delete"
    ? { title: "删除用户确认", body: `删除账号 ${username}（含令牌族）？记忆与底账数据保留（孤儿归 default 域）。`, danger: true, okText: "删 除" }
    : { title: "抹除全部数据确认", body: `GDPR 分层抹除 ${username} 的记忆 / 底账 / 图谱 / 索引全部数据（不可恢复）！账号一并移除。`, danger: true, okText: "抹 除" };
  if (!(await confirmAction(conf))) return;
  await guard(async () => {
    if (kind === "delete") await api(`/api/users/${encodeURIComponent(username)}`, { method: "DELETE" });
    else await api(`/api/users/${encodeURIComponent(username)}/purge`, { method: "POST" });
    message(kind === "delete" ? "用户已删除" : "数据已抹除");
    location.href = "/app/users";
  });
}

reload();
