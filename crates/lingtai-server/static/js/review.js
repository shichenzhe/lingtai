// 审核队列（AntD 风格静态前端）：待审/矛盾两段 + 人工裁决队列（M86 A3）
// 记忆行点击进独立详情页（/app/memories/detail——版本链/编辑/回滚在彼处）；
// 裁决操作（留左/留右/误报驳回）是队列快操作，保留行内。
// 数据面：GET /api/memories?status=…；GET /api/conflicts + POST .../resolve；
//        POST /api/memories/{id}/status（批准/归档快操作）
import { $, api, esc, init, message, confirmAction, busy } from "./common.js";
import { t } from "./i18n.js";

const LIMIT = 100;
const state = { loading: false, pending: [], conflicts: [], queue: [] };

const app = init({
  active: "/app/review", area: t("common.area.default"), crumb: t("rev.crumb"),
  title: t("nav.review"),
  });
const { guard } = app;

const TYPE_TAG = {
  episodic: `<span class="lt-tag blue">${t("rev.type.episodic")}</span>`,
  semantic: `<span class="lt-tag green">${t("rev.type.semantic")}</span>`,
  procedural: `<span class="lt-tag purple">${t("rev.type.procedural")}</span>`,
  feedback: `<span class="lt-tag gold">${t("rev.type.feedback")}</span>`,
  user: `<span class="lt-tag default">${t("rev.type.profile")}</span>`,
};
const fmtAt = (s) => String(s ?? "").slice(0, 19).replace("T", " ");

async function reload() {
  state.loading = true;
  render();
  await guard(async () => {
    const [pending, conflicts, queue] = await Promise.all([
      api(`/api/memories?status=pending&limit=${LIMIT}`),
      api(`/api/memories?status=conflict&limit=${LIMIT}`),
      api(`/api/conflicts?status=all&limit=50`),
    ]);
    state.pending = pending;
    state.conflicts = conflicts;
    state.queue = queue;
    state.loading = false;
    render();
  });
  if (state.loading) state.loading = false;
}

function memCard(title, rows, extraNote) {
  return `
<div class="lt-card" style="margin-bottom:16px">
  <div class="lt-card-head"><span>${title}</span><span class="extra lt-tag default no-dot">${t("rev.count", { n: esc(rows.length) })}</span></div>
  <div class="lt-card-body p0">${rows.length
    ? `<div class="lt-tablewrap"><table class="lt-table">
      <thead><tr><th>${t("rev.h.title")}</th><th>${t("rev.h.type")}</th><th>${t("rev.h.scope")}</th>
        <th>${t("rev.h.source")}</th><th>${t("rev.h.at")}</th><th style="text-align:right">${t("rev.h.op")}</th></tr></thead>
      <tbody>${rows.map((m) => {
        const head = m.title?.trim() || (m.body ?? "").slice(0, 46) || t("rev.untitled");
        return `
        <tr>
          <td class="strong rowlink" data-x="${esc(m.id)}" style="cursor:pointer;max-width:360px;
            overflow:hidden; text-overflow:ellipsis; white-space:nowrap" title="${t("rev.rowdetail")}">${esc(head)}</td>
          <td>${TYPE_TAG[m.type] ?? esc(m.type)}</td>
          <td><code>${esc(m.scope)}</code></td>
          <td class="text-body-3">${(m.sources ?? []).length}</td>
          <td class="text-body-3" style="white-space:nowrap">${esc(fmtAt(m.modified_at))}</td>
          <td style="white-space:nowrap; text-align:right">
            <button class="lt-btn sm primary" data-status="active" data-id="${esc(m.id)}">${t("rev.btn.approve")}</button>
            <button class="lt-btn sm" data-status="archived" data-id="${esc(m.id)}">${t("rev.btn.archive")}</button>
          </td>
        </tr>`;
      }).join("")}</tbody></table></div>`
    : `<div class="lt-empty">${extraNote ?? t("rev.empty.short")}</div>`}
  </div>
</div>`;
}

const KIND_TAG = {
  on_write_suspect: `<span class="lt-tag gold">${t("rev.kind.on_write")}</span>`,
  audit_unverifiable: `<span class="lt-tag purple">${t("rev.kind.audit")}</span>`,
};
const CQ_STATUS = {
  open: `<span class="lt-tag gold">${t("rev.cq.open")}</span>`,
  resolved: `<span class="lt-tag green">${t("rev.cq.resolved")}</span>`,
  dismissed: `<span class="lt-tag default">${t("rev.cq.dismissed")}</span>`,
};

