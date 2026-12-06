// 记忆库浏览（AntD 风格静态前端）：筛选 + 排序 + 分页；行点击进独立详情页
// 数据面：GET /api/memories?type&status&scope&order&limit&offset&include_expired
//        + /api/scope-facets（R7-I① scope 下拉单源）+ X-Total-Count（R7-I②）
//        详情/编辑/版本链 → /app/memories/detail?id=（独立路由页）
import { $, api, apiMeta, esc, init, relAt } from "./common.js";
import { t } from "./i18n.js";

const PAGE = 50;
const state = { rows: [], total: null, offset: 0, hasNext: false, loading: false };
const filters = { scope: "", type: "", status: "", include_expired: false, order: "" };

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

// R7-D URL-as-state：载入时 URLSearchParams 初始化，reload 时
// replaceState 同步（页内筛选动作不产生历史条目；分享/刷新不丢）。
// R7-I③ 排序同进 URL（order 白名单 wire 值直存）。
function loadUrl() {
  const p = new URLSearchParams(location.search);
  filters.scope = p.get("scope") ?? "";
  filters.type = p.get("type") ?? "";
  filters.status = p.get("status") ?? "";
  filters.include_expired = p.get("include_expired") === "1";
  filters.order = p.get("order") ?? "";
  state.offset = Math.max(0, parseInt(p.get("offset") ?? "0", 10) || 0);
}
function syncUrl() {
  const qs = new URLSearchParams();
  if (filters.scope) qs.set("scope", filters.scope);
  if (filters.type) qs.set("type", filters.type);
  if (filters.status) qs.set("status", filters.status);
  if (filters.include_expired) qs.set("include_expired", "1");
  if (filters.order) qs.set("order", filters.order);
  if (state.offset) qs.set("offset", String(state.offset));
  history.replaceState(null, "", qs.toString() ? `?${qs}` : location.pathname);
}

// R7-I① scope facet 清单（/api/scope-facets 从可见数据取 facet——
// 下拉零手输）；失败静默 []（下拉退化手输 input——见 render 分支）
async function loadScopeFacets() {
  try {
    const j = await api("/api/scope-facets");
    state.facets = Array.isArray(j?.scopes) ? j.scopes : [];
  } catch { state.facets = null; }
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
    if (filters.order) qs.set("order", filters.order);
    qs.set("limit", String(PAGE + 1));
    qs.set("offset", String(state.offset));
    const { data: rows, headers } = await apiMeta(`/api/memories?${qs}`);
    // R7-I②「共 N 条」：头值 = 过滤后行集大小（与窗口行数解耦）；
    // 头缺席（旧形态响应）降级 null——pager 不渲染 total 段
    const total = parseInt(headers.get("x-total-count") ?? "", 10);
    state.total = Number.isNaN(total) ? null : total;
    state.hasNext = rows.length > PAGE;
    state.rows = rows.slice(0, PAGE);
    state.loading = false;
    render();
  });
  if (state.loading) state.loading = false;
}

// R7-I③ 表头排序点击循环：modified_at（单态）→；created_at ⇄
// created_at_asc；confidence ⇄ confidence_asc。同列再点反向。
function cycleSort(col) {
  const order = filters.order;
  if (col === "modified_at") return order === "modified_at" ? "" : "modified_at";
  if (col === "created_at") {
    return order === "created_at" ? "created_at_asc"
      : order === "created_at_asc" ? "" : "created_at";
  }
  return order === "confidence" ? "confidence_asc"
    : order === "confidence_asc" ? "" : "confidence";
}
function sortMark(col) {
  const o = filters.order;
  if (o === col) return " ▼";
  if (col === "created_at" && o === "created_at_asc") return " ▲";
  if (col === "confidence" && o === "confidence_asc") return " ▲";
  return "";
}

