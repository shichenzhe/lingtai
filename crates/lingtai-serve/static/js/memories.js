// 记忆库浏览（AntD 风格静态前端）：筛选 + 分页；行点击进独立详情页
// 数据面：GET /api/memories?type&status&scope&limit&offset&include_expired
//        详情/编辑/版本链 → /app/memories/detail?id=（独立路由页）
import { $, api, esc, init } from "./common.js";

const PAGE = 50;
const state = { rows: [], total: null, offset: 0, hasNext: false, loading: false };
const filters = { scope: "", type: "", status: "", include_expired: false };

const app = init({
  active: "/app/memories", area: "工作台", crumb: "记忆",
  title: "记忆库",
  sub: "全部本人可见记忆（跨库行级可见性由服务端裁定）；点击行进详情（编辑 / 版本链 / 回滚）。",
});
const { guard } = app;

const TYPE_TAG = {
  episodic: `<span class="lt-tag blue">情景</span>`,
  semantic: `<span class="lt-tag green">语义</span>`,
  procedural: `<span class="lt-tag purple">程序性</span>`,
  feedback: `<span class="lt-tag gold">反馈</span>`,
  user: `<span class="lt-tag default">画像</span>`,
};
const STATUS_TAG = {
  active: `<span class="lt-tag green">启用</span>`,
  pending: `<span class="lt-tag gold">待审</span>`,
  conflict: `<span class="lt-tag red">矛盾</span>`,
  archived: `<span class="lt-tag default">禁用</span>`,
};
const fmtAt = (s) => String(s ?? "").slice(0, 19).replace("T", " ");

async function reload() {
  state.loading = true;
  render();
  await guard(async () => {
    const qs = new URLSearchParams();
    if (filters.scope) qs.set("scope", filters.scope);
    if (filters.type) qs.set("type", filters.type);
    if (filters.status) qs.set("status", filters.status);
    if (filters.include_expired) qs.set("include_expired", "true");
    qs.set("limit", String(PAGE + 1));
    qs.set("offset", String(state.offset));
    const rows = await api(`/api/memories?${qs}`);
    state.total = state.offset + rows.length;
    state.hasNext = rows.length > PAGE;
    state.rows = rows.slice(0, PAGE);
    state.loading = false;
    render();
  });
  if (state.loading) state.loading = false;
}

