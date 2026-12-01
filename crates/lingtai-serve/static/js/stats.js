// 统计（AntD 风格静态前端）：指标卡 + 记忆分布 + dream 五管道 + 审计事件流
// 数据面：GET /api/stats（dream 五键恒在，accept-m7 冻结断言）
import { $, api, esc, init } from "./common.js";

const state = { loading: false, data: null };

const app = init({
  active: "/app/stats", area: "工作台", crumb: "统计",
  title: "统计",
  sub: "库内计数与运行面回放；dream 段取各管道最近一次事件（事实源 = events 表）。",
});
const { guard } = app;

const TYPE_NAME = { episodic: "情景", semantic: "语义", procedural: "程序性", feedback: "反馈", user: "画像" };
const STATUS_TAG = {
  active: ["green", "在场"], pending: ["gold", "待审"],
  conflict: ["red", "矛盾"], archived: ["default", "归档"],
};
const PASS_NAME = { encode: "编码 encode", audit: "审计 audit", upgrade: "晋升 upgrade", merge: "归并 merge", decay: "衰减 decay" };
const fmtAt = (s) => String(s ?? "").slice(0, 19).replace("T", " ");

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
  ${statCard("记忆总数", "—", "")}${statCard("会话底账", "—", "")}${statCard("向量", "—", "")}${statCard("dream 管道", "—", "")}
</div>
<div class="lt-card lt-spinmask"><div class="lt-card-body">
  <div class="skeleton" style="width:60%"></div><div class="skeleton" style="width:88%"></div>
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
      ? `<span class="lt-tag default no-dot">未运行</span>`
      : `<span class="lt-tag green no-dot">owner ${esc(p.owner ?? "—")}</span>
         <span class="text-body-3">${dreamSummary(k, p)}</span>`;
    return `<tr><td class="strong">${name}</td><td>${body}</td></tr>`;
  }).join("");

  const events = (d.events_tail ?? []).map((e) => `
    <tr>
      <td class="text-body-3" style="white-space:nowrap">${esc(fmtAt(e.at))}</td>
      <td><code>${esc(e.kind)}</code></td>
      <td class="text-body-3">${esc(e.actor)}</td>
    </tr>`).join("");

  $("page-body").innerHTML = `
<div style="display:grid;grid-template-columns:repeat(auto-fit,minmax(200px,1fr));gap:16px;margin-bottom:16px">
  ${statCard("记忆总数", m.total ?? 0, statusRow)}
  ${statCard("会话底账", d.transcripts ?? 0, "T0 原文台账")}
  ${statCard("向量", d.vectors ?? 0, "嵌入索引")}
  ${statCard("dream 管道", Object.values(d.dream ?? {}).filter((v) => v != null).length + " / 5", "最近一次运行")}
</div>
<div class="lt-card" style="margin-bottom:16px">
  <div class="lt-card-head"><span>记忆分布</span></div>
  <div class="lt-card-body" style="display:flex;gap:32px;flex-wrap:wrap;align-items:center">
    <div style="display:flex;gap:8px;flex-wrap:wrap">${statusRow || `<span class="text-body-3">（空库）</span>`}</div>
    <div style="display:flex;gap:8px;flex-wrap:wrap">${typeRow || `<span class="text-body-3">（空库）</span>`}</div>
  </div>
</div>
<div class="lt-card" style="margin-bottom:16px">
  <div class="lt-card-head"><span>dream 五管道</span>
    <span class="extra text-body-3">级名 = kind 去 dream. 前缀；事实源 = events 表回放</span></div>
  <div class="lt-card-body p0"><div class="lt-tablewrap"><table class="lt-table">
    <thead><tr><th style="width:180px">管道</th><th>最近运行</th></tr></thead>
    <tbody>${dreamRows}</tbody></table></div></div>
</div>
<div class="lt-card">
  <div class="lt-card-head"><span>审计事件流（最近 20 条）</span></div>
  <div class="lt-card-body p0"><div class="lt-tablewrap"><table class="lt-table">
    <thead><tr><th>时间</th><th>类型</th><th>操作者</th></tr></thead>
    <tbody>${events || `<tr><td colspan="3" class="text-body-3" style="padding:12px 14px">（无事件）</td></tr>`}</tbody>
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

app.actions.innerHTML = `<button class="lt-btn" id="btn-refresh">↻ 刷新</button>`;
$("btn-refresh").onclick = () => reload();

reload();
