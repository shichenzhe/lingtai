// Webhooks 订阅管理（AntD 风格静态前端）：工具栏搜索 + 模态建订 + 启停/回放/删除
// 数据面：GET+POST /api/webhooks；PATCH+DELETE /api/webhooks/{id}；
//        POST /api/webhooks/{id}/replay {after?}（M72 游标回拨重投）
import { $, api, esc, init, message, confirmAction, busy, modalForm, showSecret } from "./common.js";
import { t } from "./i18n.js";

const state = { rows: [], loading: false };
const filters = { q: "", kind: "", status: "" };

const app = init({
  active: "/app/webhooks", area: t("nav.group.admin"), crumb: t("nav.webhooks"),
  title: t("nav.webhooks"),
  });
const { guard } = app;

const KIND_FAMILIES = [
  ["memories.*", t("wh.fam.memories")],
  ["memory.*", t("wh.fam.memory")],
  ["dream.*", t("wh.fam.dream")],
  ["handoff.*", t("wh.fam.handoff")],
  ["conflicts.*", t("wh.fam.conflicts")],
  ["user.*", t("wh.fam.user")],
  ["team.*", t("wh.fam.team")],
];
const fmtAt = (s) => String(s ?? "").slice(0, 19).replace("T", " ");

async function reload() {
  state.loading = true;
  render();
  await guard(async () => {
    state.rows = await api("/api/webhooks");
    state.loading = false;
    render();
  });
  if (state.loading) state.loading = false;
}

function filtered() {
  return state.rows.filter((w) =>
    (!filters.q || w.url.includes(filters.q.trim())) &&
    (!filters.kind || (w.kinds ?? []).includes(filters.kind)) &&
    (!filters.status || (filters.status === "enabled" ? w.enabled : !w.enabled)));
}

function render() {
  const rows = filtered();
  const table = rows.length
    ? `<div class="lt-tablewrap"><table class="lt-table">
      <thead><tr><th>${t("wh.h.url")}</th><th>${t("wh.h.kinds")}</th><th>${t("wh.h.status")}</th><th>${t("wh.h.secret")}</th>
        <th>${t("wh.h.cursor")}</th><th>${t("wh.h.created")}</th><th style="text-align:right">${t("wh.h.op")}</th></tr></thead>
      <tbody>${rows.map((w) => `
        <tr>
          <td class="strong" style="max-width:300px; overflow:hidden; text-overflow:ellipsis; white-space:nowrap" title="${esc(w.url)}">${esc(w.url)}</td>
          <td>${w.kinds?.length
            ? w.kinds.map((k) => `<span class="lt-tag blue no-dot">${esc(k)}</span>`).join(" ")
            : `<span class="text-body-3">${t("wh.all.events")}</span>`}</td>
          <td>${w.enabled
            ? `<span class="lt-tag green">${t("wh.tag.enabled")}</span>`
            : `<span class="lt-tag red">${t("wh.tag.disabled")}</span>`}</td>
          <td><code>…${esc(w.secret_tail)}</code></td>
          <td><code style="font-size:12px">${esc(w.last_delivered_id?.slice(0, 16) || "—")}</code></td>
          <td class="text-body-3" style="white-space:nowrap">${esc(fmtAt(w.created_at))}</td>
          <td style="white-space:nowrap; text-align:right">
            <button class="lt-btn sm" data-op="toggle" data-id="${esc(w.id)}" data-on="${w.enabled ? 1 : 0}">${w.enabled ? t("wh.btn.disable") : t("wh.btn.enable")}</button>
            <button class="lt-btn sm" data-op="edit" data-id="${esc(w.id)}">${t("wh.btn.edit")}</button>
            <button class="lt-btn sm" data-op="replay" data-id="${esc(w.id)}">${t("wh.btn.replay")}</button>
            <button class="lt-btn sm danger-ghost" data-op="delete" data-id="${esc(w.id)}">${t("wh.btn.delete")}</button>
          </td>
        </tr>`).join("")}
      </tbody></table></div>`
    : `<div class="lt-empty">${t("wh.empty")}</div>`;

  $("page-body").innerHTML = state.loading
    ? `<div class="lt-card lt-spinmask"><div class="lt-card-body">
        <div class="skeleton" style="width:60%"></div>
        <div class="skeleton" style="width:85%"></div>
      </div><span class="lt-spin"></span></div>`
    : `
<div class="lt-card">
  <div class="lt-card-head"><span>${t("wh.list.title")}</span>
    <span class="extra lt-tag default no-dot">${t("wh.count", { n: esc(state.rows.length) })}</span></div>
  <form id="toolbar" class="lt-toolbar">
    <div class="lt-field grow"><label>${t("wh.f.url")}</label>
      <input class="lt-input" name="q" value="${esc(filters.q)}" placeholder="${t("wh.ph.url")}"></div>
    <div class="lt-field"><label>${t("wh.f.kind")}</label>
      <select class="lt-select" name="kind"><option value="">${t("wh.opt.all")}</option>${
        KIND_FAMILIES.map(([v, l]) => `<option value="${v}"${filters.kind === v ? " selected" : ""}>${t("wh.fam.opt", { label: esc(l), value: esc(v) })}</option>`).join("")}</select></div>
    <div class="lt-field"><label>${t("wh.f.status")}</label>
      <select class="lt-select" name="status">
        <option value="">${t("wh.opt.all")}</option>
        <option value="enabled"${filters.status === "enabled" ? " selected" : ""}>${t("wh.opt.enabled")}</option>
        <option value="disabled"${filters.status === "disabled" ? " selected" : ""}>${t("wh.opt.disabled")}</option>
      </select></div>
    <button class="lt-btn primary" type="submit">${t("wh.search")}</button>
    <button class="lt-btn" type="button" id="btn-reset">${t("wh.reset")}</button>
  </form>
  <div class="lt-card-body p0">${table}</div>
</div>
`;

  const rst = $("btn-reset");
  if (rst) rst.onclick = () => { filters.q = ""; filters.kind = ""; filters.status = ""; render(); };
  const tb = $("toolbar");
  if (tb) tb.onsubmit = (ev) => {
    ev.preventDefault();
    const f = new FormData(ev.target);
    filters.q = String(f.get("q") ?? "");
    filters.kind = f.get("kind") ?? "";
    filters.status = f.get("status") ?? "";
    render();
  };
}

