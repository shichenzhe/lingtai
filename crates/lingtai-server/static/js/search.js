// 搜索首页（AntD 风格静态前端）：hybrid 检索（向量召回 + RRF 融合 + 条件 rerank）
// 数据面：GET /api/search?q=&type=&scope=&limit=20&offset=（响应包络 {hits, graph_hits?}）
// R7-E：命中词前端高亮 + type/scope 过滤组合 + offset 翻页；R7-D：URL-as-state
import { $, api, esc, fmtAt, init, loadScopeNames, loadView, scopeDatalistHtml, scopeHtml, refetchOnReturn } from "./common.js";
import { t } from "./i18n.js";

const PAGE = 20;
const state = { q: "", hits: [], graphHits: [], searched: false, loading: false, offset: 0, hasNext: false, loadError: null };
const filters = { type: "", scope: "" };

const app = init({
  active: "/app/search", area: t("common.area.default"), crumb: t("nav.search"),
  title: t("nav.search"),
  });
const { load } = app;

const TYPE_TAG = {
  episodic: `<span class="lt-tag blue">${t("search.type.episodic")}</span>`,
  semantic: `<span class="lt-tag green">${t("search.type.semantic")}</span>`,
  procedural: `<span class="lt-tag purple">${t("search.type.procedural")}</span>`,
  feedback: `<span class="lt-tag gold">${t("search.type.feedback")}</span>`,
  user: `<span class="lt-tag default">${t("search.type.profile")}</span>`,
};

// R7-D URL-as-state：载入时 URLSearchParams 初始化 state，变更时
// replaceState 同步（页内筛选动作不产生历史条目——后退回到来源页，
// 分享/刷新不丢；账本默认裁决 replaceState）
function loadUrl() {
  const p = new URLSearchParams(location.search);
  state.q = p.get("q") ?? "";
  filters.type = p.get("type") ?? "";
  filters.scope = p.get("scope") ?? "";
  state.offset = Math.max(0, parseInt(p.get("offset") ?? "0", 10) || 0);
}
function syncUrl() {
  const qs = new URLSearchParams();
  if (state.q.trim()) qs.set("q", state.q.trim());
  if (filters.type) qs.set("type", filters.type);
  if (filters.scope) qs.set("scope", filters.scope);
  if (state.offset) qs.set("offset", String(state.offset));
  history.replaceState(null, "", qs.toString() ? `?${qs}` : location.pathname);
}

async function run() {
  const q = state.q.trim();
  if (!q) return;
  state.searched = true;
  syncUrl();
  await load(state, render, async (signal) => {
    const qs = new URLSearchParams({ q, limit: String(PAGE + 1), offset: String(state.offset) });
    if (filters.type) qs.set("type", filters.type);
    if (filters.scope) qs.set("scope", filters.scope);
    const [d] = await Promise.all([api(`/api/search?${qs}`, { signal }), loadScopeNames()]);
    return { hasNext: (d.hits ?? []).length > PAGE, hits: (d.hits ?? []).slice(0, PAGE), graphHits: d.graph_hits ?? [] };
  });
}

// R7-E ① 命中词前端高亮：esc 后按查询词逐个包 <mark>（split/join 防
// 嵌套替换击穿已生成标签；中文按原文子串——不做分词级还原，业界纯
// 前端高亮默认做法）
function highlight(text, q) {
  let s = esc(String(text ?? ""));
  for (const term of q.split(/\s+/).filter(Boolean)) {
    const te = esc(term);
    if (te) s = s.split(te).join(`<mark>${te}</mark>`);
  }
  return s;
}

