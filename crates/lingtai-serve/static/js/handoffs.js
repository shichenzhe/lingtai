// 交接单（AntD 风格静态前端）：筛选 + 分页；行点击进独立详情页（流转操作在详情页）
// 数据面：GET /api/handoffs?direction&status；POST /api/handoffs（建单模态）
// 详情/流转 → /app/handoffs/detail?id=（独立路由页）
import { $, api, esc, init, message, modalForm } from "./common.js";

const state = { rows: [], loading: false };
const filters = { direction: "all", status: new Set(["pending", "accepted"]) };

const app = init({
  active: "/app/handoffs", area: "工作台", crumb: "交接单",
  title: "交接单",
  sub: "跨用户/跨机工作位移交台账；点击行进详情执行流转（接手 / 改派 / 婉拒 / 撤单 / 完成）。",
});
const { guard } = app;

const STATUS_TAG = {
  pending: `<span class="lt-tag gold">待接</span>`,
  accepted: `<span class="lt-tag blue">已接</span>`,
  done: `<span class="lt-tag green">完成</span>`,
  cancelled: `<span class="lt-tag default">已撤</span>`,
};
const fmtAt = (s) => (s ? String(s).slice(0, 19).replace("T", " ") : "—");

async function reload() {
  state.loading = true;
  render();
  await guard(async () => {
    const qs = new URLSearchParams({ direction: filters.direction });
    if (filters.status.size) qs.set("status", [...filters.status].join(","));
    state.rows = await api(`/api/handoffs?${qs}`);
    state.loading = false;
    render();
  });
  if (state.loading) state.loading = false;
}

function render() {
  const filterBar = `
<div class="lt-card" style="margin-bottom:16px">
  <div class="lt-card-body" style="padding:14px 20px">
    <form id="filter-form" class="lt-form" style="display:flex;gap:24px;flex-wrap:wrap;align-items:end">
      <div class="lt-field"><label>方向</label>
        <select class="lt-select" name="direction">
          <option value="all"${filters.direction === "all" ? " selected" : ""}>全部（己方两向）</option>
          <option value="in"${filters.direction === "in" ? " selected" : ""}>收到的（to = 我）</option>
          <option value="out"${filters.direction === "out" ? " selected" : ""}>发起的（from = 我）</option>
        </select></div>
      <div class="lt-field"><label>状态（多选，缺省 = 在手工作集）</label>
        <div style="display:flex;gap:12px;padding-top:6px">
          ${[["pending", "待接"], ["accepted", "已接"], ["done", "完成"], ["cancelled", "已撤"]]
            .map(([v, name]) => `<label style="display:flex;gap:4px;align-items:center;white-space:nowrap">
              <input type="checkbox" name="status" value="${v}"${filters.status.has(v) ? " checked" : ""}> ${name}</label>`).join("")}
        </div></div>
      <div class="lt-field"><button class="lt-btn primary" type="submit">搜 索</button>
        <button class="lt-btn" type="button" id="btn-reset" style="margin-left:8px">重 置</button></div>
    </form>
  </div>
</div>`;

  const table = state.rows.length
    ? `<div class="lt-tablewrap"><table class="lt-table">
      <thead><tr><th>单号</th><th>发起人 → 受赠人</th>
        <th>状态</th><th>摘要（note.state）</th><th>创建时间</th><th>关闭时间</th></tr></thead>
      <tbody>${state.rows.map((h) => `
        <tr class="rowlink" data-x="${esc(h.id)}" title="点击进详情">
          <td><code>${esc(h.id.slice(0, 16))}</code></td>
          <td style="white-space:nowrap">${esc(h.from_user)} <span class="text-body-3">→</span> <b>${esc(h.to_user)}</b></td>
          <td>${STATUS_TAG[h.status] ?? esc(h.status)}</td>
          <td style="max-width:300px; overflow:hidden; text-overflow:ellipsis; white-space:nowrap">
            ${esc(firstLine(h.note?.state) || "（空）")}</td>
          <td class="text-body-3" style="white-space:nowrap">${esc(fmtAt(h.created_at))}</td>
          <td class="text-body-3" style="white-space:nowrap">${esc(fmtAt(h.closed_at))}</td>
        </tr>`).join("")}
      </tbody></table></div>`
    : `<div class="lt-empty"><svg viewBox="0 0 64 48"><ellipse cx="32" cy="24" rx="28" ry="17"/>
       <path d="M8 31c5-3 12-4.5 24-4.5S51 28 56 31"/></svg>当前筛选下无交接单</div>`;

  $("page-body").innerHTML = state.loading
    ? `<div class="lt-card lt-spinmask"><div class="lt-card-body">
        <div class="skeleton" style="width:60%"></div>
        <div class="skeleton" style="width:92%"></div>
        <div class="skeleton" style="width:74%"></div>
      </div><span class="lt-spin"></span></div>`
    : `${filterBar}
<div class="lt-card"><div class="lt-card-body p0">${table}</div></div>`;

  const rst = $("btn-reset");
  if (rst) rst.onclick = () => {
    filters.direction = "all";
    filters.status = new Set(["pending", "accepted"]);
    reload();
  };
  const form = $("filter-form");
  if (form) form.onsubmit = (ev) => {
    ev.preventDefault();
    const f = new FormData(ev.target);
    filters.direction = f.get("direction") ?? "all";
    filters.status = new Set(f.getAll("status").map(String));
    reload();
  };
  for (const tr of document.querySelectorAll("tr.rowlink")) {
    tr.onclick = () => { location.href = `/app/handoffs/detail?id=${encodeURIComponent(tr.dataset.x)}`; };
  }
}

