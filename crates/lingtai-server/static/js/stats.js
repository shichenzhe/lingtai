// 统计（AntD 风格静态前端）：指标卡 + 记忆分布 + dream 五管道 + 审计事件流
// M116/R8-D：dream 卡扩「近期 runs」段——GET /api/dream/runs 列表（与
// /api/stats 并行 allSettled，失败整段隐去不拖垮主面）+ 行点展开
// GET /api/dream/runs/{id} 明细（kind 分布 + 错误事件原文）。
// M118/R8-F：invalidation 卡与 events 卡之间插「运行面观测」五段
// （auto_review/feedback/auth/prospective/llm_usage——additive 逐节隐去）。
import { $, api, esc, init, relAt, actorTitle, kindTitle, loadKindCatalog, loadScopeNames, scopeLabel } from "./common.js";
import { t } from "./i18n.js";

const state = { loading: false, data: null, runs: null };

const app = init({
  active: "/app/stats", area: t("common.area.default"), crumb: t("nav.stats"),
  title: t("nav.stats"),
  });
const { guard } = app;

const TYPE_NAME = { episodic: t("stat.type.episodic"), semantic: t("stat.type.semantic"),
  procedural: t("stat.type.procedural"), feedback: t("stat.type.feedback"), user: t("stat.type.profile") };
const STATUS_TAG = {
  active: ["green", t("stat.status.active")], pending: ["gold", t("stat.status.pending")],
  conflict: ["red", t("stat.status.conflict")], archived: ["default", t("stat.status.archived")],
};
const PASS_NAME = { encode: t("stat.pass.encode"), audit: t("stat.pass.audit"),
  upgrade: t("stat.pass.upgrade"), merge: t("stat.pass.merge"), decay: t("stat.pass.decay") };
const fmtAt = (s) => String(s ?? "").slice(0, 19).replace("T", " ");

// M113/R7-J 三组时序柱图（纯 SVG 零依赖）：30 天日粒度柱、hover
// title = 精确值；fill 走 CSS 变量（dark/light 两主题自适应——
// .lt-daily-bar 类由 app.css 承载主题色）。
function dailyChart(days, values) {
  const W = 520, H = 120, pad = 14;
  const max = Math.max(...values, 1);
  const bw = (W - pad * 2) / Math.max(days.length, 1);
  const bars = values.map((v, i) => {
    const h = v > 0 ? Math.max(2, (v / max) * (H - pad * 2)) : 0;
    const x = pad + i * bw + bw * 0.15;
    const y = H - pad - h;
    return `<rect x="${x.toFixed(1)}" y="${y.toFixed(1)}" width="${(bw * 0.7).toFixed(1)}" height="${h.toFixed(1)}" rx="2" class="lt-daily-bar"><title>${esc(days[i])} · ${v}</title></rect>`;
  }).join("");
  return `<svg viewBox="0 0 ${W} ${H}" class="lt-daily" role="img">${bars}</svg>`;
}

async function reload() {
  state.loading = true;
  render();
  await guard(async () => {
    // stats 主面与 runs 并行（allSettled——runs 失败只隐去本段，主面照常）
    // 名称表（范围 / 事件类型）一并预取：失败不拖垮主面（名称回落线值）
    const [statsRes, runsRes] = await Promise.allSettled([
      api("/api/stats"),
      api("/api/dream/runs?limit=10"),
      loadScopeNames(),
      loadKindCatalog(),
    ]);
    state.runs = runsRes.status === "fulfilled" && Array.isArray(runsRes.value)
      ? runsRes.value
      : null; // 请求失败/响应异常 → 整段不渲染
    expandedRun = null; // 刷新即弃展开态与 detail 缓存（重拉可接受）
    runDetail.clear();
    if (statsRes.status === "rejected") throw statsRes.reason;
    state.data = statsRes.value;
    state.loading = false;
    render();
  });
  if (state.loading) state.loading = false;
}

/* ---------- M116/R8-D 近期 runs 段 ---------- */

