// 交接单详情页（独立路由 /app/handoffs/detail?id=）：note 四键 + 附件 + 状态流转
// 数据面：GET /api/handoffs/{id}；POST .../accept|done|cancel|redirect|decline
import { $, api, esc, init, message, confirmAction, busy, modalForm } from "./common.js";
import { t } from "./i18n.js";

const id = new URLSearchParams(location.search).get("id") ?? "";
const state = { d: null, loading: true };

const app = init({
  active: "/app/handoffs", area: t("common.area.default"), crumb: t("hdo.detail"),
  title: t("hdo.detail"),
  sub: id ? "" : t("hdo.missing.id"),
});
const { guard } = app;

const STATUS_TAG = {
  pending: `<span class="lt-tag gold">${t("hdo.status.pending")}</span>`,
  accepted: `<span class="lt-tag blue">${t("hdo.status.accepted")}</span>`,
  done: `<span class="lt-tag green">${t("hdo.status.done")}</span>`,
  cancelled: `<span class="lt-tag default">${t("hdo.status.cancelled")}</span>`,
};
const fmtAt = (s) => (s ? String(s).slice(0, 19).replace("T", " ") : "—");

async function reload() {
  if (!id) return;
  state.loading = true;
  render();
  await guard(async () => {
    state.d = await api(`/api/handoffs/${encodeURIComponent(id)}`);
    state.loading = false;
    render();
  });
  if (state.loading) state.loading = false;
}

const jv = (v) => {
  if (v == null) return `<span class="text-body-3">—</span>`;
  if (typeof v === "string") return esc(v);
  if (Array.isArray(v)) {
    return v.length
      ? `<ul class="lt-list">${v.map((x) =>
          `<li>${typeof x === "string" ? esc(x) : `<code>${esc(JSON.stringify(x))}</code>`}</li>`).join("")}</ul>`
      : `<span class="text-body-3">${t("hdo.emptycell")}</span>`;
  }
  return `<pre class="lt-pre">${esc(JSON.stringify(v, null, 2))}</pre>`;
};

function render() {
  if (state.loading) {
    $("page-body").innerHTML = `<div class="lt-card lt-spinmask"><div class="lt-card-body">
      <div class="skeleton" style="width:50%"></div><div class="skeleton" style="width:90%"></div>
    </div><span class="lt-spin"></span></div>`;
    return;
  }
  const d = state.d;
  if (!d) { $("page-body").innerHTML = `<div class="lt-empty">${t("hdo.notfound")}</div>`; return; }
  const note = d.note ?? {};
  const who = (u, m, a) => `<b>${esc(u)}</b>${m || a
    ? ` <span class="text-body-3">（${esc(m || "—")} · ${esc(a || "—")}）</span>` : ""}`;
  $("page-body").innerHTML = `
<div class="lt-card" style="margin-bottom:16px">
  <div class="lt-card-head"><span>${t("hdo.head")} <code>${esc(d.id.slice(0, 16))}</code></span>
    <span class="extra">${STATUS_TAG[d.status] ?? esc(d.status)}
      <button class="lt-btn sm" id="btn-back">${t("hdo.back")}</button></span></div>
  <div class="lt-card-body">
    <div class="mem-detail">
      <div class="kv"><span class="k">${t("hdo.k.id")}</span><span class="v"><code>${esc(d.id)}</code>${
        d.parent_handoff_id ? ` · ${t("hdo.k.parent")} <code>${esc(d.parent_handoff_id.slice(0, 16))}</code>` : ""}</span></div>
      <div class="kv"><span class="k">${t("hdo.k.from")}</span><span class="v">${who(d.from_user, d.from_machine, d.from_agent)}</span></div>
      <div class="kv"><span class="k">${t("hdo.k.to")}</span><span class="v">${who(d.to_user, d.to_machine, d.to_agent)}</span></div>
      <div class="kv"><span class="k">${t("hdo.k.at")}</span><span class="v">${t("hdo.t.created")} ${esc(fmtAt(d.created_at))} · ${t("hdo.t.accepted")} ${esc(fmtAt(d.accepted_at))} · ${t("hdo.t.closed")} ${esc(fmtAt(d.closed_at))}</span></div>
      <div class="kv"><span class="k">${t("hdo.k.state")}</span><span class="v">${jv(note.state)}</span></div>
      <div class="kv"><span class="k">${t("hdo.k.decisions")}</span><span class="v">${jv(note.decisions)}</span></div>
      <div class="kv"><span class="k">${t("hdo.k.next")}</span><span class="v">${jv(note.next_steps)}</span></div>
      <div class="kv"><span class="k">${t("hdo.k.pitfalls")}</span><span class="v">${jv(note.pitfalls)}</span></div>
      <div class="kv"><span class="k">${t("hdo.k.sessions")}</span><span class="v">${jv(d.session_refs ?? [])}</span></div>
      <div class="kv"><span class="k">${t("hdo.k.docs")}</span><span class="v">${jv(d.docs ?? [])}</span></div>
      <div class="kv"><span class="k">${t("hdo.k.snaps")}</span><span class="v">${jv(d.memory_snapshots ?? [])}</span></div>
      <div class="actions-row">
        ${actionsHtml(d)}
      </div>
    </div>
  </div>
</div>`;
  $("btn-back").onclick = () => { location.href = "/app/handoffs"; };
  for (const b of document.querySelectorAll("[data-act]")) {
    b.onclick = () => runAction(b.dataset.act, b);
  }
}

