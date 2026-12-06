// 会话详情页（独立路由 /app/transcripts/detail?id=）：全文 + 元信息 + 提炼产出
// 数据面：GET /api/transcripts/{id}；GET /api/memories?source=lt:t:<machine>:<session>:
import { $, api, esc, init } from "./common.js";
import { t } from "./i18n.js";

const id = new URLSearchParams(location.search).get("id") ?? "";
const state = { d: null, rels: null, loading: true };

const app = init({
  active: "/app/transcripts", area: t("common.area.default"), crumb: t("tr.detail"),
  title: t("tr.detail"),
  sub: id ? "" : t("tr.missing.id"),
});
const { guard } = app;
const fmtAt = (s) => (s ? String(s).slice(0, 19).replace("T", " ") : "—");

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

async function reload() {
  if (!id) return;
  state.loading = true;
  render();
  await guard(async () => {
    state.d = await api(`/api/transcripts/${encodeURIComponent(id)}`);
    state.loading = false;
    render();
    await loadRels();
  });
  if (state.loading) state.loading = false;
}

// 提炼产出（M108）：按会话指针前缀反查直接源自本会话的记忆行
// （encode 直写/晋升第一代；链式产物经记忆详情页 sources 二跳可达）。
// 查询失败静默空态（fail-open 只影响附卡，主卡不受牵连）。
async function loadRels() {
  const d = state.d;
  if (!d?.machine || !d?.session_id) { state.rels = []; render(); return; }
  const prefix = `lt:t:${d.machine}:${d.session_id}:`;
  try {
    state.rels = await api(
      `/api/memories?source=${encodeURIComponent(prefix)}&limit=100`
    );
  } catch { state.rels = []; }
  render();
}

function render() {
  if (state.loading) {
    $("page-body").innerHTML = `<div class="lt-card lt-spinmask"><div class="lt-card-body">
      <div class="skeleton" style="width:50%"></div><div class="skeleton" style="width:90%"></div>
    </div><span class="lt-spin"></span></div>`;
    return;
  }
  const d = state.d;
  if (!d) { $("page-body").innerHTML = `<div class="lt-empty">${t("tr.notfound")}</div>`; return; }
  const content = d.content ?? "";
  const rels = state.rels;
  $("page-body").innerHTML = `
<div class="lt-card" style="margin-bottom:16px">
  <div class="lt-card-head"><span>${esc(content.trim().slice(0, 48)) || t("tr.emptycell")}</span>
    <span class="extra">
      ${d.purged_at ? `<span class="lt-tag red">${t("tr.tag.purged")}</span>` : ""}
      <button class="lt-btn sm" id="btn-back">${t("tr.back")}</button></span></div>
  <div class="lt-card-body">
    <div class="mem-detail">
      <div class="kv"><span class="k">${t("tr.k.row")}</span><span class="v"><code>${esc(d.id ?? id)}</code></span></div>
      <div class="kv"><span class="k">${t("tr.k.owner")}</span><span class="v"><b>${esc(d.owner ?? "—")}</b></span></div>
      <div class="kv"><span class="k">${t("tr.k.machineagent")}</span><span class="v">${esc(d.machine ?? "—")} · ${esc(d.agent ?? "—")}</span></div>
      <div class="kv"><span class="k">${t("tr.k.session")}</span><span class="v"><code>${esc(d.session_id ?? "—")}</code></span></div>
      ${d.project ? `<div class="kv"><span class="k">${t("tr.k.project")}</span><span class="v"><code>${esc(d.project)}</code></span></div>` : ""}
      <div class="kv"><span class="k">${t("tr.k.at")}</span><span class="v">${esc(fmtAt(d.at))}${d.purged_at ? ` · ${t("tr.purgedat", { at: esc(fmtAt(d.purged_at)) })}` : ""}</span></div>
      <div class="kv"><span class="k">${t("tr.k.meta")}</span><span class="v">${t("tr.chars", { n: content.length })}${d.truncated ? ` · ${t("tr.truncated")}` : ""}</span></div>
      <div class="kv"><span class="k">${t("tr.k.content")}</span><pre class="lt-pre">${esc(content)}</pre></div>
    </div>
  </div>
</div>
<div class="lt-card">
  <div class="lt-card-head"><span>${rels ? t("tr.rel.title", { n: rels.length }) : t("tr.rel.loading")}</span></div>
  <div class="lt-card-body p0">${rels?.length
    ? `<div class="lt-tablewrap"><table class="lt-table">
      <thead><tr><th>${t("tr.rel.h.memory")}</th><th>${t("tr.rel.h.type")}</th><th>${t("tr.rel.h.status")}</th><th>${t("tr.rel.h.at")}</th></tr></thead>
      <tbody>${rels.map((m) => `
        <tr>
          <td><a href="/app/memories/detail?id=${encodeURIComponent(m.id)}">${esc(m.title?.trim()) || esc(m.body.slice(0, 40)) || t("mem.untitled")}</a></td>
          <td>${TYPE_TAG[m.type] ?? esc(m.type)}</td>
          <td>${STATUS_TAG[m.status] ?? esc(m.status)}</td>
          <td class="text-body-3" style="white-space:nowrap">${esc(fmtAt(m.modified_at))}</td>
        </tr>`).join("")}
      </tbody></table></div>`
    : rels ? `<div class="lt-empty">${t("tr.rel.empty")}</div>` : `<div class="lt-empty">${t("tr.rel.loading")}</div>`}
  </div>
</div>`;
  $("btn-back").onclick = () => { location.href = "/app/transcripts"; };
}

reload();
