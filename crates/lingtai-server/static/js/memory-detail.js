// 记忆详情页（独立路由 /app/memories/detail?id=）：全文 + 版本链 + 编辑 + 状态操作
// 数据面：GET /api/memories/{id}；GET /api/memories/{id}/versions；
//        PATCH /api/memories/{id}（type/title/body/tags/confidence/expires_at）；
//        POST /api/memories/{id}/status；POST /api/memories/{id}/rollback/{version_no}
import { $, api, esc, init, message, confirmAction, busy, modalForm } from "./common.js";
import { t } from "./i18n.js";

const id = new URLSearchParams(location.search).get("id") ?? "";
const state = { m: null, vers: [], loading: true };

const app = init({
  active: "/app/memories", area: t("common.area.default"), crumb: t("mem.detail"),
  title: t("mem.detail"),
  sub: id ? "" : t("mem.missing.id"),
});
const { guard } = app;

const TYPE_NAME = { episodic: t("mem.opt.episodic"), semantic: t("mem.opt.semantic"),
  procedural: t("mem.opt.procedural"), feedback: t("mem.opt.feedback"), user: t("mem.opt.profile") };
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
const fmtAt = (s) => (s ? String(s).slice(0, 19).replace("T", " ") : "—");

// 溯源指针 → 落地页链接（M108）：`lt:t:` 三段族 → 会话详情页（UI 径
// owner 恒取请求者身份，不收 owner 参数）；`lt:e:/lt:promote:/lt:generalize:/
// lt:edit:/lt:deprecate:` 尾段即记忆 id → 记忆详情页；其余族（lt:file: 等
// 无落地页形态）降级纯 code。personal: 反解不出 owner 的形态同降级。
function sourceLink(s, scope) {
  const code = `<code>${esc(s)}</code>`;
  if (/^lt:t:[^:]+:[^:]+:/.test(s)) {
    const owner = /^personal:([^:]+)/.exec(scope ?? "")?.[1];
    return owner
      ? `<a href="/app/transcripts/detail?id=${encodeURIComponent(s)}">${code}</a>`
      : code;
  }
  const tail = /^lt:(e|promote|generalize|edit|deprecate):(.+)$/.exec(s)?.[2];
  return tail
    ? `<a href="/app/memories/detail?id=${encodeURIComponent(tail)}">${code}</a>`
    : code;
}