// 错误事件判定（实核 lingtai-dream 落库面）：无独立 error kind、payload
// 无 error 字段——错误以计数键散布在 dream.* 报告事件 payload（encode 六键
// encode.rs:858-877、audit errors audit_pass.rs:451、entity skipped_invalid
// entity.rs:460、merge/upgrade/profile 族 skipped_llm_error 等）：错误计数键
// 顶层 + promote l1/l2 / quality strata 嵌套子对象。任一键值 > 0 即计为
// 错误事件；errorCount = 该 filter 的 length。
const ERR_PAYLOAD_KEYS = [
  "errors", "skipped_llm_error", "skipped_parse_fail", "on_write_errors",
  "skipped_bad_item", "add_failed", "fail_capped", "skipped_invalid",
];
// 错误事件判定：顶层计数键（encode/audit/entity 族）+ 嵌套子对象
// （promote l1/l2 / quality strata——嵌套键同清单扫描）
const payloadErrCount = (p) => {
  if (!p || typeof p !== "object") return 0;
  let n = 0;
  const scan = (o) => { for (const k of ERR_PAYLOAD_KEYS) { const v = o?.[k]; if (typeof v === "number") n += v; } };
  scan(p);
  for (const sub of [p.l1, p.l2]) scan(sub);
  if (p.strata && typeof p.strata === "object") for (const s of Object.values(p.strata)) scan(s);
  return n;
};
const errPasses = (r) => (r?.passes ?? []).filter((p) => payloadErrCount(p?.payload) > 0);

let expandedRun = null; // 展开态 run_id（再点同一行收起）
const runDetail = new Map(); // run_id → {status:"loading"|"ok"|"gone"|"err", data}（行内缓存防重拉）

async function loadRunDetail(rid) {
  try {
    const d = await api(`/api/dream/runs/${encodeURIComponent(rid)}`);
    runDetail.set(rid, { status: "ok", data: Array.isArray(d?.passes) ? d : { ...d, passes: [] } });
  } catch (e) {
    // 404 = 历史 run_id 缺失/未知（api() 统一抛 HTTP <status> 形态）
    runDetail.set(rid, { status: e.message.startsWith("HTTP 404") ? "gone" : "err", msg: e.message });
  }
  if (expandedRun === rid) render(); // 已收起则只静默进缓存
}

// 展开行：kind 分布两列小表 + 错误事件原文（无则空态文案）
function runDetailRow(rid) {
  const ent = runDetail.get(rid);
  let inner;
  if (!ent || ent.status === "loading") {
    inner = `<div class="lt-spinmask"><span class="lt-spin"></span></div>`;
  } else if (ent.status === "gone") {
    inner = `<div class="text-body-3">${t("stat.runs.gone")}</div>`;
  } else if (ent.status === "err") {
    inner = `<div class="lt-alert" style="display:flex"><span>⚠</span><span>${esc(ent.msg ?? "")}</span></div>`;
  } else {
    const dist = {};
    for (const p of ent.data.passes) dist[p.kind] = (dist[p.kind] ?? 0) + 1;
    const kindRows = Object.entries(dist).map(([k, n]) =>
      `<tr><td><span data-kind="${esc(k)}" title="${esc(k)}">${esc(kindTitle(k))}</span></td><td class="text-body-3">${n}</td></tr>`).join("");
    const errs = errPasses(ent.data);
    const errHtml = errs.length
      ? errs.map((p) => `<div class="text-body-3" style="margin:6px 0 2px"><span data-kind="${esc(p.kind)}" title="${esc(p.kind)}">${esc(kindTitle(p.kind))}</span> · ${relAt(p.at)}</div>
        <pre class="lt-pre">${esc(JSON.stringify(p.payload ?? {}, null, 2))}</pre>`).join("")
      : `<div class="text-body-3">${t("stat.runs.noerr")}</div>`;
    inner = `
<div style="display:flex;gap:24px;flex-wrap:wrap;align-items:flex-start">
  <div style="min-width:180px"><div class="text-body-3" style="margin-bottom:6px">${t("stat.runs.kinddist")}</div>
    <table class="lt-table"><tbody>${kindRows || `<tr><td class="text-body-3">—</td></tr>`}</tbody></table></div>
  <div style="flex:1;min-width:260px"><div class="text-body-3" style="margin-bottom:6px">${t("stat.runs.errhead")}</div>${errHtml}</div>
</div>`;
  }
  return `<tr data-detail="${esc(rid)}"><td colspan="4" class="detail-cell" style="padding:12px 14px">${inner}</td></tr>`;
}

