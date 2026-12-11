// 会话底账（AntD 风格静态前端）：筛选 + 分页；行点击进独立详情页
// 数据面：GET /api/transcripts?q&machine&session_id&project&owner&limit&offset
//        + X-Total-Count（M113/R7-I②「共 N 条」）
//        全文 → /app/transcripts/detail?id=（独立路由页）
import { $, api, apiMeta, esc, init, relAt, userHtml } from "./common.js";
import { t } from "./i18n.js";

const PAGE = 50;
const state = { rows: [], total: null, offset: 0, hasNext: false, loading: false, me: null };
const filters = { q: "", machine: "", session_id: "", project: "", owner: "" };

const app = init({
  active: "/app/transcripts", area: t("common.area.default"), crumb: t("nav.transcripts"),
  title: t("tr.title"),
  });
const { guard } = app;


// R7-D URL-as-state：载入时 URLSearchParams 初始化，reload 时
// replaceState 同步（页内筛选动作不产生历史条目；分享/刷新不丢）
function loadUrl() {
  const p = new URLSearchParams(location.search);
  for (const k of Object.keys(filters)) filters[k] = p.get(k) ?? "";
  state.offset = Math.max(0, parseInt(p.get("offset") ?? "0", 10) || 0);
}
function syncUrl() {
  const qs = new URLSearchParams();
  for (const [k, v] of Object.entries(filters)) if (v) qs.set(k, v);
  if (state.offset) qs.set("offset", String(state.offset));
  history.replaceState(null, "", qs.toString() ? `?${qs}` : location.pathname);
}

async function reload() {
  state.loading = true;
  syncUrl();
  render();
  await guard(async () => {
    const qs = new URLSearchParams();
    for (const [k, v] of Object.entries(filters)) if (v) qs.set(k, v);
    qs.set("limit", String(PAGE + 1));
    qs.set("offset", String(state.offset));
    const [{ data: rows, headers }] = await Promise.all([
      apiMeta(`/api/transcripts?${qs}`), app.people(),
    ]);
    state.me = await app.whoami();
    // R7-I② 头值 = 过滤后行集大小；缺席（旧形态）降级 null
    const total = parseInt(headers.get("x-total-count") ?? "", 10);
    state.total = Number.isNaN(total) ? null : total;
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
    <form id="filter-form" class="lt-form" style="grid-template-columns: repeat(auto-fit,minmax(140px,1fr))">
      <div class="lt-field grow-2"><label>${t("tr.f.q")}</label>
        <input class="lt-input" name="q" value="${esc(filters.q)}" placeholder="${t("tr.ph.q")}"></div>
      <div class="lt-field"><label>${t("tr.f.machine")}</label>
        <input class="lt-input" name="machine" value="${esc(filters.machine)}" placeholder="dev"></div>
      <div class="lt-field"><label>${t("tr.f.session")}</label>
        <input class="lt-input" name="session_id" value="${esc(filters.session_id)}" placeholder="sess-…"></div>
      <div class="lt-field"><label>${t("tr.f.project")}</label>
        <input class="lt-input" name="project" value="${esc(filters.project)}" placeholder="lingtai"></div>
      <div class="lt-field"><label>${t("tr.f.owner")}</label>
        <input class="lt-input" name="owner" value="${esc(filters.owner)}" placeholder="${t("tr.ph.owner")}"></div>
      <div class="lt-field"><button class="lt-btn primary" type="submit">${t("tr.search")}</button>
        <button class="lt-btn" type="button" id="btn-reset" style="margin-left:8px">${t("tr.reset")}</button></div>
    </form>
  </div>
</div>`;

  const table = state.rows.length
    ? `<div class="lt-tablewrap"><table class="lt-table">
      <thead><tr><th>${t("tr.h.at")}</th><th>${t("tr.h.owner")}</th><th>${t("tr.h.machine")}</th>
        <th>${t("tr.h.session")}</th><th>${t("tr.h.agent")}</th><th>${t("tr.h.summary")}</th></tr></thead>
      <tbody>${state.rows.map((r) => {
        // 原文只有所有者本人可读（或经活跃交接单授权）——不是本人的行不做
        // 链接，免得点进去落到 404；判权在服务端，界面不猜交接单授权
        const own = state.me == null || r.owner === state.me;
        return `
        <tr class="${own ? "rowlink" : "row-locked"}"${own
          ? ` data-x="${esc(r.id)}" title="${t("tr.rowdetail")}"`
          : ` title="${t("tr.row.locked")}"`}>
          <td style="white-space:nowrap">${relAt(r.at)}</td>
          <td>${userHtml(r.owner)}${own ? "" : ` <span class="lt-tag default">${t("tr.tag.locked")}</span>`}</td>
          <td>${esc(r.machine)}</td>
          <td><code>${esc((r.session_id ?? "").slice(0, 18))}</code></td>
          <td>${esc(r.agent)}</td>
          <td style="max-width:280px; overflow:hidden; text-overflow:ellipsis; white-space:nowrap">
            ${esc((r.excerpt ?? "").trim().slice(0, 60)) || t("tr.emptycell")}
            ${r.untrusted ? ` <span class="lt-tag gold">${t("tr.tag.external")}</span>` : ""}
            ${r.purged_at ? ` <span class="lt-tag red">${t("tr.tag.purged")}</span>` : ""}
          </td>
        </tr>`;
      }).join("")}
      </tbody></table></div>`
    : `<div class="lt-empty"><svg viewBox="0 0 64 48"><ellipse cx="32" cy="24" rx="28" ry="17"/>
       <path d="M8 31c5-3 12-4.5 24-4.5S51 28 56 31"/></svg>${t("tr.empty")}</div>`;

  const range = state.total != null
    ? t("tr.total", { n: state.total }) + " · " + t("tr.range", { from: esc(state.offset + 1), to: esc(state.offset + state.rows.length) })
    : t("tr.range", { from: esc(state.offset + 1), to: esc(state.offset + state.rows.length) });
  const pager = `
<div class="lt-pager">
  <span class="lt-tag default no-dot">${range}</span>
  <button class="lt-btn sm" data-pg="prev" ${state.offset === 0 ? "disabled" : ""}>${t("tr.prev")}</button>
  <button class="lt-btn sm" data-pg="next" ${!state.hasNext ? "disabled" : ""}>${t("tr.next")}</button>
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
    for (const k of Object.keys(filters)) filters[k] = "";
    state.offset = 0;
    reload();
  };
  const form = $("filter-form");
  if (form) form.onsubmit = (ev) => {
    ev.preventDefault();
    const f = new FormData(ev.target);
    filters.q = String(f.get("q") ?? "").trim();
    filters.machine = String(f.get("machine") ?? "").trim();
    filters.session_id = String(f.get("session_id") ?? "").trim();
    filters.project = String(f.get("project") ?? "").trim();
    filters.owner = String(f.get("owner") ?? "").trim();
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
    tr.onclick = () => { location.href = `/app/transcripts/detail?id=${encodeURIComponent(tr.dataset.x)}`; };
  }
}

loadUrl();
reload();
