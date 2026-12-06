// 统计（AntD 风格静态前端）：指标卡 + 记忆分布 + dream 五管道 + 审计事件流
// 数据面：GET /api/stats（dream 五键恒在，accept-m7 冻结断言）
import { $, api, esc, init } from "./common.js";
import { t } from "./i18n.js";

const state = { loading: false, data: null };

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
    state.data = await api("/api/stats");
    state.loading = false;
    render();
  });
  if (state.loading) state.loading = false;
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
      : `<span class="lt-tag green no-dot">owner ${esc(p.owner ?? "—")}</span>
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
      <td><code>${esc(e.kind)}</code></td>
      <td class="text-body-3">${esc(e.actor)}</td>
    </tr>`).join("");

  const inval = d.invalidation ?? null;
  const invalRows = inval == null ? "" : [
    ["by_decay", inval.by_decay], ["by_feedback", inval.by_feedback],
    ["by_audit", inval.by_audit], ["vetoed", inval.vetoed],
    ["conflict_open", inval.conflict_open],
  ].map(([k, n]) => `<tr><td class="strong">${t(`stat.inval.${k}`)}</td>
    <td class="text-body-3">${n ?? 0}</td></tr>`).join("");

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
    <tbody>${dreamRows}</tbody></table></div></div>
</div>
<div class="lt-card" style="margin-bottom:16px">
  <div class="lt-card-head"><span>${t("stat.inval.title")}</span>
    <span class="extra text-body-3">${t("stat.inval.note")}</span></div>
  <div class="lt-card-body p0"><div class="lt-tablewrap"><table class="lt-table">
    <tbody>${invalRows || `<tr><td colspan="2" class="text-body-3" style="padding:12px 14px">${t("stat.inval.empty")}</td></tr>`}</tbody>
  </table></div></div>
</div>
<div class="lt-card">
  <div class="lt-card-head"><span>${t("stat.events.title")}</span></div>
  <div class="lt-card-body p0"><div class="lt-tablewrap"><table class="lt-table">
    <thead><tr><th>${t("stat.h.at")}</th><th>${t("stat.h.kind")}</th><th>${t("stat.h.actor")}</th></tr></thead>
    <tbody>${events || `<tr><td colspan="3" class="text-body-3" style="padding:12px 14px">${t("stat.events.empty")}</td></tr>`}</tbody>
  </table></div></div>
</div>`;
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
