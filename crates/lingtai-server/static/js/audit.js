// 审计事件浏览（超管门）：分类 + 类型两级下拉（类型按分类分组，全是中文
// 名称，线值在悬停提示）+ 操作者补全 + 时间窗 + 分页；行点击展开载荷。
// 两个提案应用类型的摘要把治理位（目标置顶位、知情位）前置；回滚类型
// 显示回滚到的版本号与状态变化；归档行恢复转移类型显示「从归档恢复」
// 与状态变化。
// 数据面：GET /api/audit?kind&actor&since&until&payload&limit&offset（payload 可重复：审计位
// 按值筛选，工具栏「目标置顶位」「知情确认」两个下拉各出一条）——包络
// {events,total,kinds}（kinds = 审计白名单回显：类型下拉只列其中条目）；
// 名称单源 GET /api/events/kinds。只选分类不带类型时，把该分类下的审计
// 白名单类型整组作为 kind 多值下发（端点接受逗号多值）。
import { $, api, esc, init, relAt, actorTitle, kindGroups, kindTitle, loadKindCatalog, loadView, statusName, refetchOnReturn } from "./common.js";
import { t } from "./i18n.js";

const PAGE = 50;
const state = {
  audited: new Set(), groups: [], domain: "", kind: "", actor: "", since: "", until: "",
  pinned: "", informed: "",
  offset: 0, total: 0, hits: [], loading: false, loadError: null,
};
let expanded = null; // 展开行的事件 id

const app = init({
  active: "/app/audit", area: t("nav.group.admin"), crumb: t("nav.audit"),
  title: t("audit.title"),
});
const { load } = app;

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
// 行摘要：两个应用类型前置治理位——目标置顶位、知情位（带键的批准 → 知情确认；
// 没带键 → 无知情确认；载荷里没有这个键的存量事件不出），再是提案与目标的短
// id；回滚类型是记忆的短 id 加回滚到的版本与状态变化；归档行恢复转移类型是记忆
// 的短 id 加「从归档恢复」与状态变化；其余类型照旧走通用截断。返回 HTML（载荷里
// 的值都经 esc）
const APPLIED_KINDS = new Set(["memory.edit_applied", "memory.deprecate_applied"]);
const ROLLBACK_KIND = "memories.rolled_back";
const RESTORE_KIND = "memories.restored";
const short = (v) => `<code>${esc(String(v ?? "").slice(0, 12))}</code>`;
const briefOf = (e) => {
  const p = e.payload && typeof e.payload === "object" && !Array.isArray(e.payload) ? e.payload : {};
  // 回滚：「01abcdefghij 回滚到第 2 版：禁用 → 启用」；载荷缺版本号（不会出现的
  // 形态）出问号。短 id 不走文案插值——t() 的插值不转义
  if (e.kind === ROLLBACK_KIND) {
    return `${short(p.memory_id)} ${esc(t("audit.brief.rollback", {
      version: p.version_no ?? "?", from: statusName(p.from_status), to: statusName(p.to_status),
    }))}`;
  }
  // 归档行恢复转移（只翻状态位，不是回滚）：「01abcdefghij 从归档恢复：禁用 → 启用」
  if (e.kind === RESTORE_KIND) {
    return `${short(p.memory_id)} ${esc(t("audit.brief.restore", {
      from: statusName(p.from_status), to: statusName(p.to_status),
    }))}`;
  }
  if (!APPLIED_KINDS.has(e.kind)) return esc(brief(p));
  const bits = [];
  if (p.target_pinned === true) bits.push(`<span class="lt-tag gold">${t("audit.brief.pinned")}</span>`);
  const informed = p.expected_target_pinned;
  if (informed === true || informed === false) bits.push(`<span class="lt-tag green">${t("audit.brief.informed")}</span>`);
  else if (informed === null) bits.push(`<span class="lt-tag default">${t("audit.brief.uninformed")}</span>`);
  bits.push(t("audit.brief.applied", { proposal: short(p.proposal_id), target: short(p.target_id) }));
  return bits.join(" ");
};

// 分类下拉只列「审计白名单里有类型」的分类；类型选项 = 目录 ∩ 审计白名单
function groupsFor(audited) {
  return kindGroups()
    .map((g) => ({ ...g, kinds: g.kinds.filter(([k]) => audited.has(k)) }))
    .filter((g) => g.kinds.length);
}

