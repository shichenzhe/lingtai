// 记忆库浏览（AntD 风格静态前端）：筛选 + 排序 + 分页；行点击进独立详情页
// 数据面：GET /api/memories?type&status&scope&order&limit&offset&include_expired&pinned
//        + /api/scope-facets（R7-I① scope 下拉单源）+ X-Total-Count（R7-I②）
//        详情/编辑/版本链 → /app/memories/detail?id=（独立路由页）
//        置顶开关：PATCH /api/memories/{id} body {pinned}（行内开关按请求者角色出——角色位随行下发，见 common.js canWrite）
import { $, api, apiMeta, esc, init, relAt, modalForm, message, rememberProjects, rememberScopeNames, rememberTeams, loadView, scopeChoices, scopeDatalistHtml, scopeHtml, scopeOptions, canWrite, isLiveProposal, proposalTag, proposalEndTag, refetchOnReturn } from "./common.js";
import { t } from "./i18n.js";

const PAGE = 50;
const state = { rows: [], total: null, offset: 0, hasNext: false, loading: false, loadError: null };
const filters = { scope: "", type: "", status: "", include_expired: false, order: "", pinned: false };

const app = init({
  active: "/app/memories", area: t("common.area.default"), crumb: t("nav.memories"),
  title: t("mem.title"),
  });
const { guard, load } = app;

// R8-A 新建记忆入口：页头 actions 槽（handoffs/users/webhooks 同款惯例）
app.actions.innerHTML = `<button class="lt-btn primary" id="btn-new">✚ ${t("mem.new.btn")}</button>`;
$("btn-new").onclick = openCompose;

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
  filters.pinned = p.get("pinned") === "1";
  filters.order = p.get("order") ?? "";
  state.offset = Math.max(0, parseInt(p.get("offset") ?? "0", 10) || 0);
}
function syncUrl() {
  const qs = new URLSearchParams();
  if (filters.scope) qs.set("scope", filters.scope);
  if (filters.type) qs.set("type", filters.type);
  if (filters.status) qs.set("status", filters.status);
  if (filters.include_expired) qs.set("include_expired", "1");
  if (filters.pinned) qs.set("pinned", "1");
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
    rememberScopeNames(j?.meta);
  } catch { state.facets = null; }
  // 在册但还没有数据的团队 / 项目也要能选——新建团队后即可往里写记忆
  // （超管专属清单：非超管身份不取，名称只来自有数据的范围）
  const [teams, projects] = await app.adminLists();
  rememberTeams(teams);
  rememberProjects(projects);
}

async function reload() {
  syncUrl();
  await load(state, render, async (signal) => {
    const qs = new URLSearchParams();
    if (filters.scope) qs.set("scope", filters.scope);
    if (filters.type) qs.set("type", filters.type);
    if (filters.status) qs.set("status", filters.status);
    if (filters.include_expired) qs.set("include_expired", "true");
    if (filters.pinned) qs.set("pinned", "true");
    if (filters.order) qs.set("order", filters.order);
    qs.set("limit", String(PAGE + 1));
    qs.set("offset", String(state.offset));
    let { data: rows, headers } = await apiMeta(`/api/memories?${qs}`, { signal });
    // 空页回退：写操作（置顶开关）可让当前页的行消失——offset 悬在页界外
    // 时回退一页重取一次，避免空页 + pager 倒挂
    let offset = state.offset;
    if (!rows.length && offset > 0) {
      offset = Math.max(0, offset - PAGE);
      qs.set("offset", String(offset));
      ({ data: rows, headers } = await apiMeta(`/api/memories?${qs}`, { signal }));
    }
    // R7-I②「共 N 条」：头值 = 过滤后行集大小（与窗口行数解耦）；
    // 头缺席（旧形态响应）降级 null——pager 不渲染 total 段
    const total = parseInt(headers.get("x-total-count") ?? "", 10);
    return { total: Number.isNaN(total) ? null : total, hasNext: rows.length > PAGE, rows: rows.slice(0, PAGE), offset };
  });
}

