// 交接单（AntD 风格静态前端）：筛选 + 可展开详情 + 状态流转 + 建单
// 数据面：GET /api/handoffs?direction&status（逗号多值）
//        GET /api/handoffs/{id}（详情全量）POST /api/handoffs/{id}/{accept|done|cancel|redirect|decline}
//        POST /api/handoffs（建单：note 四键齐 + docs/memory_snapshots/session_refs 数组）
// 操作按状态渲染（尝试制）：无 whoami 端点，越权由服务端 403 裁定并横幅提示。
import { $, api, esc, init, message, confirmAction, busy } from "./common.js";

const state = { rows: [], loading: false, expanded: new Set(), full: new Map() };
const filters = { direction: "all", status: new Set(["pending", "accepted"]) };

const app = init({
  active: "/app/handoffs", area: "工作台", crumb: "交接单",
  title: "交接单",
  sub: "跨用户/跨机工作位移交台账；展开行看 note 四键与全部附件，并执行流转操作。",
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
  state.loading = true;
  render();
  await guard(async () => {
    const qs = new URLSearchParams({ direction: filters.direction });
    if (filters.status.size) qs.set("status", [...filters.status].join(","));
    state.rows = await api(`/api/handoffs?${qs}`);
    state.loading = false;
    render();
  });
  if (state.loading) state.loading = false;
}

function render() {
  const filterBar = `
<div class="lt-card" style="margin-bottom:16px">
  <div class="lt-card-body" style="padding:14px 20px">
    <form id="filter-form" class="lt-form" style="display:flex;gap:24px;flex-wrap:wrap;align-items:end">
      <div class="lt-field"><label>方向</label>
        <select class="lt-select" name="direction">
          <option value="all"${filters.direction === "all" ? " selected" : ""}>全部（己方两向）</option>
          <option value="in"${filters.direction === "in" ? " selected" : ""}>收到的（to = 我）</option>
          <option value="out"${filters.direction === "out" ? " selected" : ""}>发起的（from = 我）</option>
        </select></div>
      <div class="lt-field"><label>状态（多选，缺省 = 在手工作集）</label>
        <div style="display:flex;gap:12px;padding-top:6px">
          ${[["pending", "待接"], ["accepted", "已接"], ["done", "完成"], ["cancelled", "已撤"]]
            .map(([v, name]) => `<label style="display:flex;gap:4px;align-items:center;white-space:nowrap">
              <input type="checkbox" name="status" value="${v}"${filters.status.has(v) ? " checked" : ""}> ${name}</label>`).join("")}
        </div></div>
      <div class="lt-field"><button class="lt-btn primary" type="submit">应 用</button></div>
    </form>
  </div>
</div>`;

  const table = state.rows.length
    ? `<div class="lt-tablewrap"><table class="lt-table">
      <thead><tr><th style="width:30px"></th><th>单号</th><th>发起人 → 受赠人</th>
        <th>状态</th><th>摘要（note.state）</th><th>创建时间</th><th>关闭时间</th></tr></thead>
      <tbody>${state.rows.map((h) => {
        const open = state.expanded.has(h.id);
        return `
        <tr class="expandable" data-x="${esc(h.id)}">
          <td><span class="caret ${open ? "open" : ""}">›</span></td>
          <td><code>${esc(h.id.slice(0, 16))}</code></td>
          <td style="white-space:nowrap">${esc(h.from_user)} <span class="text-body-3">→</span> <b>${esc(h.to_user)}</b></td>
          <td>${STATUS_TAG[h.status] ?? esc(h.status)}</td>
          <td style="max-width:300px; overflow:hidden; text-overflow:ellipsis; white-space:nowrap">
            ${esc(firstLine(h.note?.state) || "（空）")}</td>
          <td class="text-body-3" style="white-space:nowrap">${esc(fmtAt(h.created_at))}</td>
          <td class="text-body-3" style="white-space:nowrap">${esc(fmtAt(h.closed_at))}</td>
        </tr>
        ${open ? `<tr><td></td><td colspan="6" class="detail-cell">${
          state.full.has(h.id)
            ? detailHtml(h)
            : `<div class="lt-spinmask" style="min-height:60px"><span class="lt-spin"></span></div>`
        }</td></tr>` : ""}`;
      }).join("")}
      </tbody></table></div>`
    : `<div class="lt-empty"><svg viewBox="0 0 64 48"><ellipse cx="32" cy="24" rx="28" ry="17"/>
       <path d="M8 31c5-3 12-4.5 24-4.5S51 28 56 31"/></svg>当前筛选下无交接单</div>`;

  $("page-body").innerHTML = state.loading
    ? `<div class="lt-card lt-spinmask"><div class="lt-card-body">
        <div class="skeleton" style="width:60%"></div>
        <div class="skeleton" style="width:92%"></div>
        <div class="skeleton" style="width:74%"></div>
      </div><span class="lt-spin"></span></div>`
    : `${filterBar}
<div class="lt-card"><div class="lt-card-body p0">${table}</div></div>`;

  const form = $("filter-form");
  if (form) form.onsubmit = (ev) => {
    ev.preventDefault();
    const f = new FormData(ev.target);
    filters.direction = f.get("direction") ?? "all";
    filters.status = new Set(f.getAll("status").map(String));
    reload();
  };
  for (const tr of document.querySelectorAll("tr.expandable")) {
    tr.onclick = async () => {
      const id = tr.dataset.x;
      if (state.expanded.has(id)) { state.expanded.delete(id); render(); return; }
      state.expanded.add(id);
      render();
      if (!state.full.has(id)) {
        try {
          const d = await api(`/api/handoffs/${encodeURIComponent(id)}`);
          state.full.set(id, d);
          if (state.expanded.has(id)) render();
        } catch (e) { app.banner(e.message); }
      }
    };
  }
}

const firstLine = (v) => {
  if (typeof v === "string") return v.split("\n")[0].trim();
  if (Array.isArray(v)) return v.map(String).join("；").slice(0, 80);
  return v == null ? "" : JSON.stringify(v).slice(0, 80);
};

/* JSON 值 → 展示 HTML：字符串直出，数组逐条，对象 pretty */
function jv(v) {
  if (v == null) return `<span class="text-body-3">—</span>`;
  if (typeof v === "string") return esc(v);
  if (Array.isArray(v)) {
    return v.length
      ? `<ul class="lt-list">${v.map((x) =>
          `<li>${typeof x === "string" ? esc(x) : `<code>${esc(JSON.stringify(x))}</code>`}</li>`).join("")}</ul>`
      : `<span class="text-body-3">（空）</span>`;
  }
  return `<pre class="lt-pre">${esc(JSON.stringify(v, null, 2))}</pre>`;
}

function detailHtml(h) {
  const d = state.full.get(h.id) ?? {};
  const note = d.note ?? {};
  const who = (u, m, a) => `<b>${esc(u)}</b>${m || a
    ? ` <span class="text-body-3">（${esc(m || "—")} · ${esc(a || "—")}）</span>` : ""}`;
  return `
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
  <div class="actions-row">${actionsHtml(d)}</div>
</div>`;
}

/* 流转操作（尝试制）：按状态渲染，越权由服务端 403 裁定 */
function actionsHtml(h) {
  const id = encodeURIComponent(h.id);
  const btn = (label, act, cls = "lt-btn sm", extra = "") =>
    `<button class="${cls}" data-act="${act}" data-id="${id}" ${extra}>${label}</button>`;
  switch (h.status) {
    case "pending":
      return [
        btn("接手 accept", "accept", "lt-btn sm primary"),
        `<span class="inline-act"><input class="lt-input sm" data-in="redirect" placeholder="改派给 username"></span>${btn("改派 redirect", "redirect")}`,
        `<span class="inline-act"><input class="lt-input sm" data-in="decline" placeholder="拒收原因（可空）"></span>${btn("婉拒 decline", "decline", "lt-btn sm danger-ghost")}`,
        btn("撤单 cancel", "cancel", "lt-btn sm danger"),
      ].join(" ");
    case "accepted":
      return [
        btn("完成收权 done", "done", "lt-btn sm primary"),
        `<span class="inline-act"><input class="lt-input sm" data-in="redirect" placeholder="改派给 username"></span>${btn("改派 redirect", "redirect")}`,
        btn("撤单 cancel", "cancel", "lt-btn sm danger"),
      ].join(" ");
    default:
      return `<span class="text-body-3">终态，无可用操作。</span>`;
  }
}

async function runAction(act, id, input, btn) {
  const conf = {
    cancel: { title: "撤单确认", body: `撤回交接单 ${id.slice(0, 16)}…？在手游（待接/已接）可撤，已完成后不可撤。`, danger: true, okText: "撤 单" },
    decline: { title: "婉拒确认", body: "拒收后单据留在 pending 态等发起人改派/撤单；原因将落审计事件。", danger: true, okText: "婉 拒" },
    redirect: { title: "改派确认", body: `改派给 ${input}？原受赠人的机器/代理标注将被清空。`, okText: "改 派" },
  }[act];
  if (conf && !(await confirmAction(conf))) return;
  const restore = busy(btn);
  await guard(async () => {
    let body = null;
    if (act === "redirect") {
      if (!input?.trim()) throw new Error("改派需填 to_user（username）");
      body = { to_user: input.trim() };
    } else if (act === "decline") {
      body = { reason: input?.trim() || null };
    }
    await api(`/api/handoffs/${id}/${act}`, { method: "POST", body: body ? JSON.stringify(body) : undefined });
    message({ accept: "已接手", done: "已完成收权", cancel: "已撤单", redirect: "已改派", decline: "已婉拒" }[act] ?? "已执行");
    state.full.delete(id);
    state.expanded.delete(id);
    await reload();
  }, null);
  restore?.();
}

/* ---------- 建单模态 ---------- */

function openCreate() {
  let dlg = $("lt-create");
  if (!dlg) {
    dlg = document.createElement("dialog");
    dlg.id = "lt-create";
    dlg.className = "lt-modal";
    dlg.innerHTML = `
      <div class="lt-modal-head"><span class="icon">✚</span><span>新建交接单</span></div>
      <div class="lt-modal-body">
        <form id="create-form" class="lt-form" style="grid-template-columns:1fr 1fr">
          <div class="lt-field"><label>受赠人 to_user <span class="req">*</span></label>
            <input class="lt-input" name="to_user" required placeholder="username"></div>
          <div class="lt-field"><label>受赠机器 to_machine</label>
            <input class="lt-input" name="to_machine" placeholder="可选"></div>
          <div class="lt-field"><label>受赠代理 to_agent</label>
            <input class="lt-input" name="to_agent" placeholder="可选"></div>
          <div class="lt-field"><label>续交父单 parent</label>
            <input class="lt-input" name="parent" placeholder="可选（单号前缀）"></div>
          <div class="lt-field grow-2"><label>现状 state <span class="req">*</span></label>
            <textarea class="lt-input" name="state" rows="2" required placeholder="当前工作面状态（一行一句）"></textarea></div>
          <div class="lt-field grow-2"><label>决策 decisions <span class="req">*</span></label>
            <textarea class="lt-input" name="decisions" rows="2" required placeholder="已拍板事项（一行一条）"></textarea></div>
          <div class="lt-field grow-2"><label>后续 next_steps <span class="req">*</span></label>
            <textarea class="lt-input" name="next_steps" rows="2" required placeholder="待办（一行一条 → 数组）"></textarea></div>
          <div class="lt-field grow-2"><label>陷阱 pitfalls <span class="req">*</span></label>
            <textarea class="lt-input" name="pitfalls" rows="2" required placeholder="坑与注意（一行一条 → 数组）"></textarea></div>
        </form>
        <p class="text-body-3" style="margin-top:8px">发起人 = 当前身份（服务端裁定）；note 四键必填；
          docs / memory_snapshots / session_refs 缺省空数组（建单后可经 API 补）。</p>
      </div>
      <div class="lt-modal-foot">
        <button class="lt-btn" id="create-cancel">取 消</button>
        <button class="lt-btn primary" id="create-ok">建 单</button>
      </div>`;
    document.body.appendChild(dlg);
    $("create-cancel").onclick = () => dlg.close();
    $("create-ok").onclick = async () => {
      const f = new FormData($("create-form"));
      const lines = (k) => String(f.get(k) ?? "").split("\n").map((s) => s.trim()).filter(Boolean);
      const payload = {
        to_user: String(f.get("to_user") ?? "").trim(),
        to_machine: String(f.get("to_machine") ?? "").trim() || null,
        to_agent: String(f.get("to_agent") ?? "").trim() || null,
        parent_handoff_id: String(f.get("parent") ?? "").trim() || null,
        note: {
          state: lines("state"),
          decisions: lines("decisions"),
          next_steps: lines("next_steps"),
          pitfalls: lines("pitfalls"),
        },
        docs: [], memory_snapshots: [], session_refs: [],
      };
      const restore = busy($("create-ok"));
      try {
        await api("/api/handoffs", { method: "POST", body: JSON.stringify(payload) });
        dlg.close();
        message("交接单已创建");
        reload();
      } catch (e) { app.banner(e.message); }
      restore();
    };
  }
  dlg.showModal();
}

/* ---------- 事件总线（展开行内操作按钮/输入，委托到 page-body） ---------- */

$("page-body").addEventListener("click", (ev) => {
  const b = ev.target.closest("[data-act]");
  if (!b) return;
  ev.stopPropagation();
  const cell = b.closest(".detail-cell");
  const input = cell?.querySelector(`[data-in="${b.dataset.act}"]`)?.value ?? "";
  runAction(b.dataset.act, decodeURIComponent(b.dataset.id), input, b);
});

app.actions.innerHTML = `<button class="lt-btn" id="btn-new">✚ 新建交接单</button><button class="lt-btn" id="btn-refresh">↻ 刷新</button>`;
$("btn-new").onclick = openCreate;
$("btn-refresh").onclick = () => reload();

reload();
