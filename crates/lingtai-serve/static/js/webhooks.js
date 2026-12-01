// Webhooks 订阅管理（AntD 风格静态前端）：建订 / 启停 / 回放 / 删除
// 数据面：GET+POST /api/webhooks；PATCH+DELETE /api/webhooks/{id}；
//        POST /api/webhooks/{id}/replay {after?}（M72 游标回拨重投）
// secret 建订响应一次可见（R-M64-4）；管理门（超管/信任态）由服务端裁定。
import { $, api, esc, init, message, confirmAction, busy, showSecret } from "./common.js";

const state = { rows: [], loading: false };

const app = init({
  active: "/app/webhooks", area: "管理", crumb: "Webhooks",
  title: "Webhooks",
  sub: "事件外发订阅（HMAC-SHA256 签名）；拉取游标投递，回放可回拨补历史。",
});
const { guard } = app;

const KIND_FAMILIES = [
  ["memories.*", "记忆入库/失效"],
  ["memory.*", "编辑/弃用/反馈"],
  ["dream.*", "提炼管道"],
  ["handoff.*", "交接单"],
  ["conflicts.*", "矛盾审计"],
  ["user.*", "账号治理"],
  ["team.*", "团队/归属/档位"],
];
const fmtAt = (s) => String(s ?? "").slice(0, 19).replace("T", " ");

async function reload() {
  state.loading = true;
  render();
  await guard(async () => {
    state.rows = await api("/api/webhooks");
    state.loading = false;
    render();
  });
  if (state.loading) state.loading = false;
}

function render() {
  const createCard = `
<div class="lt-card" style="margin-bottom:16px">
  <div class="lt-card-head"><span>新建订阅</span></div>
  <div class="lt-card-body" style="padding:14px 20px">
    <form id="hook-form" class="lt-form" style="grid-template-columns: 1.6fr auto">
      <div class="lt-field"><label>接收端点（http/https） <span class="req">*</span></label>
        <input class="lt-input" name="url" required placeholder="https://example.invalid/hook"></div>
      <div class="lt-field"><button class="lt-btn primary" type="submit">创建订阅</button></div>
      <div class="lt-field grow-2"><label>事件过滤（族通配，可多选；不选 = 全部事件）</label>
        <div style="display:flex;gap:14px;flex-wrap:wrap;padding-top:6px">
          ${KIND_FAMILIES.map(([v, name]) => `<label style="display:flex;gap:4px;align-items:center;white-space:nowrap">
            <input type="checkbox" name="kinds" value="${v}"> ${name} <code class="text-body-3">${v}</code></label>`).join("")}
        </div></div>
      <div class="lt-field"><label>精确 kind 补充（逗号分隔）</label>
        <input class="lt-input" name="extra" placeholder="memories.approved"></div>
      <div class="lt-field"><label>签名密钥</label>
        <input class="lt-input" name="secret" placeholder="留空 = 服务端生成（≥16 字符可自备）"></div>
    </form>
    <p class="lt-hint">HMAC-SHA256 签名密钥仅在创建响应一次性显示（管理面此后只见尾 4 位）。</p>
  </div>
</div>`;

  const table = state.rows.length
    ? `<div class="lt-tablewrap"><table class="lt-table">
      <thead><tr><th>接收端点</th><th>事件过滤</th><th>状态</th><th>密钥尾</th>
        <th>投递游标</th><th>创建时间</th><th style="text-align:right">操作</th></tr></thead>
      <tbody>${state.rows.map((w) => `
        <tr>
          <td class="strong" style="max-width:300px; overflow:hidden; text-overflow:ellipsis; white-space:nowrap" title="${esc(w.url)}">${esc(w.url)}</td>
          <td>${w.kinds?.length
            ? w.kinds.map((k) => `<span class="lt-tag blue no-dot">${esc(k)}</span>`).join(" ")
            : `<span class="text-body-3">全部事件</span>`}</td>
          <td>${w.enabled
            ? `<span class="lt-tag green">启用</span>`
            : `<span class="lt-tag red">停用</span>`}</td>
          <td><code>…${esc(w.secret_tail)}</code></td>
          <td><code style="font-size:12px">${esc(w.last_delivered_id?.slice(0, 16) || "—")}</code></td>
          <td class="text-body-3" style="white-space:nowrap">${esc(fmtAt(w.created_at))}</td>
          <td style="white-space:nowrap; text-align:right">
            <button class="lt-btn sm" data-op="toggle" data-id="${esc(w.id)}" data-on="${w.enabled ? 1 : 0}">${w.enabled ? "停用" : "启用"}</button>
            <button class="lt-btn sm" data-op="replay" data-id="${esc(w.id)}">回放</button>
            <button class="lt-btn sm danger-ghost" data-op="delete" data-id="${esc(w.id)}">删除</button>
          </td>
        </tr>`).join("")}
      </tbody></table></div>`
    : `<div class="lt-empty">暂无订阅</div>`;

  $("page-body").innerHTML = state.loading
    ? `<div class="lt-card lt-spinmask"><div class="lt-card-body">
        <div class="skeleton" style="width:60%"></div>
        <div class="skeleton" style="width:85%"></div>
      </div><span class="lt-spin"></span></div>`
    : `${createCard}
<div class="lt-card"><div class="lt-card-head"><span>订阅清单</span>
  <span class="extra lt-tag default no-dot">${state.rows.length} 条</span></div>
  <div class="lt-card-body p0">${table}</div></div>`;

  const form = $("hook-form");
  if (form) form.onsubmit = async (ev) => {
    ev.preventDefault();
    const f = new FormData(ev.target);
    const kinds = [...new Set([
      ...f.getAll("kinds").map(String),
      ...String(f.get("extra") ?? "").split(",").map((s) => s.trim()).filter(Boolean),
    ])];
    const secretRaw = String(f.get("secret") ?? "").trim();
    const restore = busy(ev.target.querySelector("button[type=submit]"));
    await guard(async () => {
      const r = await api("/api/webhooks", {
        method: "POST",
        body: JSON.stringify({ url: String(f.get("url") ?? "").trim(), kinds, secret: secretRaw || undefined }),
      });
      form.reset();
      showSecret(`订阅 ${r.url.slice(0, 40)} 的签名密钥`, r.secret);
      await reload();
    });
    restore();
  };
}