function render() {
  // scope 控件：facets 在场 = 下拉（零手输；URL scope 不在清单时
  // append 临时 option 保状态）；facets 缺席（接口失败）= 退化 input
  const scopes = state.facets ?? [];
  const scopeCtl = state.facets
    ? `<select class="lt-select" name="scope">
        <option value="">${t("mem.opt.all")}</option>
        ${scopes.map((s) => `<option value="${esc(s)}"${filters.scope === s ? " selected" : ""}>${esc(s)}</option>`).join("")}
        ${filters.scope && !scopes.includes(filters.scope)
          ? `<option value="${esc(filters.scope)}" selected>${esc(filters.scope)}</option>` : ""}
      </select>`
    : `<input class="lt-input" name="scope" value="${esc(filters.scope)}" placeholder="personal:default">`;

  const filterBar = `
<div class="lt-card" style="margin-bottom:16px">
  <div class="lt-card-body" style="padding:14px 20px">
    <form id="filter-form" class="lt-form" style="grid-template-columns: repeat(auto-fit,minmax(150px,1fr))">
      <div class="lt-field"><label>${t("mem.f.scope")}</label>${scopeCtl}</div>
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

  const sortable = (col, label) =>
    `<th class="sortable" data-sort="${col}" title="${t("mem.sort.hint")}">${label}${sortMark(col)}</th>`;
  const table = state.rows.length
    ? `<div class="lt-tablewrap"><table class="lt-table">
      <thead><tr><th>${t("mem.h.title")}</th><th>${t("mem.h.type")}</th><th>${t("mem.h.scope")}</th>
        <th>${t("mem.h.status")}</th>${sortable("confidence", t("mem.h.conf"))}
        ${sortable("created_at", t("mem.h.created"))}${sortable("modified_at", t("mem.h.modified"))}</tr></thead>
      <tbody>${state.rows.map((m) => `
        <tr class="rowlink" data-x="${esc(m.id)}" title="${t("mem.rowdetail")}">
          <td class="strong" style="max-width:360px; overflow:hidden; text-overflow:ellipsis; white-space:nowrap">
            ${esc(m.title?.trim() || (m.body ?? "").slice(0, 46)) || t("mem.untitled")}</td>
          <td>${TYPE_TAG[m.type] ?? esc(m.type)}</td>
          <td><code>${esc(m.scope)}</code></td>
          <td>${STATUS_TAG[m.status] ?? esc(m.status)}</td>
          <td>${(m.confidence ?? 0).toFixed(2)}</td>
          <td class="text-body-3" style="white-space:nowrap">${relAt(m.created_at)}</td>
          <td class="text-body-3" style="white-space:nowrap">${relAt(m.modified_at)}</td>
        </tr>`).join("")}
      </tbody></table></div>`
    : `<div class="lt-empty"><svg viewBox="0 0 64 48"><ellipse cx="32" cy="24" rx="28" ry="17"/>
       <path d="M8 31c5-3 12-4.5 24-4.5S51 28 56 31"/></svg>${t("mem.empty")}
       <div class="cta">${t("mem.empty.cta")}<pre>${t("mem.empty.cmd")}</pre></div></div>`;

  // R7-I② pager：total 在场 = 「共 N 条 · 第 from–to 条」；缺席沿用区间
  const range = state.total != null
    ? t("mem.total", { n: state.total }) + " · " + t("mem.range", { from: esc(state.offset + 1), to: esc(state.offset + state.rows.length) })
    : t("mem.range", { from: esc(state.offset + 1), to: esc(state.offset + state.rows.length) });
  const pager = `
<div class="lt-pager">
  <span class="lt-tag default no-dot">${range}</span>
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
    filters.scope = ""; filters.type = ""; filters.status = "";
    filters.include_expired = false; filters.order = "";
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
  for (const th of document.querySelectorAll("th.sortable")) {
    th.onclick = () => {
      filters.order = cycleSort(th.dataset.sort);
      state.offset = 0;
      reload();
    };
  }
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
loadScopeFacets().then(reload);