function actionsHtml(h) {
  const btn = (label, act, cls = "lt-btn sm") =>
    `<button class="${cls}" data-act="${act}">${label}</button>`;
  switch (h.status) {
    case "pending":
      return [
        btn(t("hdo.act.accept"), "accept", "lt-btn sm primary"),
        btn(t("hdo.act.redirect"), "redirect"),
        btn(t("hdo.act.decline"), "decline", "lt-btn sm danger-ghost"),
        btn(t("hdo.act.cancel"), "cancel", "lt-btn sm danger"),
      ].join(" ");
    case "accepted":
      return [
        btn(t("hdo.act.done"), "done", "lt-btn sm primary"),
        btn(t("hdo.act.redirect"), "redirect"),
        btn(t("hdo.act.cancel"), "cancel", "lt-btn sm danger"),
      ].join(" ");
    default:
      return `<span class="text-body-3">${t("hdo.act.terminal")}</span>`;
  }
}

async function runAction(act, btn) {
  const conf = {
    cancel: { title: t("hdo.cf.cancel.title"), body: t("hdo.cf.cancel.body"), danger: true, okText: t("hdo.cf.cancel.ok") },
    decline: { title: t("hdo.cf.decline.title"), body: t("hdo.cf.decline.body"), danger: true, okText: t("hdo.cf.decline.ok") },
  }[act];
  let body = null;
  if (act === "redirect" || act === "decline") {
    // 输入型动作走表单模态（to_user / reason）
    const isRedirect = act === "redirect";
    await modalForm({
      title: isRedirect ? t("hdo.rd.title") : t("hdo.decline.title"),
      icon: isRedirect ? "⇄" : "✋",
      okText: isRedirect ? t("hdo.rd.ok") : t("hdo.decline.ok"),
      fields: isRedirect
        ? [{ name: "to_user", label: t("hdo.rd.f.to"), required: true, placeholder: "username" }]
        : [{ name: "reason", label: t("hdo.decline.f.reason"), span: 2 }],
      onSubmit: async (v, h) => {
        try {
          await api(`/api/handoffs/${encodeURIComponent(id)}/${act}`, {
            method: "POST",
            body: JSON.stringify(isRedirect ? { to_user: v.to_user.trim() } : { reason: v.reason.trim() || null }),
          });
          message(isRedirect ? t("hdo.rd.done") : t("hdo.decline.done"));
          h.close();
          await reload();
        } catch (e) { h.setError(e.message); }
      },
    });
    return;
  }
  if (conf && !(await confirmAction(conf))) return;
  const restore = busy(btn);
  await guard(async () => {
    await api(`/api/handoffs/${encodeURIComponent(id)}/${act}`, { method: "POST" });
    message({ accept: t("hdo.done.accept"), done: t("hdo.done.done"), cancel: t("hdo.done.cancel") }[act] ?? t("hdo.done.fallback"));
    await reload();
  });
  restore();
}

reload();