/* ---------- 行操作 ---------- */

$("page-body").addEventListener("click", async (ev) => {
  const b = ev.target.closest("[data-op]");
  if (!b) return;
  ev.stopPropagation();
  const { op, id } = b.dataset;
  const enc = encodeURIComponent(id);
  if (op === "toggle") {
    const on = b.dataset.on === "1";
    const restore = busy(b);
    await guard(async () => {
      await api(`/api/webhooks/${enc}`, { method: "PATCH", body: JSON.stringify({ enabled: !on }) });
      message(!on ? "已启用" : "已停用");
      await reload();
    });
    restore();
  } else if (op === "replay") {
    if (!(await confirmAction({
      title: "回放确认",
      body: "游标回拨到最早并重投全部历史事件（重复投递由接收端幂等处理）？缺省 after = 全量回放。",
      okText: "回 放",
    }))) return;
    const restore = busy(b);
    await guard(async () => {
      await api(`/api/webhooks/${enc}/replay`, { method: "POST", body: JSON.stringify({}) });
      message("回放已触发（游标已回拨）");
      await reload();
    });
    restore();
  } else if (op === "delete") {
    if (!(await confirmAction({
      title: "删除订阅确认", body: `删除 ${id.slice(0, 16)}…？投递立即停止。`, danger: true, okText: "删 除",
    }))) return;
    const restore = busy(b);
    await guard(async () => {
      await api(`/api/webhooks/${enc}`, { method: "DELETE" });
      message("订阅已删除");
      await reload();
    });
    restore();
  }
});

app.actions.innerHTML = `<button class="lt-btn" id="btn-refresh">↻ 刷新</button>`;
$("btn-refresh").onclick = () => reload();

reload();
