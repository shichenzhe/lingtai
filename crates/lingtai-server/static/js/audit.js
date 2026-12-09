// 审计事件浏览（M115/R8-C，超管门）：kind 下拉（响应包络 kinds 单源）+
// actor 补全（行集聚合 datalist）+ since/until 时间窗 + offset 分页；
// 行点击行内展开 payload 全文（handoff-detail.js lt-pre 先例）。
// 数据面：GET /api/audit?kind&actor&since&until&limit&offset——包络
// {events,total,kinds}（total 在包络、不在响应头）；非超管 403 走
// guard 横幅既有形态（users.js 口径）。
import { $, api, esc, init, relAt } from "./common.js";
import { t } from "./i18n.js";

const PAGE = 50;
const state = {
  kinds: [], kind: "", actor: "", since: "", until: "",
  offset: 0, total: 0, hits: [], loading: false,
};
let expanded = null; // 展开行的事件 id

const app = init({
  active: "/app/audit", area: t("nav.group.admin"), crumb: t("nav.audit"),
  title: t("audit.title"),
});
const { guard } = app;

// datetime-local 值 → RFC3339（空串/非法省键；半开区间 [since, until)）
const toIso = (v) => {
  if (!v) return "";
  const d = new Date(v);
  return Number.isNaN(d.getTime()) ? "" : d.toISOString();
};
// payload 摘要：单行 JSON 截断 60 字符
const brief = (p) => {
  const s = JSON.stringify(p ?? {});
  return s.length > 60 ? `${s.slice(0, 60)}…` : s;
};

async function fetchPage() {
  const qs = new URLSearchParams();
  if (state.kind) qs.set("kind", state.kind);
  if (state.actor.trim()) qs.set("actor", state.actor.trim());
  const since = toIso(state.since), until = toIso(state.until);
  if (since) qs.set("since", since);
  if (until) qs.set("until", until);
  qs.set("limit", String(PAGE));
  qs.set("offset", String(state.offset));
  const r = await api(`/api/audit?${qs}`);
  state.kinds = r.kinds ?? [];
  state.total = r.total ?? 0;
  state.hits = r.events ?? [];
}

async function reload() {
  state.loading = true;
  expanded = null;
  render();
  await guard(async () => {
    await fetchPage();
    // offset 越界（窗口空但全量非空——筛选收紧/数据淘汰后）回 0 重查
    if (state.offset > 0 && state.hits.length === 0 && state.total > 0) {
      state.offset = 0;
      await fetchPage();
    }
    state.loading = false;
    render();
  });
  if (state.loading) state.loading = false;
}

function render() {
  // actor 补全：当前行集 distinct（翻页/筛选后随 reload 刷新）
  const actors = [...new Set(state.hits.map((e) => e.actor).filter(Boolean))].sort();
  const datalist = `<datalist id="audit-actors">${
    actors.map((a) => `<option value="${esc(a)}">`).join("")}</datalist>`;

  const table = state.hits.length
    ? `<div class="lt-tablewrap"><table class="lt-table">
      <thead><tr><th>${t("stat.h.at")}</th><th>${t("stat.h.kind")}</th>
        <th>${t("stat.h.actor")}</th><th>payload</th></tr></thead>
      <tbody>${state.hits.map((e) => `
        <tr class="rowlink" data-x="${esc(e.id)}" title="${t("audit.expand")}">
          <td style="white-space:nowrap">${relAt(e.at)}</td>
          <td><code>${esc(e.kind)}</code></td>
          <td>${esc(e.actor || "—")}</td>
          <td style="max-width:360px; overflow:hidden; text-overflow:ellipsis; white-space:nowrap">
            ${esc(brief(e.payload))}</td>
        </tr>
        ${expanded === e.id
          ? `<tr data-detail="${esc(e.id)}"><td colspan="4">
              <pre class="lt-pre">${esc(JSON.stringify(e.payload ?? {}, null, 2))}</pre></td></tr>`
          : ""}`).join("")}
      </tbody></table></div>`
    : `<div class="lt-empty">${t("audit.empty")}</div>`;

  const pager = `
<div class="lt-pager">
  <span class="lt-tag default no-dot">${t("audit.total", { n: esc(state.total) })}</span>
  <button class="lt-btn sm" data-pg="prev" ${state.offset === 0 ? "disabled" : ""}>${t("audit.page.prev")}</button>
  <button class="lt-btn sm" data-pg="next" ${state.offset + PAGE >= state.total ? "disabled" : ""}>${t("audit.page.next")}</button>
</div>`;

  $("page-body").innerHTML = state.loading
    ? `<div class="lt-card lt-spinmask"><div class="lt-card-body">
        <div class="skeleton" style="width:60%"></div>
        <div class="skeleton" style="width:92%"></div>
      </div><span class="lt-spin"></span></div>`
    : `
<div class="lt-card">
  <div class="lt-card-head"><span>${t("audit.title")}</span>
    <span class="extra lt-tag default no-dot">${t("audit.total", { n: esc(state.total) })}</span></div>
  <form id="toolbar" class="lt-toolbar">${datalist}
    <div class="lt-field"><label>${t("audit.kind.ph")}</label>
      <select class="lt-select" name="kind">
        <option value="">${t("audit.kind.all")}</option>
        ${state.kinds.map((k) =>
          `<option value="${esc(k)}"${state.kind === k ? " selected" : ""}>${esc(k)}</option>`).join("")}
      </select></div>
    <div class="lt-field"><label>${t("audit.actor.ph")}</label>
      <input class="lt-input" name="actor" list="audit-actors" value="${esc(state.actor)}" placeholder="human:alice"></div>
    <div class="lt-field"><label>${t("audit.since")}</label>
      <input class="lt-input" name="since" type="datetime-local" value="${esc(state.since)}"></div>
    <div class="lt-field"><label>${t("audit.until")}</label>
      <input class="lt-input" name="until" type="datetime-local" value="${esc(state.until)}"></div>
    <button class="lt-btn primary" type="submit">${t("audit.query")}</button>
    <button class="lt-btn" type="button" id="btn-reset">${t("audit.reset")}</button>
  </form>
  <div class="lt-card-body p0">${table}</div>
</div>
${pager}`;

  const tb = $("toolbar");
  if (tb) tb.onsubmit = (ev) => {
    ev.preventDefault();
    const f = new FormData(ev.target);
    state.kind = f.get("kind") ?? "";
    state.actor = String(f.get("actor") ?? "");
    state.since = f.get("since") ?? "";
    state.until = f.get("until") ?? "";
    state.offset = 0;
    reload();
  };
  const rb = $("btn-reset");
  if (rb) rb.onclick = () => {
    state.kind = ""; state.actor = ""; state.since = ""; state.until = "";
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
    tr.onclick = () => {
      expanded = expanded === tr.dataset.x ? null : tr.dataset.x;
      render();
    };
  }
}

reload();