function render() {
  const searchBox = `
<div class="lt-card" style="margin-bottom:16px">
  <div class="lt-card-body" style="padding:18px 20px">
    <form id="search-form" style="display:flex;gap:10px;flex-wrap:wrap">
      <input class="lt-input" id="q" name="q" value="${esc(state.q)}" placeholder="${t("search.placeholder")}"
        autocomplete="off" style="flex:1; min-width:220px; height:38px; font-size:15px">
      <select class="lt-select" name="type" style="width:130px; height:38px">
        <option value="">${t("search.f.type.all")}</option>
        <option value="episodic"${filters.type === "episodic" ? " selected" : ""}>${t("search.type.episodic")}</option>
        <option value="semantic"${filters.type === "semantic" ? " selected" : ""}>${t("search.type.semantic")}</option>
        <option value="procedural"${filters.type === "procedural" ? " selected" : ""}>${t("search.type.procedural")}</option>
        <option value="feedback"${filters.type === "feedback" ? " selected" : ""}>${t("search.type.feedback")}</option>
        <option value="user"${filters.type === "user" ? " selected" : ""}>${t("search.type.profile")}</option>
      </select>
      <input class="lt-input" name="scope" value="${esc(filters.scope)}" placeholder="${t("search.f.scope.ph")}"
        list="scope-options" autocomplete="off" style="width:170px; height:38px">
      ${scopeDatalistHtml("scope-options")}
      <button class="lt-btn primary" type="submit" style="height:38px; padding:0 22px">${t("search.submit")}</button>
    </form>
  </div>
</div>`;

  let results = loadView(state, `<div class="lt-card lt-spinmask"><div class="lt-card-body">
      <div class="skeleton" style="width:70%"></div>
      <div class="skeleton" style="width:90%"></div>
      <div class="skeleton" style="width:55%"></div>
    </div><span class="lt-spin"></span></div>`);
  if (results === null && !state.searched) {
    results = `<div class="lt-empty"><svg viewBox="0 0 64 48">
      <circle cx="27" cy="21" r="13"/><path d="M37 31 50 44"/></svg>
      ${t("search.empty.hint")}</div>`;
  } else if (results === null && !state.hits.length) {
    // R7-I⑤ 无结果改写建议：给出可操作的检索改写方向（而非裸「无命中」）
    results = `<div class="lt-empty">${t("search.empty.nohit")}
      <div class="cta">${t("search.rewrite.hint")}</div></div>`;
  } else if (results === null) {
    results = `
<div class="lt-card"><div class="lt-card-head"><span>${t("search.hit.count", { n: esc(state.hits.length) })}</span></div>
  <div class="lt-card-body" style="display:flex;flex-direction:column;gap:2px">
    ${state.hits.map((m) => `
    <div class="lt-hit rowclick" data-x="${esc(m.id)}" title="${t("search.rowdetail")}">
      <div class="hit-head">
        <span class="title">${highlight(m.title?.trim() || (m.body ?? "").replace(/\s+/g, " ").slice(0, 40), state.q) || t("search.untitled")}</span>
        ${TYPE_TAG[m.type] ?? esc(m.type)}
        ${scopeHtml(m.scope)}
        <span class="text-body-3" style="margin-left:auto">${esc(fmtAt(m.modified_at))} · ${t("search.conf", { v: esc((m.confidence ?? 0).toFixed(2)) })}</span>
      </div>
      <div class="hit-body">${highlight(snippet(m.body), state.q)}</div>
    </div>`).join("")}
  </div>
</div>
<div class="lt-pager">
  <button class="lt-btn sm" data-pg="prev" ${state.offset === 0 ? "disabled" : ""}>${t("search.prev")}</button>
  <button class="lt-btn sm" data-pg="next" ${!state.hasNext ? "disabled" : ""}>${t("search.next")}</button>
</div>`;
    if (state.graphHits.length) {
      results += `
<div class="lt-card" style="margin-top:16px"><div class="lt-card-head"><span>${t("search.graph.count", { n: esc(state.graphHits.length) })}</span></div>
  <div class="lt-card-body" style="display:flex;gap:8px;flex-wrap:wrap">
    ${state.graphHits.map((g) => `<span class="lt-tag purple no-dot">${esc(typeof g === "string" ? g : JSON.stringify(g))}</span>`).join("")}
  </div></div>`;
    }
  }

  $("page-body").innerHTML = searchBox + results;
  const form = $("search-form");
  if (form) form.onsubmit = (ev) => {
    ev.preventDefault();
    const f = new FormData(ev.target);
    state.q = String(f.get("q") ?? "");
    filters.type = String(f.get("type") ?? "");
    filters.scope = String(f.get("scope") ?? "").trim();
    state.offset = 0;
    run();
  };
  if ($("q") && !state.searched) $("q").focus();
  for (const b of document.querySelectorAll("[data-pg]")) {
    b.onclick = () => {
      if (b.dataset.pg === "prev") state.offset = Math.max(0, state.offset - PAGE);
      else state.offset += PAGE;
      run();
    };
  }
  for (const hit of document.querySelectorAll(".lt-hit.rowclick")) {
    hit.onclick = () => { location.href = `/app/memories/detail?id=${encodeURIComponent(hit.dataset.x)}`; };
  }
}

const snippet = (body) => {
  const s = String(body ?? "").replace(/\s+/g, " ").trim();
  return s.length > 180 ? s.slice(0, 180) + "…" : s || t("search.empty.body");
};

loadUrl();
refetchOnReturn(run); // 回到本页（bfcache 恢复 / 切回标签页 / 网络恢复）时重验：走后台——没成功加载过的页面照首载分支重跑，见 common.js（没有查询词时 run 早退）
if (state.q.trim()) run();
else {
  render();
  loadScopeNames().then(render); // 建议清单就位后重绘（未检索时只补范围建议）
}
