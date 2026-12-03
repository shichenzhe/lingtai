// 会话详情页（独立路由 /app/transcripts/detail?id=）：全文 + 元信息
// 数据面：GET /api/transcripts/{id}
import { $, api, esc, init } from "./common.js";
import { t } from "./i18n.js";

const id = new URLSearchParams(location.search).get("id") ?? "";
const state = { d: null, loading: true };

const app = init({
  active: "/app/transcripts", area: t("common.area.default"), crumb: t("tr.detail"),
  title: t("tr.detail"),
  sub: id ? "" : t("tr.missing.id"),
});
const { guard } = app;
const fmtAt = (s) => (s ? String(s).slice(0, 19).replace("T", " ") : "—");

async function reload() {
  if (!id) return;
  state.loading = true;
  render();
  await guard(async () => {
    state.d = await api(`/api/transcripts/${encodeURIComponent(id)}`);
    state.loading = false;
    render();
  });
  if (state.loading) state.loading = false;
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
  $("page-body").innerHTML = `
<div class="lt-card">
  <div class="lt-card-head"><span>${esc((d.excerpt ?? content).trim().slice(0, 48)) || t("tr.emptycell")}</span>
    <span class="extra">${d.untrusted ? `<span class="lt-tag gold">${t("tr.tag.external")}</span>` : ""}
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
      <div class="kv"><span class="k">${t("tr.k.meta")}</span><span class="v">${t("tr.chars", { n: esc(d.content_len ?? content.length) })}${d.untrusted ? ` · ${t("tr.untrusted.note")}` : ""}</span></div>
      <div class="kv"><span class="k">${t("tr.k.content")}</span><pre class="lt-pre">${esc(content)}</pre></div>
    </div>
  </div>
</div>`;
  $("btn-back").onclick = () => { location.href = "/app/transcripts"; };
}

reload();