async function reload() {
  if (!id) return;
  state.loading = true;
  render();
  await guard(async () => {
    [state.m, state.vers] = await Promise.all([
      api(`/api/memories/${encodeURIComponent(id)}`),
      api(`/api/memories/${encodeURIComponent(id)}/versions`).catch(() => []),
    ]);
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
  if (!state.m) { $("page-body").innerHTML = `<div class="lt-empty">${t("mem.notfound")}</div>`; return; }
  const m = state.m;
  const vers = [...state.vers].sort((a, b) => b.version_no - a.version_no);
  $("page-body").innerHTML = `
<div class="lt-card" style="margin-bottom:16px">
  <div class="lt-card-head"><span>${esc(m.title?.trim()) || t("mem.untitled")}</span>
    <span class="extra">${TYPE_TAG[m.type] ?? esc(m.type)} ${STATUS_TAG[m.status] ?? esc(m.status)}
      <button class="lt-btn sm" id="btn-back">${t("mem.back")}</button></span></div>
  <div class="lt-card-body">
    <div class="mem-detail">
      <div class="kv"><span class="k">${t("mem.k.id")}</span><span class="v"><code>${esc(m.id)}</code></span></div>
      <div class="kv"><span class="k">${t("mem.k.scope")}</span><span class="v"><code>${esc(m.scope)}</code></span></div>
      <div class="kv"><span class="k">${t("mem.k.conf")}</span><span class="v">${(m.confidence ?? 0).toFixed(2)}</span></div>
      <div class="kv"><span class="k">${t("mem.k.created")}</span><span class="v">${esc(fmtAt(m.modified_at))}</span></div>
      ${m.expires_at ? `<div class="kv"><span class="k">TTL</span><span class="v">${esc(fmtAt(m.expires_at))}</span></div>` : ""}
      ${(m.tags ?? []).length ? `<div class="kv"><span class="k">${t("mem.k.tags")}</span><span class="v">${(m.tags ?? []).map((tg) => `<span class="lt-tag default no-dot">${esc(tg)}</span>`).join(" ")}</span></div>` : ""}
      ${(m.sources ?? []).length ? `<div class="kv"><span class="k">${t("mem.k.sources")}</span><span class="v">${(m.sources ?? []).map((s) => sourceLink(s, m.scope)).join(" ")}</span></div>` : ""}
      <div class="kv"><span class="k">${t("mem.k.body")}</span><pre class="lt-pre">${esc(m.body)}</pre></div>
      <div class="actions-row">
        <button class="lt-btn primary sm" id="btn-edit">✎ ${t("mem.btn.edit")}</button>
        ${m.status === "pending" ? `<button class="lt-btn primary sm" id="btn-approve">${t("mem.btn.approve")}</button>` : ""}
        ${m.status === "active" ? `<button class="lt-btn danger sm" id="btn-archive">${t("mem.btn.archive")}</button>` : ""}
        ${m.status === "archived" ? `<button class="lt-btn primary sm" id="btn-enable">${t("mem.btn.enable")}</button>` : ""}
      </div>
    </div>
  </div>
</div>
<div class="lt-card">
  <div class="lt-card-head"><span>${t("mem.versions.title", { n: esc(state.vers.length) })}</span></div>
  <div class="lt-card-body p0">${vers.length
    ? `<div class="lt-tablewrap"><table class="lt-table">
      <thead><tr><th>${t("mem.versions.h.version")}</th><th>${t("mem.versions.h.at")}</th><th>${t("mem.versions.h.actor")}</th><th>${t("mem.versions.h.reason")}</th><th style="text-align:right">${t("mem.versions.h.op")}</th></tr></thead>
      <tbody>${vers.map((v) => `
        <tr>
          <td><code>v${v.version_no}</code></td>
          <td class="text-body-3" style="white-space:nowrap">${esc(fmtAt(v.at))}</td>
          <td class="text-body-3">${esc(v.actor)}</td>
          <td class="text-body-3">${esc(v.reason ?? "—")}</td>
          <td style="text-align:right"><button class="lt-btn sm danger-ghost" data-rb="${v.version_no}">${t("mem.versions.rollback")}</button></td>
        </tr>`).join("")}
      </tbody></table></div>`
    : `<div class="lt-empty">${t("mem.versions.empty")}</div>`}
  </div>
</div>`;

  $("btn-edit").onclick = openEdit;
  const ap = $("btn-approve"); if (ap) ap.onclick = () => setStatus("active");
  const ar = $("btn-archive"); if (ar) ar.onclick = () => setStatus("archived");
  const en = $("btn-enable"); if (en) en.onclick = () => setStatus("active");
  $("btn-back").onclick = () => { location.href = "/app/memories"; };
  for (const b of document.querySelectorAll("[data-rb]")) {
    b.onclick = async () => {
      if (!(await confirmAction({
        title: t("mem.rb.title"),
        body: t("mem.rb.body", { v: esc(b.dataset.rb) }),
        danger: true, okText: t("mem.rb.ok"),
      }))) return;
      const restore = busy(b);
      await guard(async () => {
        await api(`/api/memories/${encodeURIComponent(id)}/rollback/${b.dataset.rb}`, { method: "POST" });
        message(t("mem.rb.done", { v: esc(b.dataset.rb) }));
        await reload();
      });
      restore();
    };
  }
}

function openEdit() {
  const m = state.m;
  modalForm({
    title: t("mem.edit.title"), icon: "✎", okText: t("common.save"),
    fields: [
      { name: "title", label: t("mem.f.title"), value: m.title ?? "", placeholder: t("mem.ph.title") },
      { name: "type", label: t("mem.f.type"), type: "select", value: m.type,
        options: Object.entries(TYPE_NAME).map(([v, l]) => [v, l]) },
      { name: "confidence", label: t("mem.f.conf"), value: String(m.confidence ?? 0.5) },
      { name: "expires_at", label: t("mem.f.ttl"), value: m.expires_at ?? "", placeholder: t("mem.ph.ttl") },
      { name: "tags", label: t("mem.f.tags"), value: (m.tags ?? []).join(","), span: 2 },
      { name: "body", label: t("mem.f.body"), type: "textarea", value: m.body, required: true, rows: 8, span: 2 },
    ],
    onSubmit: async (v, h) => {
      try {
        await api(`/api/memories/${encodeURIComponent(id)}`, {
          method: "PATCH",
          body: JSON.stringify({
            title: v.title.trim() || null,
            type: v.type,
            confidence: Number(v.confidence) || 0,
            expires_at: v.expires_at.trim() || undefined,
            tags: v.tags.split(",").map((s) => s.trim()).filter(Boolean),
            body: v.body,
          }),
        });
        message(t("mem.edit.done"));
        h.close();
        await reload();
      } catch (e) { h.setError(e.message); }
    },
  });
}

async function setStatus(status) {
  const conf = {
    active: {
      title: status === "archived" ? t("mem.st.disable.title") : t("mem.st.approve.title"),
      body: status === "archived" ? t("mem.st.to.archived") : t("mem.st.to.active"),
      okText: t("common.ok"),
    },
    archived: { title: t("mem.st.disable.title"), body: t("mem.st.archived.body"), danger: true, okText: t("mem.ok.disable") },
  }[status] ?? { title: t("mem.st.fallback.title"), body: t("mem.st.fallback.body", { status: esc(status) }), okText: t("common.ok") };
  if (!(await confirmAction(conf))) return;
  await guard(async () => {
    await api(`/api/memories/${encodeURIComponent(id)}/status`, {
      method: "POST", body: JSON.stringify({ status }),
    });
    message(status === "active" ? t("mem.st.done.active") : t("mem.st.done.archived"));
    await reload();
  });
}

reload();