// 取一页：查询参数取调用时的筛选与页码（只选了分类时，按给定的分类清单展开类型——缺省用页面上的）；结果返回给调用方
// signal = 加载助手给的（经 reload 透传）：被顶掉的加载中止这次取页
async function fetchPage(offset = state.offset, groups = state.groups, signal) {
  const qs = new URLSearchParams();
  const group = state.domain ? groups.find((g) => g.domain === state.domain) : null;
  const kinds = state.kind ? [state.kind] : group ? group.kinds.map(([k]) => k) : [];
  if (kinds.length) qs.set("kind", kinds.join(","));
  if (state.actor.trim()) qs.set("actor", state.actor.trim());
  const since = toIso(state.since), until = toIso(state.until);
  if (since) qs.set("since", since);
  if (until) qs.set("until", until);
  // 两个治理位下拉 → payload=<key>=<value>（URLSearchParams 把 `=` 与 `!` 编成 %3D / %21）
  if (state.pinned) qs.append("payload", `target_pinned=${state.pinned}`);
  if (state.informed) qs.append("payload", `expected_target_pinned=${state.informed}`);
  qs.set("limit", String(PAGE));
  qs.set("offset", String(offset));
  const r = await api(`/api/audit?${qs}`, { signal });
  return { audited: new Set(r.kinds ?? []), total: r.total ?? 0, hits: r.events ?? [] };
}

// 展开态不在 state 里：用户发起的重读在入口就收起；后台重验（bfcache 恢复）数据没变时助手不重画，展开的行照留——
// 取数回调里不碰它（回调只返回结果）
async function reload({ background } = {}) {
  if (!background) expanded = null;
  const landed = await load(state, render, async (signal) => {
    const [page] = await Promise.all([fetchPage(state.offset, state.groups, signal), loadKindCatalog()]);
    const groups = groupsFor(page.audited);
    // offset 越界（窗口空但全量非空——筛选收紧/数据淘汰后）回 0 重查
    const offset = state.offset > 0 && page.hits.length === 0 && page.total > 0 ? 0 : state.offset;
    if (offset !== state.offset) Object.assign(page, await fetchPage(offset, groups, signal));
    return { ...page, offset, groups };
  });
  if (background && landed === true) { expanded = null; render(); }
}

// 治理位下拉的选项（[线值片段, 文案]，空值 = 全部；文案由调用方经 t() 取——键要写成静态引用）
const triOptions = (cur, opts) =>
  opts.map(([v, label]) => `<option value="${v}"${cur === v ? " selected" : ""}>${label}</option>`).join("");

// 类型下拉：不带分类 = 全部分组；带分类 = 只列该分类（不再重复「全部类型」
// 之外的空组）。每项只有中文名称，线值在 value。
function kindOptions() {
  const scope = state.domain ? state.groups.filter((g) => g.domain === state.domain) : state.groups;
  return `<option value="">${t("audit.kind.all")}</option>${scope.map((g) => `
    <optgroup label="${esc(g.label)}" data-domain="${esc(g.domain)}">${g.kinds.map(([k, label]) =>
      `<option value="${esc(k)}"${state.kind === k ? " selected" : ""}>${esc(label)}</option>`).join("")}</optgroup>`).join("")}`;
}

