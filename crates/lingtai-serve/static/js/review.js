// 审核队列（AntD 风格静态前端）：待审/矛盾两段记忆 + 人工裁决队列（M86 A3）
// 数据面：GET /api/memories?status=pending|conflict&limit=100
//        GET /api/memories/{id}/versions（矛盾 reason：最近非编辑）
//        POST /api/memories/{id}/status {status: active|archived, reason?}
//        GET /api/conflicts?status=all&limit=50 + POST /api/conflicts/{id}/resolve
// 「自动批准（dream）观测段」无 REST 数据面（事件仅 store 内部消费），暂占位。
import { $, api, esc, init, message, confirmAction, busy } from "./common.js";

const LIMIT = 100;
const state = { loading: false, pending: [], conflicts: [], queue: [], expanded: new Set() };

const app = init({
  active: "/app/review", area: "工作台", crumb: "审核",
  title: "审核队列",
  sub: "REST/MCP 写入恒落待审；矛盾行两路（写入即疑 + 审计不可证）经人工裁决收口。",
});
const { guard } = app;

const TYPE_TAG = {
  episodic: `<span class="lt-tag blue">情景</span>`,
  semantic: `<span class="lt-tag green">语义</span>`,
  procedural: `<span class="lt-tag purple">程序性</span>`,
  feedback: `<span class="lt-tag gold">反馈</span>`,
  user: `<span class="lt-tag default">画像</span>`,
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
  <div class="lt-card-head"><span>${title}</span><span class="extra lt-tag default no-dot">${rows.length} 条</span></div>
  <div class="lt-card-body p0">${rows.length
    ? `<div class="lt-tablewrap"><table class="lt-table">
      <thead><tr><th style="width:30px"></th><th>标题 / 摘要</th><th>类型</th><th>范围</th>
        <th>来源</th><th>时间</th><th>操作</th></tr></thead>
      <tbody>${rows.map(memRow).join("")}</tbody></table></div>`
    : `<div class="lt-empty">${extraNote ?? "暂无"}</div>`}
  </div>
</div>`;
}

function memRow(m) {
  const open = state.expanded.has(m.id);
  const title = m.title?.trim() || (m.body ?? "").slice(0, 46) || "（无题）";
  return `
  <tr class="expandable" data-x="${esc(m.id)}" data-kind="mem">
    <td><span class="caret ${open ? "open" : ""}">›</span></td>
    <td class="strong" style="max-width:320px; overflow:hidden; text-overflow:ellipsis; white-space:nowrap">${esc(title)}</td>
    <td>${TYPE_TAG[m.type] ?? esc(m.type)}</td>
    <td><code>${esc(m.scope)}</code></td>
    <td class="text-body-3">${(m.sources ?? []).length}</td>
    <td class="text-body-3" style="white-space:nowrap">${esc(fmtAt(m.modified_at))}</td>
    <td style="white-space:nowrap">
      <button class="lt-btn sm primary" data-status="active" data-id="${esc(m.id)}">批准</button>
      <button class="lt-btn sm" data-status="archived" data-id="${esc(m.id)}">归档</button>
    </td>
  </tr>
  ${open ? `<tr><td></td><td colspan="6" class="detail-cell">
    <div class="mem-detail">
      <div class="kv"><span class="k">行号</span><span class="v"><code>${esc(m.id)}</code></span></div>
      <div class="kv"><span class="k">正文</span><pre class="lt-pre">${esc(m.body)}</pre></div>
      <div class="kv"><span class="k">版本链</span><span class="v" id="ver-${esc(m.id)}"><span class="text-body-3">（展开即拉取）</span></span></div>
    </div>
  </td></tr>` : ""}`;
}

const KIND_TAG = {
  on_write_suspect: `<span class="lt-tag gold">写入即疑</span>`,
  audit_unverifiable: `<span class="lt-tag purple">审计不可证</span>`,
};
const CQ_STATUS = {
  open: `<span class="lt-tag gold">待裁决</span>`,
  resolved: `<span class="lt-tag green">已裁决</span>`,
  dismissed: `<span class="lt-tag default">已驳回</span>`,
};

function queueCard(rows) {
  const openN = rows.filter((c) => c.status === "open").length;
  const sorted = [...rows].sort((a, b) => (a.status === "open" ? -1 : 1) - (b.status === "open" ? -1 : 1));
  return `
<div class="lt-card">
  <div class="lt-card-head"><span>人工裁决队列（conflicts）</span>
    <span class="extra lt-tag gold">${openN} 待裁决 / ${rows.length} 总</span></div>
  <div class="lt-card-body p0">${rows.length
    ? `<div class="lt-tablewrap"><table class="lt-table">
      <thead><tr><th>类型</th><th>左 / 右</th><th>状态 · 裁决结果</th>
        <th>证据</th><th style="text-align:right">操作</th></tr></thead>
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
            ? `<button class="lt-btn sm danger" data-res="confirm" data-keep="left" data-cid="${esc(c.id)}">留左</button>
               <button class="lt-btn sm danger" data-res="confirm" data-keep="right" data-cid="${esc(c.id)}">留右</button>
               <button class="lt-btn sm" data-res="dismiss" data-cid="${esc(c.id)}">误报驳回</button>`
            : `<span class="text-body-3">—</span>`}</td>
        </tr>`).join("")}
      </tbody></table></div>`
    : `<div class="lt-empty">暂无人工裁决记录</div>`}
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
${memCard("待审核（pending）", state.pending, "暂无待审核记忆")}
${memCard("矛盾待裁决（conflict 记忆）", state.conflicts, "暂无矛盾记忆")}
${queueCard(state.queue)}
<div class="lt-card">
  <div class="lt-card-head"><span>自动批准（dream）观测</span></div>
  <div class="lt-card-body">
    <p class="text-body-3" style="margin:0">四管道（encode / upgrade / profile / audit）产出自动批准生效，无需人工动作——
    该观测段数据面为 memories.approved 事件，暂无 REST 通道；误批条目可经记忆详情版本历史回滚。
    REST 事件端点补齐后本段接入。</p>
  </div>
</div>`;

  for (const tr of document.querySelectorAll("tr.expandable")) {
    tr.onclick = async (ev) => {
      if (ev.target.closest("[data-status],[data-res]")) return; // 操作按钮不触发展开
      const id = tr.dataset.x;
      state.expanded.has(id) ? state.expanded.delete(id) : state.expanded.add(id);
      render();
      if (state.expanded.has(id)) {
        try {
          const vers = await api(`/api/memories/${encodeURIComponent(id)}/versions`);
          const host = $(`ver-${id}`);
          if (!host) return;
          host.innerHTML = vers.length
            ? `<ul class="lt-list">${vers.map((v) =>
                `<li><code>v${v.version_no}</code> ${esc(fmtAt(v.at))} · ${esc(v.actor)}${
                  v.reason ? ` — ${esc(v.reason)}` : ""}</li>`).join("")}</ul>`
            : `<span class="text-body-3">（无版本记录）</span>`;
        } catch (e) { app.banner(e.message); }
      }
    };
  }
}

