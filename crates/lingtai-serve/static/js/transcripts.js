// 会话底账（AntD 风格静态前端）：筛选 + 可展开原文 + 分页
// 数据面：GET /api/transcripts?q&machine&session_id&project&owner&limit&offset
//        GET /api/transcripts/{id}（展开行取全文）
import { $, api, esc, init } from "./common.js";

const PAGE = 50;
const state = {
  rows: [], offset: 0, hasNext: false, loading: false,
  expanded: new Set(), full: new Map(), // id -> content
};
const filters = { q: "", machine: "", session_id: "", project: "", owner: "" };

const app = init({
  active: "/app/transcripts", area: "工作台", crumb: "会话",
  title: "会话底账",
  sub: "transcripts 原文台账（T0 层）；展开行看全文。普通用户仅本人会话（owner 由身份裁定）。",
});
const { guard } = app;

const fmtAt = (s) => String(s ?? "").slice(0, 19).replace("T", " ");

async function reload() {
  state.loading = true;
  render();
  await guard(async () => {
    const qs = new URLSearchParams();
    for (const [k, v] of Object.entries(filters)) if (v) qs.set(k, v);
    qs.set("limit", String(PAGE + 1));
    qs.set("offset", String(state.offset));
    const rows = await api(`/api/transcripts?${qs}`);
    state.hasNext = rows.length > PAGE;
    state.rows = rows.slice(0, PAGE);
    state.loading = false;
    render();
  });
  if (state.loading) { state.loading = false; }
}

function render() {
  const filterBar = `
<div class="lt-card" style="margin-bottom:16px">
  <div class="lt-card-body" style="padding:14px 20px">
    <form id="filter-form" class="lt-form" style="grid-template-columns: repeat(auto-fit,minmax(140px,1fr))">
      <div class="lt-field grow-2"><label>检索（全文子串）</label>
        <input class="lt-input" name="q" value="${esc(filters.q)}" placeholder="关键词…"></div>
      <div class="lt-field"><label>机器</label>
        <input class="lt-input" name="machine" value="${esc(filters.machine)}" placeholder="dev"></div>
      <div class="lt-field"><label>会话 ID</label>
        <input class="lt-input" name="session_id" value="${esc(filters.session_id)}" placeholder="sess-…"></div>
      <div class="lt-field"><label>项目</label>
        <input class="lt-input" name="project" value="${esc(filters.project)}" placeholder="lingtai"></div>
      <div class="lt-field"><label>所有者（超管）</label>
        <input class="lt-input" name="owner" value="${esc(filters.owner)}" placeholder="留空 = 本人/全部"></div>
      <div class="lt-field"><button class="lt-btn primary" type="submit">检 索</button></div>
    </form>
  </div>
</div>`;

  const table = state.rows.length
    ? `<div class="lt-tablewrap"><table class="lt-table">
      <thead><tr><th style="width:30px"></th><th>时间</th><th>所有者</th><th>机器</th>
        <th>会话</th><th>代理</th><th>摘要</th></tr></thead>
      <tbody>${state.rows.map((r) => {
        const open = state.expanded.has(r.id);
        return `
        <tr class="expandable" data-x="${esc(r.id)}">
          <td><span class="caret ${open ? "open" : ""}">›</span></td>
          <td style="white-space:nowrap">${esc(fmtAt(r.at))}</td>
          <td>${esc(r.owner)}</td>
          <td>${esc(r.machine)}</td>
          <td><code>${esc((r.session_id ?? "").slice(0, 18))}</code></td>
          <td>${esc(r.agent)}</td>
          <td style="max-width:280px; overflow:hidden; text-overflow:ellipsis; white-space:nowrap">
            ${esc((r.excerpt ?? "").trim().slice(0, 60) || "（空）")}
            ${r.untrusted ? ` <span class="lt-tag gold">外部</span>` : ""}
            ${r.purged_at ? ` <span class="lt-tag red">已清理</span>` : ""}
          </td>
        </tr>
        ${open ? `<tr><td></td><td colspan="6" class="detail-cell">${
          state.full.has(r.id)
            ? fullHtml(r)
            : `<div class="lt-spinmask" style="min-height:60px"><span class="lt-spin"></span></div>`
        }</td></tr>` : ""}`;
      }).join("")}
      </tbody></table></div>`
    : `<div class="lt-empty"><svg viewBox="0 0 64 48"><ellipse cx="32" cy="24" rx="28" ry="17"/>
       <path d="M8 31c5-3 12-4.5 24-4.5S51 28 56 31"/></svg>当前筛选下无会话记录</div>`;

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
  for (const tr of document.querySelectorAll("tr.expandable")) {
    tr.onclick = async () => {
      const id = tr.dataset.x;
      if (state.expanded.has(id)) {
        state.expanded.delete(id);
        render();
        return;
      }
      state.expanded.add(id);
      render();
      if (!state.full.has(id)) {
        try {
          const d = await api(`/api/transcripts/${encodeURIComponent(id)}`);
          state.full.set(id, d);
          if (state.expanded.has(id)) render();
        } catch (e) {
          app.banner(e.message);
        }
      }
    };
  }
}

function fullHtml(r) {
  const d = state.full.get(r.id) ?? {};
  const content = d.content ?? r.excerpt ?? "";
  return `
<div class="mem-detail">
  <div class="kv"><span class="k">行号</span><span class="v"><code>${esc(r.id)}</code></span></div>
  <div class="kv"><span class="k">元信息</span><span class="v">
    项目 <code>${esc(r.project || "—")}</code> ·
    ${d.content_len ?? content.length} 字符${r.untrusted ? " · <span class='lt-tag gold'>外部</span>" : ""}</span></div>
  <div class="kv"><span class="k">全文</span><pre class="lt-pre">${esc(content)}</pre></div>
</div>`;
}

reload();