function render() {
  // 操作者补全：当前行集去重（值 = 线值，供筛选；显示 = 人读名称）
  const actors = [...new Set(state.hits.map((e) => e.actor).filter(Boolean))].sort();
  const datalist = `<datalist id="audit-actors">${actors
    .map((a) => `<option value="${esc(a)}">${esc(actorTitle(a))}</option>`).join("")}</datalist>`;

  const table = state.hits.length
    ? `<div class="lt-tablewrap"><table class="lt-table">
      <thead><tr><th>${t("stat.h.at")}</th><th>${t("stat.h.kind")}</th>
        <th>${t("stat.h.actor")}</th><th>${t("audit.h.payload")}</th></tr></thead>
      <tbody>${state.hits.map((e) => `
        <tr class="rowlink" data-x="${esc(e.id)}" title="${t("audit.expand")}">
          <td style="white-space:nowrap">${relAt(e.at)}</td>
          <td><span data-kind="${esc(e.kind)}" title="${esc(e.kind)}">${esc(kindTitle(e.kind))}</span></td>
          <td title="${esc(e.actor || "")}">${esc(actorTitle(e.actor)) || "—"}</td>
          <td style="max-width:360px; overflow:hidden; text-overflow:ellipsis; white-space:nowrap">
            ${briefOf(e)}</td>
        </tr>
        ${expanded === e.id
          ? `<tr data-detail="${esc(e.id)}"><td colspan="4" class="detail-cell">
              <div class="lt-hint">${t("audit.detail.line", {
                kind: esc(kindTitle(e.kind)), actor: esc(actorTitle(e.actor)),
              })}</div>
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

  const pending = loadView(state, `<div class="lt-card lt-spinmask"><div class="lt-card-body">
        <div class="skeleton" style="width:60%"></div>
        <div class="skeleton" style="width:92%"></div>
      </div><span class="lt-spin"></span></div>`);
  if (pending) { $("page-body").innerHTML = pending; return; }
  $("page-body").innerHTML = `
<div class="lt-card">
  <div class="lt-card-head"><span>${t("audit.title")}</span>
    <span class="extra lt-tag default no-dot">${t("audit.total", { n: esc(state.total) })}</span></div>
  <form id="toolbar" class="lt-toolbar">${datalist}
    <div class="lt-field"><label>${t("audit.f.domain")}</label>
      <select class="lt-select" name="domain" id="audit-domain"><option value="">${t("audit.domain.all")}</option>${
        state.groups.map((g) => `<option value="${esc(g.domain)}"${state.domain === g.domain ? " selected" : ""}>${esc(g.label)}</option>`).join("")}</select></div>
    <div class="lt-field"><label>${t("audit.kind.ph")}</label>
      <select class="lt-select" name="kind" id="audit-kind">${kindOptions()}</select></div>
    <div class="lt-field"><label>${t("audit.f.actor")}</label>
      <input class="lt-input" name="actor" list="audit-actors" value="${esc(state.actor)}" placeholder="${t("audit.actor.ph")}" autocomplete="off"></div>
    <div class="lt-field"><label>${t("audit.since")}</label>
      <input class="lt-input" name="since" type="datetime-local" value="${esc(state.since)}"></div>
    <div class="lt-field"><label>${t("audit.until")}</label>
      <input class="lt-input" name="until" type="datetime-local" value="${esc(state.until)}"></div>
    <div class="lt-field"><label>${t("audit.f.pinned")}</label>
      <select class="lt-select" name="pinned" id="audit-pinned">${triOptions(state.pinned, [["", t("audit.pinned.all")], ["true", t("audit.pinned.yes")], ["false", t("audit.pinned.no")]])}</select></div>
    <div class="lt-field"><label>${t("audit.f.informed")}</label>
      <select class="lt-select" name="informed" id="audit-informed">${triOptions(state.informed, [["", t("audit.informed.all")], ["!null", t("audit.informed.yes")], ["null", t("audit.informed.no")]])}</select></div>
    <button class="lt-btn primary" type="submit">${t("audit.query")}</button>
    <button class="lt-btn" type="button" id="btn-reset">${t("audit.reset")}</button>
  </form>
  <div class="lt-card-body p0">${table}</div>
</div>
${pager}`;

  // 换分类：只重排类型下拉的选项（不动其它输入框里未提交的值）；当前类型
  // 不在新分类下则清空
  $("audit-domain").onchange = (ev) => {
    state.domain = ev.target.value;
    if (state.kind && !state.groups.some((g) => g.domain === state.domain && g.kinds.some(([k]) => k === state.kind))) {
      state.kind = "";
    }
    $("audit-kind").innerHTML = kindOptions();
  };
  const tb = $("toolbar");
  tb.onsubmit = (ev) => {
    ev.preventDefault();
    const f = new FormData(ev.target);
    state.domain = f.get("domain") ?? "";
    state.kind = f.get("kind") ?? "";
    state.actor = String(f.get("actor") ?? "");
    state.since = f.get("since") ?? "";
    state.until = f.get("until") ?? "";
    state.pinned = f.get("pinned") ?? "";
    state.informed = f.get("informed") ?? "";
    state.offset = 0;
    reload();
  };
  $("btn-reset").onclick = () => {
    state.domain = ""; state.kind = ""; state.actor = ""; state.since = ""; state.until = "";
    state.pinned = ""; state.informed = "";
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
refetchOnReturn(reload); // 回到本页（bfcache 恢复 / 切回标签页 / 网络恢复）时重验：走后台——没成功加载过的页面照首载分支重跑，见 common.js