function render() {
  const filterBar = `
<div class="lt-card" style="margin-bottom:16px">
  <div class="lt-card-body" style="padding:14px 20px">
    <form id="filter-form" class="lt-form" style="grid-template-columns: repeat(auto-fit,minmax(150px,1fr))">
      <div class="lt-field"><label>范围 scope</label>
        <input class="lt-input" name="scope" value="${esc(filters.scope)}" placeholder="personal:default"></div>
      <div class="lt-field"><label>类型</label>
        <select class="lt-select" name="type">
          <option value="">全部</option>
          <option value="episodic"${filters.type === "episodic" ? " selected" : ""}>情景 episodic</option>
          <option value="semantic"${filters.type === "semantic" ? " selected" : ""}>语义 semantic</option>
          <option value="procedural"${filters.type === "procedural" ? " selected" : ""}>程序性 procedural</option>
          <option value="feedback"${filters.type === "feedback" ? " selected" : ""}>反馈 feedback</option>
          <option value="user"${filters.type === "user" ? " selected" : ""}>画像 user</option>
        </select></div>
      <div class="lt-field"><label>状态</label>
        <select class="lt-select" name="status">
          <option value="">全部</option>
          <option value="active"${filters.status === "active" ? " selected" : ""}>启用 active</option>
          <option value="pending"${filters.status === "pending" ? " selected" : ""}>待审 pending</option>
          <option value="conflict"${filters.status === "conflict" ? " selected" : ""}>矛盾 conflict</option>
          <option value="archived"${filters.status === "archived" ? " selected" : ""}>禁用 archived</option>
        </select></div>
      <div class="lt-field"><label>含过期</label>
        <select class="lt-select" name="include_expired">
          <option value="">否（缺省）</option>
          <option value="1"${filters.include_expired ? " selected" : ""}>是（治理巡检）</option>
        </select></div>
      <div class="lt-field"><button class="lt-btn primary" type="submit">搜 索</button>
        <button class="lt-btn" type="button" id="btn-reset" style="margin-left:8px">重 置</button></div>
    </form>
  </div>
</div>`;

  const table = state.rows.length
    ? `<div class="lt-tablewrap"><table class="lt-table">
      <thead><tr><th>标题 / 摘要</th><th>类型</th><th>范围</th>
        <th>状态</th><th>置信度</th><th>修改时间</th></tr></thead>
      <tbody>${state.rows.map((m) => `
        <tr class="rowlink" data-x="${esc(m.id)}" title="点击进详情">
          <td class="strong" style="max-width:360px; overflow:hidden; text-overflow:ellipsis; white-space:nowrap">
            ${esc(m.title?.trim() || (m.body ?? "").slice(0, 46) || "（无题）")}</td>
          <td>${TYPE_TAG[m.type] ?? esc(m.type)}</td>
          <td><code>${esc(m.scope)}</code></td>
          <td>${STATUS_TAG[m.status] ?? esc(m.status)}</td>
          <td>${(m.confidence ?? 0).toFixed(2)}</td>
          <td class="text-body-3">${esc(fmtAt(m.modified_at))}</td>
        </tr>`).join("")}
      </tbody></table></div>`
    : `<div class="lt-empty"><svg viewBox="0 0 64 48"><ellipse cx="32" cy="24" rx="28" ry="17"/>
       <path d="M8 31c5-3 12-4.5 24-4.5S51 28 56 31"/></svg>当前筛选下无记忆行</div>`;

  const pager = `
<div class="lt-pager">
  <span class="lt-tag default no-dot">第 ${state.offset + 1}–${state.offset + state.rows.length} 条</span>
  <button class="lt-btn sm" data-pg="prev" ${state.offset === 0 ? "disabled" : ""}>← 上一页</button>
  <button class="lt-btn sm" data-pg="next" ${!state.hasNext ? "disabled" : ""}>下一页 →</button>
</div>`;

  $("page-body").innerHTML = state.loading
    ? `<div class="lt-card lt-spinmask"><div class="lt-card-body">
        <div class="skeleton" style="width:60%"></div>
        <div class="skeleton" style="width:92%"></div>
        <div class="skeleton" style="width:74%"></div>
      </div><span class="lt-spin"></span></div>`
    : `${filterBar}
<div class="lt-card"><div class="lt-card-body p0">${table}</div></div>
${pager}`;

  const rst = $("btn-reset");
  if (rst) rst.onclick = () => {
    filters.scope = ""; filters.type = ""; filters.status = ""; filters.include_expired = false;
    state.offset = 0;
    reload();
  };
  const form = $("filter-form");
  if (form) form.onsubmit = (ev) => {
    ev.preventDefault();
    const f = new FormData(ev.target);
    filters.scope = String(f.get("scope") ?? "").trim();
    filters.type = f.get("type") ?? "";
    filters.status = f.get("status") ?? "";
    filters.include_expired = Boolean(f.get("include_expired"));
    state.offset = 0;
    reload();
  };
  for (const b of document.querySelectorAll("[data-pg]")) {
    b.onclick = () => {
      if (b.dataset.pg === "prev") state.offset = Math.max(0, state.offset - PAGE);
      else state.offset += PAGE;
      reload();
    };
  }
  for (const tr of document.querySelectorAll("tr.rowlink")) {
    tr.onclick = () => { location.href = `/app/memories/detail?id=${encodeURIComponent(tr.dataset.x)}`; };
  }
}

reload();