/* ---------- 操作 ---------- */

async function setStatus(id, status) {
  const conf = {
    active: { title: "批准确认", body: `记忆 ${id.slice(0, 12)}… 批准生效（pending → active）？`, okText: "批 准" },
    archived: { title: "归档确认", body: `记忆 ${id.slice(0, 12)}… 归档下架？归档行不再参与检索。`, danger: true, okText: "归 档" },
  }[status];
  if (!(await confirmAction(conf))) return;
  await guard(async () => {
    await api(`/api/memories/${encodeURIComponent(id)}/status`, {
      method: "POST", body: JSON.stringify({ status }),
    });
    message(status === "active" ? "已批准生效" : "已归档");
    await reload();
  });
}

async function resolve(cid, action, keep, btn) {
  const conf = {
    confirm: {
      title: "矛盾成立确认",
      body: `保留${keep === "left" ? "左" : "右"}侧恢复 active、另一侧归档。此裁决单事务生效并落审计事件。`,
      danger: true, okText: `留${keep === "left" ? "左" : "右"}`,
    },
    dismiss: { title: "误报驳回确认", body: "Conflict 记忆恢复 active，矛盾记录转 dismissed。", okText: "驳 回" },
  }[action];
  if (!(await confirmAction(conf))) return;
  const restore = busy(btn);
  await guard(async () => {
    await api(`/api/conflicts/${encodeURIComponent(cid)}/resolve`, {
      method: "POST",
      body: JSON.stringify(keep ? { action, keep } : { action }),
    });
    message(action === "confirm" ? "已裁决（矛盾成立）" : "已驳回（误报）");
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

app.actions.innerHTML = `<button class="lt-btn" id="btn-refresh">↻ 刷新</button>`;
$("btn-refresh").onclick = () => reload();

reload();
