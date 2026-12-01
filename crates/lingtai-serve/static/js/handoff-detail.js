// 交接单详情页（独立路由 /app/handoffs/detail?id=）：note 四键 + 附件 + 状态流转
// 数据面：GET /api/handoffs/{id}；POST .../accept|done|cancel|redirect|decline
import { $, api, esc, init, message, confirmAction, busy, modalForm } from "./common.js";

const id = new URLSearchParams(location.search).get("id") ?? "";
const state = { d: null, loading: true };

const app = init({
  active: "/app/handoffs", area: "工作台", crumb: "交接单详情",
  title: "交接单详情",
  sub: id ? "" : "缺少 id 参数",
});
const { guard } = app;

const STATUS_TAG = {
  pending: `<span class="lt-tag gold">待接</span>`,
  accepted: `<span class="lt-tag blue">已接</span>`,
  done: `<span class="lt-tag green">完成</span>`,
  cancelled: `<span class="lt-tag default">已撤</span>`,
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
      : `<span class="text-body-3">（空）</span>`;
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
  if (!d) { $("page-body").innerHTML = `<div class="lt-empty">未找到该交接单</div>`; return; }
  const note = d.note ?? {};
  const who = (u, m, a) => `<b>${esc(u)}</b>${m || a
    ? ` <span class="text-body-3">（${esc(m || "—")} · ${esc(a || "—")}）</span>` : ""}`;
  $("page-body").innerHTML = `
<div class="lt-card" style="margin-bottom:16px">
  <div class="lt-card-head"><span>交接单 <code>${esc(d.id.slice(0, 16))}</code></span>
    <span class="extra">${STATUS_TAG[d.status] ?? esc(d.status)}</span></div>
  <div class="lt-card-body">
    <div class="mem-detail">
      <div class="kv"><span class="k">单号</span><span class="v"><code>${esc(d.id)}</code>${
        d.parent_handoff_id ? ` · 续交自 <code>${esc(d.parent_handoff_id.slice(0, 16))}</code>` : ""}</span></div>
      <div class="kv"><span class="k">发起</span><span class="v">${who(d.from_user, d.from_machine, d.from_agent)}</span></div>
      <div class="kv"><span class="k">受赠</span><span class="v">${who(d.to_user, d.to_machine, d.to_agent)}</span></div>
      <div class="kv"><span class="k">时间</span><span class="v">创建 ${esc(fmtAt(d.created_at))} · 接手 ${esc(fmtAt(d.accepted_at))} · 关闭 ${esc(fmtAt(d.closed_at))}</span></div>
      <div class="kv"><span class="k">现状 state</span><span class="v">${jv(note.state)}</span></div>
      <div class="kv"><span class="k">决策 decisions</span><span class="v">${jv(note.decisions)}</span></div>
      <div class="kv"><span class="k">后续 next_steps</span><span class="v">${jv(note.next_steps)}</span></div>
      <div class="kv"><span class="k">陷阱 pitfalls</span><span class="v">${jv(note.pitfalls)}</span></div>
      <div class="kv"><span class="k">会话引用</span><span class="v">${jv(d.session_refs ?? [])}</span></div>
      <div class="kv"><span class="k">文档 docs</span><span class="v">${jv(d.docs ?? [])}</span></div>
      <div class="kv"><span class="k">记忆快照</span><span class="v">${jv(d.memory_snapshots ?? [])}</span></div>
      <div class="actions-row">
        ${actionsHtml(d)}
        <button class="lt-btn sm" id="btn-back">← 返回列表</button>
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
        btn("接手 accept", "accept", "lt-btn sm primary"),
        btn("改派 redirect", "redirect"),
        btn("婉拒 decline", "decline", "lt-btn sm danger-ghost"),
        btn("撤单 cancel", "cancel", "lt-btn sm danger"),
      ].join(" ");
    case "accepted":
      return [
        btn("完成收权 done", "done", "lt-btn sm primary"),
        btn("改派 redirect", "redirect"),
        btn("撤单 cancel", "cancel", "lt-btn sm danger"),
      ].join(" ");
    default:
      return `<span class="text-body-3">终态，无可用操作。</span>`;
  }
}

async function runAction(act, btn) {
  const conf = {
    cancel: { title: "撤单确认", body: "在手游（待接/已接）可撤，已完成后不可撤。", danger: true, okText: "撤 单" },
    decline: { title: "婉拒确认", body: "拒收后单据留在待接态等发起人改派/撤单；原因将落审计事件。", danger: true, okText: "婉 拒" },
  }[act];
  let body = null;
  if (act === "redirect" || act === "decline") {
    // 输入型动作走表单模态（to_user / reason）
    const isRedirect = act === "redirect";
    await modalForm({
      title: isRedirect ? "改派受赠人" : "婉拒交接单",
      icon: isRedirect ? "⇄" : "✋",
      okText: isRedirect ? "改 派" : "婉 拒",
      fields: isRedirect
        ? [{ name: "to_user", label: "改派给（username）", required: true, placeholder: "username" }]
        : [{ name: "reason", label: "拒收原因（可空）", span: 2 }],
      onSubmit: async (v, h) => {
        try {
          await api(`/api/handoffs/${encodeURIComponent(id)}/${act}`, {
            method: "POST",
            body: JSON.stringify(isRedirect ? { to_user: v.to_user.trim() } : { reason: v.reason.trim() || null }),
          });
          message(isRedirect ? "已改派" : "已婉拒");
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
    message({ accept: "已接手", done: "已完成收权", cancel: "已撤单" }[act] ?? "已执行");
    await reload();
  });
  restore();
}

reload();
