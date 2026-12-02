// 搜索首页（AntD 风格静态前端）：hybrid 检索（向量召回 + RRF 融合 + 条件 rerank）
// 数据面：GET /api/search?q=&limit=20（M47 起包络 {hits, graph_hits?}）
import { $, api, esc, init } from "./common.js";
import { t } from "./i18n.js";

const state = { q: "", hits: [], graphHits: [], searched: false, loading: false };

const app = init({
  active: "/app/search", area: t("common.area.default"), crumb: t("nav.search"),
  title: t("nav.search"),
  });
const { guard } = app;

const TYPE_TAG = {
  episodic: `<span class="lt-tag blue">${t("search.type.episodic")}</span>`,
  semantic: `<span class="lt-tag green">${t("search.type.semantic")}</span>`,
  procedural: `<span class="lt-tag purple">${t("search.type.procedural")}</span>`,
  feedback: `<span class="lt-tag gold">${t("search.type.feedback")}</span>`,
  user: `<span class="lt-tag default">${t("search.type.profile")}</span>`,
};
const fmtAt = (s) => String(s ?? "").slice(0, 19).replace("T", " ");

async function run() {
  const q = state.q.trim();
  if (!q) return;
  state.loading = true;
  state.searched = true;
  render();
  await guard(async () => {
    const d = await api(`/api/search?q=${encodeURIComponent(q)}&limit=20`);
    state.hits = d.hits ?? [];
    state.graphHits = d.graph_hits ?? [];
    state.loading = false;
    render();
  });
  if (state.loading) state.loading = false;
}

function render() {
  const searchBox = `
<div class="lt-card" style="margin-bottom:16px">
  <div class="lt-card-body" style="padding:18px 20px">
    <form id="search-form" style="display:flex;gap:10px">
      <input class="lt-input" id="q" name="q" value="${esc(state.q)}" placeholder="${t("search.placeholder")}"
        autocomplete="off" style="flex:1; height:38px; font-size:15px">
      <button class="lt-btn primary" type="submit" style="height:38px; padding:0 22px">${t("search.submit")}</button>
    </form>
  </div>
</div>`;

  let results;
  if (state.loading) {
    results = `<div class="lt-card lt-spinmask"><div class="lt-card-body">
      <div class="skeleton" style="width:70%"></div>
      <div class="skeleton" style="width:90%"></div>
      <div class="skeleton" style="width:55%"></div>
    </div><span class="lt-spin"></span></div>`;
  } else if (!state.searched) {
    results = `<div class="lt-empty"><svg viewBox="0 0 64 48">
      <circle cx="27" cy="21" r="13"/><path d="M37 31 50 44"/></svg>
      ${t("search.empty.hint")}</div>`;
  } else if (!state.hits.length) {
    results = `<div class="lt-empty">${t("search.empty.nohit")}</div>`;
  } else {
    results = `
<div class="lt-card"><div class="lt-card-head"><span>${t("search.hit.count", { n: esc(state.hits.length) })}</span></div>
  <div class="lt-card-body" style="display:flex;flex-direction:column;gap:2px">
    ${state.hits.map((m) => `
    <div class="lt-hit rowclick" data-x="${esc(m.id)}" title="${t("search.rowdetail")}">
      <div class="hit-head">
        <span class="title">${esc(m.title?.trim() || (m.body ?? "").replace(/\s+/g, " ").slice(0, 40)) || t("search.untitled")}</span>
        ${TYPE_TAG[m.type] ?? esc(m.type)}
        <code>${esc(m.scope)}</code>
        <span class="text-body-3" style="margin-left:auto">${esc(fmtAt(m.modified_at))} · ${t("search.conf", { v: esc((m.confidence ?? 0).toFixed(2)) })}</span>
      </div>
      <div class="hit-body">${esc(snippet(m.body))}</div>
    </div>`).join("")}
  </div>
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
    state.q = $("q").value;
    run();
  };
  if ($("q") && !state.searched) $("q").focus();
  for (const hit of document.querySelectorAll(".lt-hit.rowclick")) {
    hit.onclick = () => { location.href = `/app/memories/detail?id=${encodeURIComponent(hit.dataset.x)}`; };
  }
}

const snippet = (body) => {
  const s = String(body ?? "").replace(/\s+/g, " ").trim();
  return s.length > 180 ? s.slice(0, 180) + "…" : s || t("search.empty.body");
};

render();