function runRows() {
  if (state.runs === null) return ""; // 请求失败/absent：整段不渲染
  if (!state.runs.length) {
    return `<div class="lt-runs" style="padding:12px 14px;border-top:1px solid var(--ant-split)">
      <div class="text-body-3">${t("stat.runs.empty")}</div></div>`;
  }
  const rows = state.runs.map((r) => {
    const errs = errPasses(r);
    const open = expandedRun === r.run_id;
    return `<tr class="lt-hit rowclick" data-run="${esc(r.run_id)}">
      <td><code>${esc(String(r.run_id ?? "").slice(0, 8))}</code></td>
      <td>${relAt(r.started_at)}</td>
      <td class="text-body-3">${esc(r.pass_count ?? (r.passes ?? []).length)}</td>
      <td>${errs.length
        ? `<span class="lt-tag red no-dot">${errs.length}</span>`
        : `<span class="text-body-3">0</span>`}</td>
    </tr>${open ? runDetailRow(r.run_id) : ""}`;
  }).join("");
  return `<div class="lt-runs" style="border-top:1px solid var(--ant-split)">
  <div class="lt-card-head"><span>${t("stat.runs.title")}</span></div>
  <div class="lt-tablewrap"><table class="lt-table">
    <thead><tr><th style="width:120px">${t("stat.runs.run")}</th><th>${t("stat.runs.started")}</th>
      <th>${t("stat.runs.passes")}</th><th>${t("stat.runs.errors")}</th></tr></thead>
    <tbody>${rows}</tbody></table></div></div>`;
}

const statCard = (label, value, sub) => `
<div class="lt-card lt-stat"><div class="lt-card-body">
  <div class="label">${label}</div>
  <div class="value">${value}</div>
  ${sub ? `<div class="sub">${sub}</div>` : ""}
</div></div>`;