function queueCard(rows) {
  const openN = rows.filter((c) => c.status === "open").length;
  const sorted = [...rows].sort((a, b) => (a.status === "open" ? -1 : 1) - (b.status === "open" ? -1 : 1));
  return `
<div class="lt-card">
  <div class="lt-card-head"><span>${t("rev.queue.title")}</span>
    <span class="extra lt-tag gold">${t("rev.queue.count", { open: esc(openN), total: esc(rows.length) })}</span></div>
  <div class="lt-card-body p0">${rows.length
    ? `<div class="lt-tablewrap"><table class="lt-table">
      <thead><tr><th>${t("rev.qh.kind")}</th><th>${t("rev.qh.lr")}</th><th>${t("rev.qh.status")}</th>
        <th>${t("rev.qh.evidence")}</th><th style="text-align:right">${t("rev.qh.op")}</th></tr></thead>
      <tbody>${sorted.map((c) => `
        <tr>
          <td>${KIND_TAG[c.kind] ?? esc(c.kind)}</td>
          <td><code>${esc(c.left_id.slice(0, 12))}</code>${
            c.right_id ? ` <span class="text-body-3">/</span> <code>${esc(c.right_id.slice(0, 12))}</code>` : ""}</td>
          <td>${CQ_STATUS[c.status] ?? esc(c.status)}${
            c.resolution ? `<div class="text-body-3" style="margin-top:2px">${esc(c.resolution)}</div>` : ""}</td>
          <td style="max-width:320px; overflow:hidden; text-overflow:ellipsis; white-space:nowrap" title="${esc(c.evidence ?? "")}">
            ${esc((c.evidence ?? "").slice(0, 46) || "—")}</td>
          <td style="white-space:nowrap; text-align:right">${c.status === "open"
            ? `<button class="lt-btn sm danger" data-res="confirm" data-keep="left" data-cid="${esc(c.id)}">${t("rev.btn.left")}</button>
               <button class="lt-btn sm danger" data-res="confirm" data-keep="right" data-cid="${esc(c.id)}">${t("rev.btn.right")}</button>
               <button class="lt-btn sm" data-res="dismiss" data-cid="${esc(c.id)}">${t("rev.btn.dismiss")}</button>`
            : `<span class="text-body-3">—</span>`}</td>
        </tr>`).join("")}
      </tbody></table></div>`
    : `<div class="lt-empty">${t("rev.queue.empty")}</div>`}
  </div>
</div>`;
}

function render() {
  $("page-body").innerHTML = state.loading
    ? `<div class="lt-card lt-spinmask"><div class="lt-card-body">
        <div class="skeleton" style="width:60%"></div>
        <div class="skeleton" style="width:92%"></div>
        <div class="skeleton" style="width:74%"></div>
      </div><span class="lt-spin"></span></div>`
    : `
${memCard(t("rev.sec.pending"), state.pending, t("rev.empty.pending"))}
${memCard(t("rev.sec.conflict"), state.conflicts, t("rev.empty.conflict"))}
${queueCard(state.queue)}
`;

  for (const td of document.querySelectorAll("td.rowlink")) {
    td.onclick = () => { location.href = `/app/memories/detail?id=${encodeURIComponent(td.dataset.x)}`; };
  }
}

/* ---------- 操作 ---------- */

async function setStatus(id, status) {
  const conf = {
    active: { title: t("rev.st.approve.title"), body: t("rev.st.approve.body", { id: esc(id.slice(0, 12)) }), okText: t("rev.st.approve.ok") },
    archived: { title: t("rev.st.archive.title"), body: t("rev.st.archive.body", { id: esc(id.slice(0, 12)) }), danger: true, okText: t("rev.st.archive.ok") },
  }[status];
  if (!(await confirmAction(conf))) return;
  await guard(async () => {
    await api(`/api/memories/${encodeURIComponent(id)}/status`, {
      method: "POST", body: JSON.stringify({ status }),
    });
    message(status === "active" ? t("rev.st.done.active") : t("rev.st.done.archived"));
    await reload();
  });
}

async function resolve(cid, action, keep, btn) {
  const conf = {
    confirm: {
      title: t("rev.rs.confirm.title"),
      body: keep === "left" ? t("rev.rs.confirm.body.left") : t("rev.rs.confirm.body.right"),
      danger: true, okText: keep === "left" ? t("rev.rs.ok.left") : t("rev.rs.ok.right"),
    },
    dismiss: { title: t("rev.rs.dismiss.title"), body: t("rev.rs.dismiss.body"), okText: t("rev.rs.dismiss.ok") },
  }[action];
  if (!(await confirmAction(conf))) return;
  const restore = busy(btn);
  await guard(async () => {
    await api(`/api/conflicts/${encodeURIComponent(cid)}/resolve`, {
      method: "POST",
      body: JSON.stringify(keep ? { action, keep } : { action }),
    });
    message(action === "confirm" ? t("rev.rs.done.confirm") : t("rev.rs.done.dismiss"));
    await reload();
  });
  restore();
}

$("page-body").addEventListener("click", (ev) => {
  const sb = ev.target.closest("[data-status]");
  if (sb) { ev.stopPropagation(); setStatus(sb.dataset.id, sb.dataset.status); return; }
  const rb = ev.target.closest("[data-res]");
  if (rb) {
    ev.stopPropagation();
    resolve(rb.dataset.cid, rb.dataset.res, rb.dataset.keep, rb);
  }
});

reload();