const firstLine = (v) => {
  if (typeof v === "string") return v.split("\n")[0].trim();
  if (Array.isArray(v)) return v.map(String).join("；").slice(0, 80);
  return v == null ? "" : JSON.stringify(v).slice(0, 80);
};

/* ---------- 建单模态（页头按钮触发） ---------- */

function openCreate() {
  modalForm({
    title: "新建交接单", icon: "✚", okText: "建 单",
    fields: [
      { name: "to_user", label: "受赠人 to_user", required: true, placeholder: "username" },
      { name: "to_machine", label: "受赠机器 to_machine", placeholder: "可选" },
      { name: "to_agent", label: "受赠代理 to_agent", placeholder: "可选" },
      { name: "parent", label: "续交父单 parent", placeholder: "可选（单号前缀）" },
      { name: "state", label: "现状 state（一行一句）", type: "textarea", required: true, rows: 2, span: 2 },
      { name: "decisions", label: "决策 decisions（一行一条）", type: "textarea", required: true, rows: 2, span: 2 },
      { name: "next_steps", label: "后续 next_steps（一行一条）", type: "textarea", required: true, rows: 2, span: 2 },
      { name: "pitfalls", label: "陷阱 pitfalls（一行一条）", type: "textarea", required: true, rows: 2, span: 2 },
    ],
    onSubmit: async (v, h) => {
      const lines = (s) => s.split("\n").map((x) => x.trim()).filter(Boolean);
      try {
        const r = await api("/api/handoffs", {
          method: "POST",
          body: JSON.stringify({
            to_user: v.to_user.trim(),
            to_machine: v.to_machine.trim() || null,
            to_agent: v.to_agent.trim() || null,
            parent_handoff_id: v.parent.trim() || null,
            note: {
              state: lines(v.state), decisions: lines(v.decisions),
              next_steps: lines(v.next_steps), pitfalls: lines(v.pitfalls),
            },
            docs: [], memory_snapshots: [], session_refs: [],
          }),
        });
        message(`交接单已创建（${r.id.slice(0, 12)}…）`);
        h.close();
        await reload();
      } catch (e) { h.setError(e.message); }
    },
  });
}

app.actions.innerHTML = `<button class="lt-btn primary" id="btn-new">✚ 新建交接单</button>`;
$("btn-new").onclick = openCreate;

reload();