// R8-A 新建记忆：POST /api/memories 恒落 pending（writer+ 门）——403
// 等错误走模态内 setError 横幅（与编辑模态 memory-detail 同款既有形态）；
// scope 下拉沿 M113 facets 单源（facets 失败退化手输 input——与筛选栏同构）；
// expires_at/trigger_at 走 datetime-local → toISOString 归一 UTC（RFC3339 后端契约）。
function openCompose() {
  const facets = state.facets ?? null;
  const fields = [
    { name: "title", label: t("mem.new.f.title"), placeholder: t("mem.new.ph.title") },
    { name: "body", label: t("mem.new.f.body"), type: "textarea", rows: 5,
      validate: (v) => (v.trim() ? "" : t("mem.new.err.body")) },
    { name: "type", label: t("mem.new.f.type"), type: "select", options: [
      ["semantic", t("mem.opt.semantic")], ["episodic", t("mem.opt.episodic")],
      ["procedural", t("mem.opt.procedural")], ["feedback", t("mem.opt.feedback")],
      ["user", t("mem.opt.profile")]] },
    facets
      ? { name: "scope", label: t("mem.new.f.scope"), type: "select",
          options: [["", t("mem.new.scope.default")], ...scopeOptions(scopeChoices())] }
      : { name: "scope", label: t("mem.new.f.scope"), placeholder: "personal:default" },
    { name: "tags", label: t("mem.new.f.tags"), placeholder: "tag1, tag2" },
    { name: "expires_at", label: t("mem.new.f.exp"), html_type: "datetime-local" },
    { name: "trigger_at", label: t("mem.new.f.trig"), html_type: "datetime-local" },
  ];
  modalForm({
    // 置信度由服务端判定（配置了模型走判定器，否则取缺省值），界面不给手填
    title: t("mem.new.title"), note: t("mem.new.judge.hint"),
    fields,
    onSubmit: async (v, h) => {
      const body = {};
      if (v.title.trim()) body.title = v.title.trim();
      body.body = v.body.trim();
      if (v.type) body.type = v.type;
      if (v.scope.trim()) body.scope = v.scope.trim();
      const tags = v.tags.split(",").map((s) => s.trim()).filter(Boolean);
      if (tags.length) body.tags = tags;
      for (const k of ["expires_at", "trigger_at"]) {
        if (v[k].trim()) {
          const d = new Date(v[k].trim());
          if (Number.isNaN(d.getTime())) {
            h.setFieldError(k, t("mem.new.err.time", { f: k === "expires_at" ? t("mem.new.f.exp") : t("mem.new.f.trig") }));
            return;
          }
          body[k] = d.toISOString();
        }
      }
      try {
        const dto = await api("/api/memories", { method: "POST", body: JSON.stringify(body) });
        h.close();
        const n = (dto?.extracted_ids ?? []).length;
        message(n ? t("mem.new.done.extracted", { n }) : t("mem.new.done"));
        state.offset = 0;
        reload();
      } catch (e) { h.setError(e.message); }
    },
  });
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
        ${scopeOptions(scopes).map(([v, l]) => `<option value="${esc(v)}"${filters.scope === v ? " selected" : ""}>${esc(l)}</option>`).join("")}
        ${filters.scope && !scopes.includes(filters.scope)
          ? `<option value="${esc(filters.scope)}" selected>${esc(scopeLabel(filters.scope))}</option>` : ""}
      </select>`
    : `<input class="lt-input" name="scope" value="${esc(filters.scope)}" placeholder="${t("mem.ph.scope")}" autocomplete="off" list="scope-options">${scopeDatalistHtml("scope-options")}`;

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
      <div class="lt-field"><label>${t("mem.f.pinned")}</label>
        <select class="lt-select" name="pinned">
          <option value="">${t("mem.opt.all")}</option>
          <option value="1"${filters.pinned ? " selected" : ""}>${t("mem.opt.pinned")}</option>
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
      <thead><tr><th style="width:36px"></th><th>${t("mem.h.title")}</th><th>${t("mem.h.type")}</th><th>${t("mem.h.scope")}</th>
        <th>${t("mem.h.status")}</th>${sortable("confidence", t("mem.h.conf"))}
        ${sortable("created_at", t("mem.h.created"))}${sortable("modified_at", t("mem.h.modified"))}<th>${t("mem.h.occurred")}</th></tr></thead>
      <tbody>${state.rows.map((m) => `
        <tr class="rowlink" data-x="${esc(m.id)}" title="${t("mem.rowdetail")}">
          <td style="white-space:nowrap">${canWrite(m)
            ? `<button class="lt-btn sm${m.pinned ? " primary" : ""}" data-pin="${esc(m.id)}" title="${m.pinned ? t("mem.pin.tip.on") : t("mem.pin.tip.off")}">📌</button>`
            : `<span class="text-body-3" data-pin-locked title="${t("mem.role.pin.note")}">🔒</span>`}</td>
          <td class="strong" style="max-width:360px; overflow:hidden; text-overflow:ellipsis; white-space:nowrap">
            ${isLiveProposal(m) ? proposalTag(m) : ""}${proposalEndTag(m, m.proposal_applied ?? null)}${esc(m.title?.trim() || (m.body ?? "").slice(0, 46)) || t("mem.untitled")}</td>
          <td>${TYPE_TAG[m.type] ?? esc(m.type)}</td>
          <td>${scopeHtml(m.scope)}</td>
          <td>${STATUS_TAG[m.status] ?? esc(m.status)}</td>
          <td>${(m.confidence ?? 0).toFixed(2)}</td>
          <td class="text-body-3" style="white-space:nowrap">${relAt(m.created_at)}</td>
          <td class="text-body-3" style="white-space:nowrap">${relAt(m.modified_at)}</td>
          <td class="text-body-3" style="white-space:nowrap">${relAt(m.occurred_at)}</td>
        </tr>`).join("")}
      </tbody></table></div>`
    : `<div class="lt-empty"><svg viewBox="0 0 64 48"><ellipse cx="32" cy="24" rx="28" ry="17"/>
       <path d="M8 31c5-3 12-4.5 24-4.5S51 28 56 31"/></svg>${t("mem.empty")}
       <div class="cta">${t("mem.empty.cta")}<button class="lt-btn primary" id="btn-empty-new">✚ ${t("mem.new.btn")}</button>
       <pre>${t("mem.empty.cmd")}</pre></div></div>`;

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

  const pending = loadView(state, `<div class="lt-card lt-spinmask"><div class="lt-card-body">
        <div class="skeleton" style="width:60%"></div>
        <div class="skeleton" style="width:92%"></div>
        <div class="skeleton" style="width:74%"></div>
      </div><span class="lt-spin"></span></div>`);
  if (pending) { $("page-body").innerHTML = pending; return; }
  $("page-body").innerHTML = `${filterBar}
<div class="lt-card"><div class="lt-card-body p0">${table}</div></div>
${pager}`;

  const en = $("btn-empty-new");
  if (en) en.onclick = openCompose;
  const rst = $("btn-reset");
  if (rst) rst.onclick = () => {
    filters.scope = ""; filters.type = ""; filters.status = "";
    filters.include_expired = false; filters.order = "";
    filters.pinned = false;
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
    filters.pinned = Boolean(f.get("pinned"));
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
  for (const b of document.querySelectorAll("button[data-pin]")) {
    // 在途禁用：图标键不换「执行中」文案（列宽固定，换了会把列撑宽一瞬）；禁用之外留一道入口守卫——
    // 禁用失效（被强置可用）时的程序点击也不发第二个 PATCH。出错路径（guard 出横幅）同样恢复
    let inflight = false;
    b.onclick = async (ev) => {
      ev.stopPropagation(); // 行点击进详情——按钮先吃掉事件
      if (inflight) return;
      inflight = true;
      b.disabled = true;
      const id = b.dataset.pin;
      const on = b.classList.contains("primary");
      try {
        await guard(async () => {
          await api(`/api/memories/${encodeURIComponent(id)}`, {
            method: "PATCH",
            body: JSON.stringify({ pinned: !on }),
          });
          message(on ? t("mem.pin.done.off") : t("mem.pin.done.on"));
          reload();
        });
      } finally {
        inflight = false;
        b.disabled = false;
      }
    };
  }
}

loadUrl();
loadScopeFacets().then(reload);
refetchOnReturn(reload); // 回到本页（bfcache 恢复 / 切回标签页 / 网络恢复）时重验：走后台——没成功加载过的页面照首载分支重跑，见 common.js（范围门面已就位，直接重读）
