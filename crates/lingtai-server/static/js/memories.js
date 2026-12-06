// 记忆库浏览（AntD 风格静态前端）：筛选 + 分页；行点击进独立详情页
// 数据面：GET /api/memories?type&status&scope&limit&offset&include_expired
//        详情/编辑/版本链 → /app/memories/detail?id=（独立路由页）
import { $, api, esc, init } from "./common.js";
import { t } from "./i18n.js";

const PAGE = 50;
const state = { rows: [], total: null, offset: 0, hasNext: false, loading: false };
const filters = { scope: "", type: "", status: "", include_expired: false };

const app = init({
  active: "/app/memories", area: t("common.area.default"), crumb: t("nav.memories"),
  title: t("mem.title"),
  });
const { guard } = app;

const TYPE_TAG = {
  episodic: `<span class="lt-tag blue">${t("mem.type.episodic")}</span>`,
  semantic: `<span class="lt-tag green">${t("mem.type.semantic")}</span>`,
  procedural: `<span class="lt-tag purple">${t("mem.type.procedural")}</span>`,
  feedback: `<span class="lt-tag gold">${t("mem.type.feedback")}</span>`,
  user: `<span class="lt-tag default">${t("mem.type.profile")}</span>`,
};
const STATUS_TAG = {
  active: `<span class="lt-tag green">${t("mem.status.active")}</span>`,
  pending: `<span class="lt-tag gold">${t("mem.status.pending")}</span>`,
  conflict: `<span class="lt-tag red">${t("mem.status.conflict")}</span>`,
  archived: `<span class="lt-tag default">${t("mem.status.archived")}</span>`,
};
const fmtAt = (s) => String(s ?? "").slice(0, 19).replace("T", " ");

// R7-D URL-as-state：载入时 URLSearchParams 初始化，reload 时
// replaceState 同步（页内筛选动作不产生历史条目；分享/刷新不丢）
function loadUrl() {
  const p = new URLSearchParams(location.search);
  filters.scope = p.get("scope") ?? "";
  filters.type = p.get("type") ?? "";
  filters.status = p.get("status") ?? "";
  filters.include_expired = p.get("include_expired") === "1";
  state.offset = Math.max(0, parseInt(p.get("offset") ?? "0", 10) || 0);
}
function syncUrl() {
  const qs = new URLSearchParams();
  if (filters.scope) qs.set("scope", filters.scope);
  if (filters.type) qs.set("type", filters.type);
  if (filters.status) qs.set("status", filters.status);
  if (filters.include_expired) qs.set("include_expired", "1");
  if (state.offset) qs.set("offset", String(state.offset));
  history.replaceState(null, "", qs.toString() ? `?${qs}` : location.pathname);
}

async function reload() {
  state.loading = true;
  syncUrl();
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
      <div class="lt-field"><label>${t("mem.f.scope")}</label>
        <input class="lt-input" name="scope" value="${esc(filters.scope)}" placeholder="personal:default"></div>
      <div class="lt-field"><label>${t("mem.f.type")}</label>
        <select class="lt-select" name="type">
          <option value="">${t("mem.opt.all")}</option>
          <option value="episodic"${filters.type === "episodic" ? " selected" : ""}>${t("mem.opt.episodic")}</option>
          <option value="semantic"${filters.type === "semantic" ? " selected" : ""}>${t("mem.opt.semantic")}</option>
          <option value="procedural"${filters.type === "procedural" ? " selected" : ""}>${t("mem.opt.procedural")}</option>
          <option value="feedback"${filters.type === "feedback" ? " selected" : ""}>${t("mem.opt.feedback")}</option>
          <option value="user"${filters.type === "user" ? " selected" : ""}>${t("mem.opt.profile")}</option>
        </select></div>
      <div class="lt-field"><label>${t("mem.f.status")}</label>
        <select class="lt-select" name="status">
          <option value="">${t("mem.opt.all")}</option>
          <option value="active"${filters.status === "active" ? " selected" : ""}>${t("mem.opt.active")}</option>
          <option value="pending"${filters.status === "pending" ? " selected" : ""}>${t("mem.opt.pending")}</option>
          <option value="conflict"${filters.status === "conflict" ? " selected" : ""}>${t("mem.opt.conflict")}</option>
          <option value="archived"${filters.status === "archived" ? " selected" : ""}>${t("mem.opt.archived")}</option>
        </select></div>
      <div class="lt-field"><label>${t("mem.f.expired")}</label>
        <select class="lt-select" name="include_expired">
          <option value="">${t("mem.opt.exp.no")}</option>
          <option value="1"${filters.include_expired ? " selected" : ""}>${t("mem.opt.exp.yes")}</option>
        </select></div>
      <div class="lt-field"><button class="lt-btn primary" type="submit">${t("mem.search")}</button>
        <button class="lt-btn" type="button" id="btn-reset" style="margin-left:8px">${t("mem.reset")}</button></div>
    </form>
  </div>
</div>`;

  const table = state.rows.length
    ? `<div class="lt-tablewrap"><table class="lt-table">
      <thead><tr><th>${t("mem.h.title")}</th><th>${t("mem.h.type")}</th><th>${t("mem.h.scope")}</th>
        <th>${t("mem.h.status")}</th><th>${t("mem.h.conf")}</th><th>${t("mem.h.modified")}</th></tr></thead>
      <tbody>${state.rows.map((m) => `
        <tr class="rowlink" data-x="${esc(m.id)}" title="${t("mem.rowdetail")}">
          <td class="strong" style="max-width:360px; overflow:hidden; text-overflow:ellipsis; white-space:nowrap">
            ${esc(m.title?.trim() || (m.body ?? "").slice(0, 46)) || t("mem.untitled")}</td>
          <td>${TYPE_TAG[m.type] ?? esc(m.type)}</td>
          <td><code>${esc(m.scope)}</code></td>
          <td>${STATUS_TAG[m.status] ?? esc(m.status)}</td>
          <td>${(m.confidence ?? 0).toFixed(2)}</td>
          <td class="text-body-3">${esc(fmtAt(m.modified_at))}</td>
        </tr>`).join("")}
      </tbody></table></div>`
    : `<div class="lt-empty"><svg viewBox="0 0 64 48"><ellipse cx="32" cy="24" rx="28" ry="17"/>
       <path d="M8 31c5-3 12-4.5 24-4.5S51 28 56 31"/></svg>${t("mem.empty")}</div>`;

  const pager = `
<div class="lt-pager">
  <span class="lt-tag default no-dot">${t("mem.range", { from: esc(state.offset + 1), to: esc(state.offset + state.rows.length) })}</span>
  <button class="lt-btn sm" data-pg="prev" ${state.offset === 0 ? "disabled" : ""}>${t("mem.prev")}</button>
  <button class="lt-btn sm" data-pg="next" ${!state.hasNext ? "disabled" : ""}>${t("mem.next")}</button>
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

loadUrl();
reload();