function render() {
  if (state.loading || !state.data) {
    $("page-body").innerHTML = `
<div style="display:grid;grid-template-columns:repeat(auto-fit,minmax(200px,1fr));gap:16px;margin-bottom:16px">
  ${statCard(t("stat.card.memories"), "—", "")}${statCard(t("stat.card.transcripts"), "—", "")}${statCard(t("stat.card.vectors"), "—", "")}${statCard(t("stat.card.dream"), "—", "")}
</div>
<div class="lt-card lt-spinmask"><div class="lt-card-body">
  <div class="skeleton" style="width:60%"></div>
  <div class="skeleton" style="width:88%"></div>
</div><span class="lt-spin"></span></div>`;
    return;
  }
  const d = state.data;
  const m = d.memories ?? {};
  const dist = (obj, render) => Object.entries(obj ?? {})
    .map(render).join("");
  const statusRow = dist(m.by_status ?? {}, ([k, n]) => {
    const [cls, name] = STATUS_TAG[k] ?? ["default", k];
    return `<span class="lt-tag ${cls}">${name} ${n}</span>`;
  });
  const typeRow = dist(m.by_type ?? {}, ([k, n]) =>
    `<span class="lt-tag blue no-dot">${TYPE_NAME[k] ?? k} ${n}</span>`);

  const dreamRows = Object.entries(PASS_NAME).map(([k, name]) => {
    const p = d.dream?.[k];
    const body = p == null
      ? `<span class="lt-tag default no-dot">${t("stat.pass.notrun")}</span>`
      : `<span class="lt-tag green no-dot" title="${esc(p.owner ?? "")}">${esc(scopeLabel(p.owner ?? "—"))}</span>
         <span class="text-body-3">${dreamSummary(k, p)}</span>`;
    return `<tr><td class="strong">${name}</td><td>${body}</td></tr>`;
  }).join("");

  // M113/R7-J：三组时序柱图（daily 段缺席 = 旧形态服务端，整卡隐去）
  const daily = d.daily ?? null;
  const dailyCards = daily ? [
    ["added", t("stat.daily.added")],
    ["approved", t("stat.daily.approved")],
    ["opened", t("stat.daily.opened")],
  ].map(([k, label]) => `
<div class="lt-card"><div class="lt-card-head"><span>${esc(label)}</span>
    <span class="extra text-body-3">${t("stat.daily.window")}</span></div>
  <div class="lt-card-body">${dailyChart(daily.days ?? [], daily[k] ?? [])}</div>
</div>`).join("") : "";

  const events = (d.events_tail ?? []).map((e) => `
    <tr>
      <td class="text-body-3" style="white-space:nowrap">${esc(fmtAt(e.at))}</td>
      <td><span data-kind="${esc(e.kind)}" title="${esc(e.kind)}">${esc(kindTitle(e.kind))}</span></td>
      <td class="text-body-3" title="${esc(e.actor)}">${esc(actorTitle(e.actor))}</td>
    </tr>`).join("");

  const inval = d.invalidation ?? null;
  const invalRows = inval == null ? "" : [
    ["by_decay", inval.by_decay], ["by_feedback", inval.by_feedback],
    ["by_audit", inval.by_audit], ["vetoed", inval.vetoed],
    ["conflict_open", inval.conflict_open],
  ].map(([k, n]) => `<tr><td class="strong">${t(`stat.inval.${k}`)}</td>
    <td class="text-body-3">${n ?? 0}</td></tr>`).join("");

  // M118/R8-F：运行面观测五段（/api/stats additive——旧服务端键缺席
  // 整节隐去；五节全 absent 外卡不渲染；照 dailyCards 外卡+内 grid 形态）
  const obsRow = (label, v) => `<tr><td class="strong">${label}</td><td class="text-body-3">${v}</td></tr>`;
  const obsTable = (title, rows) => `
<div class="lt-card"><div class="lt-card-head"><span>${title}</span></div>
  <div class="lt-card-body p0"><div class="lt-tablewrap"><table class="lt-table"><tbody>${rows}</tbody></table></div></div></div>`;
  const obsParts = [];
  if (d.auto_review != null) obsParts.push(obsTable(t("stat.obs.auto_review"),
    obsRow(t("stat.obs.auto_approved"), d.auto_review.auto_approved ?? 0)
    + obsRow(t("stat.obs.conflict_opened_after"), d.auto_review.conflict_opened_after ?? 0)
    + obsRow(t("stat.obs.feedback_rejected"), d.auto_review.feedback_rejected ?? 0)));
  if (d.feedback != null) obsParts.push(obsTable(t("stat.obs.feedback"),
    obsRow(t("stat.obs.quarantined"), d.feedback.quarantined ?? 0)
    + obsRow(t("stat.obs.resolved_confirm"), d.feedback.resolved_confirm ?? 0)
    + obsRow(t("stat.obs.resolved_dismiss"), d.feedback.resolved_dismiss ?? 0)
    + obsRow(t("stat.obs.rejected_queries"), d.feedback.rejected_queries ?? 0)));
  if (d.auth != null) obsParts.push(obsTable(t("stat.obs.auth"),
    obsRow(t("stat.obs.invalid_token_5m"), d.auth.invalid_token_5m ?? 0)
    + obsRow(t("stat.obs.anon_throttled"), d.auth.anon_throttled ?? 0)));
  if (d.prospective != null) obsParts.push(obsTable(t("stat.obs.prospective"),
    obsRow(t("stat.obs.pending"), d.prospective.pending ?? 0)
    + obsRow(t("stat.obs.fired_24h"), d.prospective.fired_24h ?? 0)));
  if (d.llm_usage != null) {
    // approximate:true → 值旁「约计」标注（usage 缺失端 tokens 按 0 计）
    const apx = d.llm_usage.approximate === true;
    const num = (n) => apx ? `${n ?? 0} <span class="lt-tag gold no-dot">${t("stat.obs.approx")}</span>` : `${n ?? 0}`;
    const reset = d.llm_usage.reset === "process"
      ? t("stat.obs.reset.process") : esc(String(d.llm_usage.reset ?? "—"));
    obsParts.push(obsTable(t("stat.obs.llm"),
      obsRow(t("stat.obs.calls"), num(d.llm_usage.calls))
      + obsRow(t("stat.obs.prompt_tokens"), num(d.llm_usage.prompt_tokens))
      + obsRow(t("stat.obs.completion_tokens"), num(d.llm_usage.completion_tokens))
      + obsRow(t("stat.obs.reset"), reset)));
  }
  const obsHtml = obsParts.length ? `
<div class="lt-card" style="margin-bottom:16px">
  <div class="lt-card-head"><span>${t("stat.obs.title")}</span></div>
  <div class="lt-card-body">
    <div style="display:grid;grid-template-columns:repeat(auto-fit,minmax(280px,1fr));gap:16px">${obsParts.join("")}</div>
  </div>
</div>` : "";

  $("page-body").innerHTML = `
<div style="display:grid;grid-template-columns:repeat(auto-fit,minmax(200px,1fr));gap:16px;margin-bottom:16px">
  ${statCard(t("stat.card.memories"), m.total ?? 0, statusRow)}
  ${statCard(t("stat.card.transcripts"), d.transcripts ?? 0, t("stat.sub.transcripts"))}
  ${statCard(t("stat.card.vectors"), d.vectors ?? 0, t("stat.sub.vectors"))}
  ${statCard(t("stat.card.dream"), Object.values(d.dream ?? {}).filter((v) => v != null).length + " / 5", t("stat.sub.dream"))}
</div>
<div class="lt-card" style="margin-bottom:16px">
  <div class="lt-card-head"><span>${t("stat.dist.title")}</span></div>
  <div class="lt-card-body" style="display:flex;gap:32px;flex-wrap:wrap;align-items:center">
    <div style="display:flex;gap:8px;flex-wrap:wrap">${statusRow || `<span class="text-body-3">${t("stat.dist.empty")}</span>`}</div>
    <div style="display:flex;gap:8px;flex-wrap:wrap">${typeRow || `<span class="text-body-3">${t("stat.dist.empty")}</span>`}</div>
  </div>
</div>
${dailyCards ? `<div class="lt-card" style="margin-bottom:16px">
  <div class="lt-card-head"><span>${t("stat.daily.title")}</span>
    <span class="extra text-body-3">${t("stat.daily.note")}</span></div>
  <div class="lt-card-body">
    <div style="display:grid;grid-template-columns:repeat(auto-fit,minmax(280px,1fr));gap:16px">${dailyCards}</div>
  </div>
</div>` : ""}
<div class="lt-card" style="margin-bottom:16px">
  <div class="lt-card-head"><span>${t("stat.dream.title")}</span>
    <span class="extra text-body-3">${t("stat.dream.note")}</span></div>
  <div class="lt-card-body p0"><div class="lt-tablewrap"><table class="lt-table">
    <thead><tr><th style="width:180px">${t("stat.h.pass")}</th><th>${t("stat.h.last")}</th></tr></thead>
    <tbody>${dreamRows}</tbody></table></div>${runRows()}</div>
</div>
<div class="lt-card" style="margin-bottom:16px">
  <div class="lt-card-head"><span>${t("stat.inval.title")}</span>
    <span class="extra text-body-3">${t("stat.inval.note")}</span></div>
  <div class="lt-card-body p0"><div class="lt-tablewrap"><table class="lt-table">
    <tbody>${invalRows || `<tr><td colspan="2" class="text-body-3" style="padding:12px 14px">${t("stat.inval.empty")}</td></tr>`}</tbody>
  </table></div></div>
</div>
${obsHtml}
<div class="lt-card">
  <div class="lt-card-head"><span>${t("stat.events.title")}</span></div>
  <div class="lt-card-body p0"><div class="lt-tablewrap"><table class="lt-table">
    <thead><tr><th>${t("stat.h.at")}</th><th>${t("stat.h.kind")}</th><th>${t("stat.h.actor")}</th></tr></thead>
    <tbody>${events || `<tr><td colspan="3" class="text-body-3" style="padding:12px 14px">${t("stat.events.empty")}</td></tr>`}</tbody>
  </table></div></div>
</div>`;

  // M116：runs 行点击展开/收起；detail 缓存缺席才拉（重复点不重拉）
  for (const tr of document.querySelectorAll("tr[data-run]")) {
    tr.onclick = () => {
      const rid = tr.dataset.run;
      if (expandedRun === rid) {
        expandedRun = null;
      } else {
        expandedRun = rid;
        if (!runDetail.has(rid)) {
          runDetail.set(rid, { status: "loading" });
          loadRunDetail(rid);
        }
      }
      render();
    };
  }
}

function dreamSummary(pass, p) {
  const keys = {
    encode: ["transcripts_scanned", "memories_created", "skipped_dup", "redacted"],
    audit: ["checked", "flagged"],
    upgrade: ["promoted"],
    merge: ["merged"],
    decay: ["expired"],
  }[pass] ?? [];
  const parts = keys.filter((k) => p[k] != null).map((k) => `${k} ${p[k]}`);
  return parts.length ? parts.join(" · ") : JSON.stringify(p).slice(0, 120);
}

reload();
