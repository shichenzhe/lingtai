// 会话详情页（独立路由 /app/transcripts/detail?id=）：全文/分段对话 + 元信息 + 提炼产出
// 数据面：GET /api/transcripts/{id}；GET /api/memories?source=lt:t:<machine>:<session>:
import { $, api, emptyState, esc, fmtAt, init, relAt, userHtml, refetchOnReturn } from "./common.js";
import { t } from "./i18n.js";

const id = new URLSearchParams(location.search).get("id") ?? "";
const state = { d: null, rels: null, loading: true, chat: true, loadError: null };

const app = init({
  active: "/app/transcripts", area: t("common.area.default"), crumb: t("tr.detail"),
  title: t("tr.detail"),
  sub: id ? "" : t("tr.missing.id"),
});
const { load } = app;

/* R7-K transcript 分段对话：ingest 前缀形态 = 每行首 [U]（用户）/
   [A]（Agent），行分组切段；角色段前的零前缀行归前置段（role null
   ——内容零丢失）；无任何角色段 → null（保持全文展示，无报错）。
   前缀标记本身由气泡角色标签承载，正文零丢失。 */
function parseSegments(content) {
  const segs = [];
  let cur = null;
  for (const line of content.split("\n")) {
    const m = line.match(/^\s*\[(U|A)\]\s?/);
    if (m) {
      cur = { role: m[1] === "U" ? "user" : "agent", text: line.slice(m[0].length) };
      segs.push(cur);
    } else if (cur) {
      cur.text += "\n" + line; // 角色段延续行（含空行——逐行归段零丢失）
    } else if (segs.length) {
      segs[segs.length - 1].text += "\n" + line; // 前置段延续
    } else {
      segs.push({ role: null, text: line }); // 头部零前缀首段
    }
  }
  return segs.some((s) => s.role !== null) ? segs : null;
}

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
  if (!id) {
    // URL 没带 id：没有「这一条」可找——页面主体出空态，不留空白
    state.loading = false;
    render();
    return;
  }
  const landed = await load(state, render, async (signal) => {
    // 指针径（lt:t:）必须带 owner，缺它服务端答 400：优先取链接带来的
    // owner（记忆详情页的溯源链接带范围所有者），没有才回落本人；行 id 径
    // 不收 owner 参数（判权按行自身）
    const me = new URLSearchParams(location.search).get("owner")
      || (id.startsWith("lt:t:") ? await app.whoami() : null);
    const owner = id.startsWith("lt:t:") && me ? `?owner=${encodeURIComponent(me)}` : "";
    const [d] = await Promise.all([
      api(`/api/transcripts/${encodeURIComponent(id)}${owner}`, { signal }), app.people(signal),
    ]);
    return { d }; // 结果交给助手并入：过期的重读写不进 state
  });
  // 主卡先出，提炼产出卡后取（失败静默）；这次加载落地并重画了才取——过期的重读与 401 不再多发一组请求，
  // 后台重验（bfcache 恢复）没变时也不取（回 "same"，那一页不重画；提炼产出可能旧到下一次重读）
  if (landed === true) await loadRels();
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
  // 指针所指的会话行已不在库中（端点答 200 + status=missing）：说明原委，不渲染一张空卡片
  if (d?.status === "missing") { $("page-body").innerHTML = `<div class="lt-empty">${t("tr.norow")}</div>`; return; }
  // 没有行（加载失败 / URL 没带 id）：404 是「未找到」，403 是「无权查看」，其余失败是「加载失败」——原因在顶部横幅里
  if (!d) { $("page-body").innerHTML = emptyState(state.loadError, t("tr.notfound")); return; }
  const content = d.content ?? "";
  const rels = state.rels;
  // R7-K：分段对话视图（解析出角色段才可用；toggle 在两形态间往返，
  // 原文形态按钮「分段对话」切回——任何形态下全文可查且可返回）
  const segs = parseSegments(content);
  const chatable = segs != null && state.chat;
  const contentHtml = chatable
    ? segs.map((s) => {
        if (s.role === "user") return `<div class="lt-seg user"><div class="who">${t("tr.seg.user")}</div><div class="bubble">${esc(s.text)}</div></div>`;
        if (s.role === "agent") return `<div class="lt-seg agent"><div class="who">${t("tr.seg.agent")}</div><div class="bubble">${esc(s.text)}</div></div>`;
        return `<div class="lt-seg plain"><div class="bubble">${esc(s.text)}</div></div>`;
      }).join("")
    : `<pre class="lt-pre">${esc(content)}</pre>`;
  const toggleLabel = chatable ? t("tr.view.raw") : t("tr.view.chat");
  const contentKv = segs != null
    ? `<div class="kv"><span class="k">${t("tr.k.content")}</span>
        <div style="flex:1;min-width:0">
          <button class="lt-btn sm" id="btn-view-toggle" style="margin-bottom:8px">${toggleLabel}</button>
          ${contentHtml}
        </div></div>`
    : `<div class="kv"><span class="k">${t("tr.k.content")}</span><pre class="lt-pre">${esc(content)}</pre></div>`;
  $("page-body").innerHTML = `
<div class="lt-card" style="margin-bottom:16px">
  <div class="lt-card-head"><span>${esc(content.trim().slice(0, 48)) || t("tr.emptycell")}</span>
    <span class="extra">
      ${d.purged_at ? `<span class="lt-tag red">${t("tr.tag.purged")}</span>` : ""}
      <button class="lt-btn sm" id="btn-back">${t("tr.back")}</button></span></div>
  <div class="lt-card-body">
    <div class="mem-detail">
      <div class="kv"><span class="k">${t("tr.k.row")}</span><span class="v"><code>${esc(d.id ?? id)}</code></span></div>
      <div class="kv"><span class="k">${t("tr.k.owner")}</span><span class="v">${userHtml(d.owner)}</span></div>
      <div class="kv"><span class="k">${t("tr.k.machineagent")}</span><span class="v">${esc(d.machine ?? "—")} · ${esc(d.agent ?? "—")}</span></div>
      <div class="kv"><span class="k">${t("tr.k.session")}</span><span class="v"><code>${esc(d.session_id ?? "—")}</code></span></div>
      ${d.project ? `<div class="kv"><span class="k">${t("tr.k.project")}</span><span class="v"><code>${esc(d.project)}</code></span></div>` : ""}
      <div class="kv"><span class="k">${t("tr.k.at")}</span><span class="v">${relAt(d.at)}${d.purged_at ? ` · ${t("tr.purgedat", { at: esc(fmtAt(d.purged_at, "—")) })}` : ""}</span></div>
      <div class="kv"><span class="k">${t("tr.k.meta")}</span><span class="v">${t("tr.chars", { n: content.length })}${d.truncated ? ` · ${t("tr.truncated")}` : ""}</span></div>
      ${contentKv}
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
          <td class="text-body-3" style="white-space:nowrap">${relAt(m.modified_at)}</td>
        </tr>`).join("")}
      </tbody></table></div>`
    : rels ? `<div class="lt-empty">${t("tr.rel.empty")}</div>` : `<div class="lt-empty">${t("tr.rel.loading")}</div>`}
  </div>
</div>`;
  $("btn-back").onclick = () => { location.href = "/app/transcripts"; };
  const tog = $("btn-view-toggle");
  if (tog) tog.onclick = () => {
    state.chat = !state.chat;
    render();
  };
}
reload();
refetchOnReturn(reload); // 回到本页（bfcache 恢复 / 切回标签页 / 网络恢复）时重验：走后台——没成功加载过的页面照首载分支重跑，见 common.js