/* ---------- 建订 / 编辑模态 ---------- */

function openForm(w) {
  modalForm({
    title: w ? t("wh.edit.title", { url: esc(w.url.slice(0, 36)) }) : t("wh.new.title"),
    icon: w ? "✎" : "✚",
    okText: w ? t("common.save") : t("wh.new.ok"),
    fields: [
      { name: "url", label: t("wh.f.url.full"), required: true, value: w?.url, span: 2,
        placeholder: "https://example.invalid/hook" },
      { name: "kinds", label: t("wh.f.kinds.full"), type: "checks",
        options: KIND_FAMILIES.map(([v, l]) => [v, t("wh.fam.opt", { label: esc(l), value: esc(v) })]),
        value: w ? (w.kinds ?? []).filter((k) => k.endsWith(".*")) : [], span: 2 },
      { name: "extra", label: t("wh.f.extra"), value: w
        ? (w.kinds ?? []).filter((k) => !k.endsWith(".*")).join(",") : "", span: 2,
        placeholder: "memories.approved" },
      ...(w ? [] : [{ name: "secret", label: t("wh.f.secret"), span: 2,
        placeholder: t("wh.ph.secret") }]),
    ],
    onSubmit: async (v, h) => {
      const kinds = [...new Set([
        ...(v.kinds ?? []),
        ...String(v.extra ?? "").split(",").map((s) => s.trim()).filter(Boolean),
      ])];
      try {
        if (w) {
          await api(`/api/webhooks/${encodeURIComponent(w.id)}`, {
            method: "PATCH", body: JSON.stringify({ url: v.url.trim(), kinds }),
          });
          message(t("wh.edit.done"));
        } else {
          const secretRaw = String(v.secret ?? "").trim();
          const r = await api("/api/webhooks", {
            method: "POST",
            body: JSON.stringify({ url: v.url.trim(), kinds, secret: secretRaw || undefined }),
          });
          showSecret(t("wh.secret", { url: esc(r.url.slice(0, 40)) }), r.secret);
        }
        h.close();
        await reload();
      } catch (e) { h.setError(e.message); }
    },
  });
}

/* ---------- 行操作 ---------- */

$("page-body").addEventListener("click", async (ev) => {
  const b = ev.target.closest("[data-op]");
  if (!b) return;
  ev.stopPropagation();
  const { op, id } = b.dataset;
  const enc = encodeURIComponent(id);
  if (op === "toggle") {
    const on = b.dataset.on === "1";
    const restore = busy(b);
    await guard(async () => {
      await api(`/api/webhooks/${enc}`, { method: "PATCH", body: JSON.stringify({ enabled: !on }) });
      message(!on ? t("wh.done.enabled") : t("wh.done.disabled"));
      await reload();
    });
    restore();
  } else if (op === "edit") {
    const w = state.rows.find((x) => x.id === id);
    if (w) openForm(w);
  } else if (op === "replay") {
    if (!(await confirmAction({
      title: t("wh.replay.title"),
      body: t("wh.replay.body"),
      okText: t("wh.replay.ok"),
    }))) return;
    const restore = busy(b);
    await guard(async () => {
      await api(`/api/webhooks/${enc}/replay`, { method: "POST", body: JSON.stringify({}) });
      message(t("wh.replay.done"));
      await reload();
    });
    restore();
  } else if (op === "delete") {
    if (!(await confirmAction({
      title: t("wh.del.title"), body: t("wh.del.body", { id: esc(id.slice(0, 16)) }), danger: true, okText: t("wh.del.ok"),
    }))) return;
    const restore = busy(b);
    await guard(async () => {
      await api(`/api/webhooks/${enc}`, { method: "DELETE" });
      message(t("wh.del.done"));
      await reload();
    });
    restore();
  }
});

app.actions.innerHTML = `<button class="lt-btn primary" id="btn-new">✚ ${t("wh.new.btn")}</button>`;
$("btn-new").onclick = () => openForm(null);

reload();
