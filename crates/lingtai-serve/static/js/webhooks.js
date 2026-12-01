// Webhooks 订阅管理（AntD 风格静态前端）：工具栏搜索 + 模态建订 + 启停/回放/删除
// 数据面：GET+POST /api/webhooks；PATCH+DELETE /api/webhooks/{id}；
//        POST /api/webhooks/{id}/replay {after?}（M72 游标回拨重投）
import { $, api, esc, init, message, confirmAction, busy, modalForm, showSecret } from "./common.js";

const state = { rows: [], loading: false };
const filters = { q: "", kind: "", status: "" };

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

function filtered() {
  return state.rows.filter((w) =>
    (!filters.q || w.url.includes(filters.q.trim())) &&
    (!filters.kind || (w.kinds ?? []).includes(filters.kind)) &&
    (!filters.status || (filters.status === "enabled" ? w.enabled : !w.enabled)));
}

function render() {
  const rows = filtered();
  const table = rows.length
    ? `<div class="lt-tablewrap"><table class="lt-table">
      <thead><tr><th>接收端点</th><th>事件过滤</th><th>状态</th><th>密钥尾</th>
        <th>投递游标</th><th>创建时间</th><th style="text-align:right">操作</th></tr></thead>
      <tbody>${rows.map((w) => `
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
            <button class="lt-btn sm" data-op="edit" data-id="${esc(w.id)}">编辑</button>
            <button class="lt-btn sm" data-op="replay" data-id="${esc(w.id)}">回放</button>
            <button class="lt-btn sm danger-ghost" data-op="delete" data-id="${esc(w.id)}">删除</button>
          </td>
        </tr>`).join("")}
      </tbody></table></div>`
    : `<div class="lt-empty">当前筛选下无订阅</div>`;

  $("page-body").innerHTML = state.loading
    ? `<div class="lt-card lt-spinmask"><div class="lt-card-body">
        <div class="skeleton" style="width:60%"></div>
        <div class="skeleton" style="width:85%"></div>
      </div><span class="lt-spin"></span></div>`
    : `
<div class="lt-card">
  <div class="lt-card-head"><span>订阅清单</span>
    <span class="extra lt-tag default no-dot">${state.rows.length} 条</span></div>
  <form id="toolbar" class="lt-toolbar">
    <div class="lt-field grow"><label>接收端点</label>
      <input class="lt-input" name="q" value="${esc(filters.q)}" placeholder="URL 子串…"></div>
    <div class="lt-field"><label>事件族</label>
      <select class="lt-select" name="kind"><option value="">全部</option>${
        KIND_FAMILIES.map(([v, l]) => `<option value="${v}"${filters.kind === v ? " selected" : ""}>${l}（${v}）</option>`).join("")}</select></div>
    <div class="lt-field"><label>状态</label>
      <select class="lt-select" name="status">
        <option value="">全部</option>
        <option value="enabled"${filters.status === "enabled" ? " selected" : ""}>启用</option>
        <option value="disabled"${filters.status === "disabled" ? " selected" : ""}>停用</option>
      </select></div>
    <button class="lt-btn primary" type="submit">搜 索</button>
    <button class="lt-btn" type="button" id="btn-reset">重 置</button>
  </form>
  <div class="lt-card-body p0">${table}</div>
</div>
<p class="text-body-3" style="margin:10px 2px 0">HMAC-SHA256 签名密钥仅在创建响应一次性显示（管理面此后只见尾 4 位）。</p>`;

  const rst = $("btn-reset");
  if (rst) rst.onclick = () => { filters.q = ""; filters.kind = ""; filters.status = ""; render(); };
  const tb = $("toolbar");
  if (tb) tb.onsubmit = (ev) => {
    ev.preventDefault();
    const f = new FormData(ev.target);
    filters.q = String(f.get("q") ?? "");
    filters.kind = f.get("kind") ?? "";
    filters.status = f.get("status") ?? "";
    render();
  };
}

/* ---------- 建订 / 编辑模态 ---------- */

function openForm(w) {
  modalForm({
    title: w ? `编辑订阅（${w.url.slice(0, 36)}…）` : "新建订阅", icon: w ? "✎" : "✚",
    okText: w ? "保 存" : "创建订阅",
    fields: [
      { name: "url", label: "接收端点（http/https）", required: true, value: w?.url, span: 2,
        placeholder: "https://example.invalid/hook" },
      ...KIND_FAMILIES.map(([v, l]) => ({
        name: `k_${v.replace(/[.*]/g, "_")}`, label: `${l}（${v}）`, type: "checkbox",
        value: w ? (w.kinds ?? []).includes(v) : false,
      })),
      { name: "extra", label: "精确 kind 补充（逗号分隔）", value: w
        ? (w.kinds ?? []).filter((k) => !k.endsWith(".*")).join(",") : "", span: 2,
        placeholder: "memories.approved" },
      ...(w ? [] : [{ name: "secret", label: "签名密钥（可空 = 服务端生成）", span: 2,
        placeholder: "留空自动生成（自备须 ≥16 字符）" }]),
    ],
    onSubmit: async (v, h) => {
      const kinds = [...new Set([
        ...KIND_FAMILIES.filter(([fam]) => v[`k_${fam.replace(/[.*]/g, "_")}`]).map(([fam]) => fam),
        ...String(v.extra ?? "").split(",").map((s) => s.trim()).filter(Boolean),
      ])];
      try {
        if (w) {
          await api(`/api/webhooks/${encodeURIComponent(w.id)}`, {
            method: "PATCH", body: JSON.stringify({ url: v.url.trim(), kinds }),
          });
          message("订阅已保存");
        } else {
          const secretRaw = String(v.secret ?? "").trim();
          const r = await api("/api/webhooks", {
            method: "POST",
            body: JSON.stringify({ url: v.url.trim(), kinds, secret: secretRaw || undefined }),
          });
          showSecret(`订阅 ${r.url.slice(0, 40)} 的签名密钥`, r.secret);
        }
        h.close();
        await reload();
      } catch (e) { h.setError(e.message); }
    },
  });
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
  } else if (op === "edit") {
    const w = state.rows.find((x) => x.id === id);
    if (w) openForm(w);
  } else if (op === "replay") {
    if (!(await confirmAction({
      title: "回放确认",
      body: "游标回拨到最早并重投全部历史事件（重复投递由接收端幂等处理）？",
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

app.actions.innerHTML = `<button class="lt-btn primary" id="btn-new">✚ 新建订阅</button>`;
$("btn-new").onclick = () => openForm(null);

reload();
