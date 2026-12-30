// 审核队列（AntD 风格静态前端）：待审/矛盾两段 + 人工裁决队列
// 记忆行点击进独立详情页（/app/memories/detail——版本链/编辑/回滚在彼处）；
// 裁决操作（留左/留右/误报驳回）是队列快操作，保留行内。
// 数据面：GET /api/memories?status=…；GET /api/conflicts + POST .../resolve；
//        POST /api/memories/{id}/status（批准/归档快操作；批准在途提案带确认时看到的置顶态
//        与提案内容版本——弹框前读一次版本链取令牌）；POST /api/memories/status-batch（批量——
//        按服务端的单批上限在前端分块、顺序提交）
//        行内裁决与勾选框按请求者角色出（角色位随行下发——见 common.js canDecide：裁决要 admin，
//        没有权限的行出一句说明、不可勾）；批量前与弹框前「看一眼」的重取都走静默读 ?quiet=true
import { $, api, esc, fmtAt, init, message, confirmAction, busy, loadScopeNames, loadView, scopeHtml, canDecide, isLiveProposal, latestVersionOf, mapLimited, proposalApproval, proposalTag, pinnedTag, sameRowSeen, targetPinnedTag, statusName, refetchOnReturn } from "./common.js";
import { t } from "./i18n.js";

// 三段分页（批 15b A4b）：每页条数 + limit+1 探测下一页存在性
//（多取 1 条判 hasMore，无 total 计数查询——后端 offset 分页窗口在
// 过滤后行集上取，前端只消费 hasMore）
const PAGE = 100;
const QPAGE = 50;
// 批量提交的分块宽度：与服务端 status-batch 的单批上限同值——选中的条目再多也按它切块、顺序提交
const BATCH = 100;
// 行标题（列表格与批量确认的点名共用）：缺标题取正文头，再没有出「无题」
const headOf = (m) => m.title?.trim() || (m.body ?? "").slice(0, 46) || t("rev.untitled");
const seg = () => ({ rows: [], offset: 0, page: 1, hasMore: false });
const state = {
  loading: false, loadError: null,
  pending: seg(), conflicts: seg(), queue: seg(),
  // pending 段批量选择集（M101 C2——checkbox 批量批准/驳回）
  selected: new Set(),
  // 批量流程核对选中条目的期间（重取不在当前页的选中条目 / 读随批提案的令牌）：两个
  // 批量按钮禁用，批量入口单飞
  batchBusy: false,
  // 批量提交期间（确认框关闭之后、各块全部落定之前）：两个批量按钮禁用、批量入口单飞、
  // 批量条出进行态；batchProgress = 正在提交第几块 { k, n }
  batchSending: false,
  batchProgress: null,
  // M107/R7-A 键盘流：qexp = 展开对比的 conflict id；kbd = 键盘选中
  // open 行 id；pre = 预选动作 {cid, action, keep}（1/2/d 预选、Enter 执行）
  qexp: null,
  kbd: null,
  pre: null,
};
// 批准流程的点击序号：弹框前有一次重取的 await，只认最后一次点击
let approveSeq = 0;

/* ---------- 读屏播报（live region） ---------- */
// 批量流程的核对 / 提交进度播报给读屏：常驻的 polite live region，挂在 body 下、不在批量条里
//——批量条每次 render() 整段重建，带正文新建的 status 区域读屏不播；批量条自身标 aria-busy，
// 里面的改动读屏要等它复位才读。第一次有选中项时就把空区域建好（见勾选框的 onchange）：
// 读屏器对「新建即带文」的区域不一定播报，批量的第一次播报之前它已在文档里。announce 以空串清空。
let liveEl = null;
const liveRegion = () => {
  if (!liveEl) {
    liveEl = document.createElement("div");
    liveEl.className = "lt-live";
    liveEl.dataset.batchLive = "";
    liveEl.setAttribute("role", "status");
    liveEl.setAttribute("aria-live", "polite");
    document.body.appendChild(liveEl);
  }
  return liveEl;
};
const announce = (text) => { liveRegion().textContent = text; };

const app = init({
  active: "/app/review", area: t("common.area.default"), crumb: t("rev.crumb"),
  title: t("nav.review"),
  });
const { guard, load } = app;

const TYPE_TAG = {
  episodic: `<span class="lt-tag blue">${t("rev.type.episodic")}</span>`,
  semantic: `<span class="lt-tag green">${t("rev.type.semantic")}</span>`,
  procedural: `<span class="lt-tag purple">${t("rev.type.procedural")}</span>`,
  feedback: `<span class="lt-tag gold">${t("rev.type.feedback")}</span>`,
  user: `<span class="lt-tag default">${t("rev.type.profile")}</span>`,
};

async function reload() {
  await load(state, render, async (signal) => {
    const [pend, conf, queue] = await Promise.all([
      fetchSeg("pending", `/api/memories?status=pending&limit=${PAGE + 1}`, PAGE, signal),
      fetchSeg("conflicts", `/api/memories?status=conflict&limit=${PAGE + 1}`, PAGE, signal),
      fetchSeg("queue", `/api/conflicts?status=all&limit=${QPAGE + 1}`, QPAGE, signal),
      loadScopeNames(),
    ]);
    // 只换行与 hasMore：段上的页码 / 偏移与批量选择集不动（重取沿用当前页）
    return {
      pending: { ...state.pending, ...pend },
      conflicts: { ...state.conflicts, ...conf },
      queue: { ...state.queue, ...queue },
    };
  });
}

// 单段按当前 offset 取页（limit+1 探测 hasMore 后裁回页宽）；结果返回给调用方。signal 可选：加载回调传它（被顶掉的加载中止这次读），翻页不传
async function fetchSeg(key, base, page, signal) {
  const rows = await api(`${base}&offset=${state[key].offset}`, { signal });
  return { hasMore: rows.length > page, rows: rows.slice(0, page) };
}

// 翻页：dir ∈ {-1, +1}；越界（第 1 页向前 / 无下一页）不动作
async function turn(key, base, page, dir) {
  const sg = state[key];
  const next = sg.page + dir;
  if (next < 1 || (dir > 0 && !sg.hasMore)) return;
  sg.page = next;
  sg.offset = (next - 1) * page;
  await guard(async () => { Object.assign(state[key], await fetchSeg(key, base, page)); render(); });
}

// 记忆段卡片（分页化：seg = {rows, page, hasMore}）；selectable =
// 行首 checkbox 批量列（仅 pending 段——M101 C2）
function memCard(title, sg, key, page, extraNote, selectable) {
  const rows = sg.rows;
  // 可裁决的行（请求者对该行 scope 是 admin）：全选只选它们；一行都不可裁决时全选不可用
  const decidable = selectable ? rows.filter(canDecide) : [];
  const allChecked = decidable.length > 0 && decidable.every((m) => state.selected.has(m.id));
  const headCell = selectable
    ? `<th style="width:32px"><input type="checkbox" data-sel-all ${allChecked ? "checked" : ""
        } ${rows.length && decidable.length ? "" : "disabled"} title="${rows.length && !decidable.length ? t("rev.role.decide.note") : t("rev.batch.all")}"></th>`
    : "";
  // 选中的条目里可裁决的条数：不可裁决的行勾不了，只有「勾选时还可裁决、之后角色变了」的存量会落进来；
  // 不在当前页的选中条目没有行 DTO，按可裁决计（它们经批量前的重取再核）。为 0 时两个批量按钮 disabled
  const decidableSelected = selectable
    ? [...state.selected].filter((id) => { const m = rows.find((r) => r.id === id); return !m || canDecide(m); }).length
    : 0;
  const pager = `
  <div style="display:flex; justify-content:flex-end; gap:8px; padding:8px 16px; border-top:1px solid rgba(128,128,128,.15)">
    <button class="lt-btn sm" data-seg="${key}" data-dir="-1" data-page="${page}" ${sg.page <= 1 ? "disabled" : ""}>${t("rev.page.prev")}</button>
    <span class="text-body-3" style="align-self:center">${t("rev.page.info", { page: esc(sg.page) })}</span>
    <button class="lt-btn sm" data-seg="${key}" data-dir="1" data-page="${page}" ${sg.hasMore ? "" : "disabled"}>${t("rev.page.next")}</button>
  </div>`;
  return `
<div class="lt-card" style="margin-bottom:16px">
  <div class="lt-card-head"><span>${title}</span><span class="extra lt-tag default no-dot">${t("rev.count", { n: esc(rows.length) })}</span></div>
  <div class="lt-card-body p0">${rows.length
    ? `<div class="lt-tablewrap"><table class="lt-table">
      <thead><tr>${headCell}<th>${t("rev.h.title")}</th><th>${t("rev.h.type")}</th><th>${t("rev.h.scope")}</th>
        <th>${t("rev.h.source")}</th><th>${t("rev.h.at")}</th><th style="text-align:right">${t("rev.h.op")}</th></tr></thead>
      <tbody>${rows.map((m) => {
        const head = headOf(m);
        const selCell = selectable
          ? `<td><input type="checkbox" data-sel="${esc(m.id)}" ${state.selected.has(m.id) ? "checked" : ""}${canDecide(m) ? "" : ` disabled title="${t("rev.role.decide.note")}"`}></td>`
          : "";
        return `
        <tr>
          ${selCell}
          <td class="strong rowlink" data-x="${esc(m.id)}" style="cursor:pointer;max-width:360px;
            overflow:hidden; text-overflow:ellipsis; white-space:nowrap" title="${t("rev.rowdetail")}">${proposalTag(m)}${pinnedTag(m)}${targetPinnedTag(m)}${esc(head)}</td>
          <td>${TYPE_TAG[m.type] ?? esc(m.type)}</td>
          <td>${scopeHtml(m.scope)}</td>
          <td class="text-body-3">${(m.sources ?? []).length}</td>
          <td class="text-body-3" style="white-space:nowrap">${esc(fmtAt(m.modified_at))}</td>
          <td style="white-space:nowrap; text-align:right">${canDecide(m)
            ? `<button class="lt-btn sm primary" data-status="active" data-id="${esc(m.id)}">${t("rev.btn.approve")}</button>
               <button class="lt-btn sm" data-status="archived" data-id="${esc(m.id)}">${t("rev.btn.archive")}</button>`
            : `<span class="text-body-3" data-role-note="decide">${t("rev.role.decide.note")}</span>`}
          </td>
        </tr>`;
      }).join("")}</tbody></table></div>`
    : `<div class="lt-empty">${extraNote ?? t("rev.empty.short")}</div>`}${rows.length || sg.page > 1 ? pager : ""}
  </div>
  ${selectable ? `
  <div data-batch-bar${state.batchBusy || state.batchSending ? ' aria-busy="true"' : ""} style="display:flex; justify-content:flex-end; align-items:center; gap:8px; padding:8px 16px; border-top:1px solid rgba(128,128,128,.15)">
    <span class="text-body-3">${t("rev.batch.selected", { n: state.selected.size })}</span>
    ${state.batchBusy ? `<span class="text-body-3" data-batch-checking><span class="spin"></span> ${t("rev.batch.checking")}</span>` : ""}
    ${state.batchSending ? `<span class="text-body-3" data-batch-sending><span class="spin"></span> ${t("rev.batch.sending", state.batchProgress ?? {})}</span>` : ""}
    <button class="lt-btn sm primary" data-batch="active" ${state.selected.size && decidableSelected && !state.batchBusy && !state.batchSending ? "" : "disabled"}>${t("rev.batch.approve")}</button>
    <button class="lt-btn sm danger" data-batch="archived" ${state.selected.size && decidableSelected && !state.batchBusy && !state.batchSending ? "" : "disabled"}>${t("rev.batch.archive")}</button>
  </div>` : ""}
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
// 预选动作标记（R7-A 键盘流 1/2/d——Enter 执行前行内可见）
const PRESET_TAG = {
  "confirm:left": `<span class="lt-tag gold">${t("rev.queue.preset.left")}</span>`,
  "confirm:right": `<span class="lt-tag gold">${t("rev.queue.preset.right")}</span>`,
  "dismiss:": `<span class="lt-tag default">${t("rev.queue.preset.dismiss")}</span>`,
};

// 双栏对比单侧卡（R7-A 裁决去盲盒核心）：m = left_memory/right_memory
// 快照（MemoryDto 同形）；null = purged/缺行——显式「已不在」不隐藏
// 证据链断裂。id 缺失（单侧矛盾右栏）显示「无对侧」。
function sideCard(label, id, m) {
  if (!id) return `<div class="conflict-side"><div class="side-h">${label}</div>
    <div class="lt-empty" style="padding:12px">${t("rev.queue.noside")}</div></div>`;
  // 头行带置顶标注：置顶旧条被新条压过是最需要标记的裁决（留右 = 弃置置顶旧条）
  const head = `<div class="side-h">${label} <code>${esc(id.slice(0, 12))}</code>${m ? pinnedTag(m) : ""}</div>`;
  if (!m) return `<div class="conflict-side">${head}
    <div class="lt-empty" style="padding:12px">${t("rev.queue.gone")}</div></div>`;
  return `
<div class="conflict-side">
  ${head}
  <div class="kvline"><span class="k">${t("rev.cmp.type")}</span><span>${TYPE_TAG[m.type] ?? esc(m.type)}</span>
    <span class="k" style="margin-left:12px">${t("rev.cmp.status")}</span><span>${esc(statusName(m.status))}</span></div>
  <div class="kvline"><span class="k">${t("rev.cmp.confidence")}</span><span>${esc(m.confidence ?? "—")}</span>
    <span class="k" style="margin-left:12px">${t("rev.cmp.created")}</span><span class="text-body-3">${esc(fmtAt(m.created_at))}</span></div>
  <div class="side-title strong">${esc(m.title?.trim() || t("rev.untitled"))}</div>
  <pre class="lt-pre">${esc(m.body ?? "")}</pre>
</div>`;
}

// 展开区：双栏对比 + evidence 全文 + 裁决按钮组（行内只留摘要——
// 按钮移入展开区，误触面随展开动作收敛）
function queueDetail(c) {
  return `
<div class="queue-detail">
  <div class="conflict-compare">
    ${sideCard(t("rev.cmp.left"), c.left_id, c.left_memory)}
    ${sideCard(t("rev.cmp.right"), c.right_id, c.right_memory)}
  </div>
  <div class="kvline" style="margin-top:10px"><span class="k">${t("rev.cmp.evidence")}</span>
    <span>${esc(c.evidence ?? "—")}</span></div>
  ${c.status === "open" ? `
  <div style="display:flex; gap:8px; margin-top:10px; flex-wrap:wrap">
    <button class="lt-btn sm danger" data-res="confirm" data-keep="left" data-cid="${esc(c.id)}">${t("rev.btn.left")}</button>
    <button class="lt-btn sm danger" data-res="confirm" data-keep="right" data-cid="${esc(c.id)}">${t("rev.btn.right")}</button>
    <button class="lt-btn sm" data-res="dismiss" data-cid="${esc(c.id)}">${t("rev.btn.dismiss")}</button>
  </div>` : ""}
</div>`;
}

function queueCard(sg) {
  const rows = sg.rows;
  const openN = rows.filter((c) => c.status === "open").length;
  const sorted = [...rows].sort((a, b) => (a.status === "open" ? -1 : 1) - (b.status === "open" ? -1 : 1));
  return `
<div class="lt-card">
  <div class="lt-card-head"><span>${t("rev.queue.title")}</span>
    <span class="extra lt-tag gold">${t("rev.queue.count", { open: esc(openN), total: esc(rows.length) })}</span>
    <span class="extra text-body-3">${t("rev.queue.remain", { n: esc(openN) })}</span></div>
  <div class="lt-card-body p0">${rows.length
    ? `<div class="lt-tablewrap"><table class="lt-table">
      <thead><tr><th style="width:28px"></th><th>${t("rev.qh.kind")}</th><th>${t("rev.qh.lr")}</th><th>${t("rev.qh.status")}</th>
        <th>${t("rev.qh.evidence")}</th><th style="text-align:right">${t("rev.qh.op")}</th></tr></thead>
      <tbody>${sorted.map((c) => {
        const open = c.status === "open";
        const expandedRow = state.qexp === c.id;
        const preset = open && state.pre?.cid === c.id
          ? PRESET_TAG[`${state.pre.action}:${state.pre.keep ?? ""}`] : "";
        return `
        <tr${open ? ` class="expandable${state.kbd === c.id ? " kbd-selected" : ""}" data-cid="${esc(c.id)}" title="${t("rev.queue.expand")}"` : ""}>
          <td>${open ? `<span class="caret${expandedRow ? " open" : ""}">▶</span>` : ""}</td>
          <td>${KIND_TAG[c.kind] ?? esc(c.kind)}</td>
          <td><code>${esc(c.left_id.slice(0, 12))}</code>${c.left_memory?.pinned ? " " + pinnedTag(c.left_memory) : ""}${
            c.right_id ? ` <span class="text-body-3">/</span> <code>${esc(c.right_id.slice(0, 12))}</code>${
              c.right_memory?.pinned ? " " + pinnedTag(c.right_memory) : ""}` : ""}</td>
          <td>${CQ_STATUS[c.status] ?? esc(c.status)}${
            c.resolution ? `<div class="text-body-3" style="margin-top:2px">${esc(c.resolution)}</div>` : ""}</td>
          <td style="max-width:320px; overflow:hidden; text-overflow:ellipsis; white-space:nowrap" title="${esc(c.evidence ?? "")}">
            ${esc((c.evidence ?? "").slice(0, 46) || "—")}</td>
          <td style="white-space:nowrap; text-align:right">${preset}${open
            ? `<button class="lt-btn sm" data-qexp="${esc(c.id)}" aria-label="${expandedRow ? t("rev.queue.collapse") : t("rev.queue.expand")}">${expandedRow ? "▴" : "▾"}</button>`
            : `<span class="text-body-3">—</span>`}</td>
        </tr>
        ${expandedRow ? `<tr data-detail="${esc(c.id)}"><td colspan="6" class="detail-cell">${queueDetail(c)}</td></tr>` : ""}`;
      }).join("")}
      </tbody></table></div>`
    : `<div class="lt-empty">${t("rev.queue.empty")}</div>`}${rows.length
    ? `<div class="text-body-3" style="padding:6px 16px; border-top:1px solid rgba(128,128,128,.15)">${t("rev.queue.kbd")}</div>` : ""}${rows.length || sg.page > 1 ? `
  <div style="display:flex; justify-content:flex-end; gap:8px; padding:8px 16px; border-top:1px solid rgba(128,128,128,.15)">
    <button class="lt-btn sm" data-seg="queue" data-dir="-1" ${sg.page <= 1 ? "disabled" : ""}>${t("rev.page.prev")}</button>
    <span class="text-body-3" style="align-self:center">${t("rev.page.info", { page: esc(sg.page) })}</span>
    <button class="lt-btn sm" data-seg="queue" data-dir="1" ${sg.hasMore ? "" : "disabled"}>${t("rev.page.next")}</button>
  </div>` : ""}
  </div>
</div>`;
}

function render() {
  const pending = loadView(state, `<div class="lt-card lt-spinmask"><div class="lt-card-body">
        <div class="skeleton" style="width:60%"></div>
        <div class="skeleton" style="width:92%"></div>
        <div class="skeleton" style="width:74%"></div>
      </div><span class="lt-spin"></span></div>`);
  if (pending) { $("page-body").innerHTML = pending; return; }
  $("page-body").innerHTML = `
${memCard(t("rev.sec.pending"), state.pending, "pending", PAGE, t("rev.empty.pending"), true)}
${memCard(t("rev.sec.conflict"), state.conflicts, "conflicts", PAGE, t("rev.empty.conflict"))}
${queueCard(state.queue)}
`;

  for (const td of document.querySelectorAll("td.rowlink")) {
    td.onclick = () => { location.href = `/app/memories/detail?id=${encodeURIComponent(td.dataset.x)}`; };
  }
  // pending 段 checkbox（M101 C2）：单选 + 表头全选——选择态进
  // state.selected，整页重渲染保 checkbox 状态；选择集首次非空时把读屏播报的
  // 空区域建好（见 liveRegion）
  const selectChanged = () => { if (state.selected.size) liveRegion(); render(); };
  for (const cb of document.querySelectorAll("input[data-sel]")) {
    cb.onchange = () => {
      if (cb.checked) state.selected.add(cb.dataset.sel);
      else state.selected.delete(cb.dataset.sel);
      selectChanged();
    };
  }
  const selAll = document.querySelector("input[data-sel-all]");
  if (selAll) selAll.onchange = () => {
    // 全选只选可裁决的行（不可裁决的行勾不了，见 memCard）；取消全选清掉本页全部
    if (selAll.checked) state.pending.rows.forEach((m) => { if (canDecide(m)) state.selected.add(m.id); });
    else state.pending.rows.forEach((m) => state.selected.delete(m.id));
    selectChanged();
  };
  // M107/R7-A：queue open 行展开/收起改走 page-body click 委托（行 onclick
  // + 按钮委托双绑定会双 toggle 抵消——事件先过 tr 再冒泡 page-body 两处
  // 都触发；统一单点分发见文件末尾委托段）
}

/* ---------- 操作 ---------- */

async function setStatus(id, status, btn) {
  // conflict 段的批准 = 人工否决 dream 自动失效（恢复 active）——
  // reason 落 `veto:` 前缀（M101 A5-3/T3 联动：事件 reason + 版本链
  // 快照 + stats vetoed 扫描三处同源）；pending 段照旧不带 reason
  //（入库审核非否决）。段落判定按行归属（两段 id 集不相交）。
  const fromConflict = state.conflicts.rows.some((m) => m.id === id);
  const conf = {
    active: { title: t("rev.st.approve.title"), body: t("rev.st.approve.body", { id: esc(id.slice(0, 12)) }), okText: t("rev.st.approve.ok") },
    archived: { title: t("rev.st.archive.title"), body: t("rev.st.archive.body", { id: esc(id.slice(0, 12)) }), danger: true, okText: t("rev.st.archive.ok") },
  }[status];
  // 被点的按钮在弹框前的读期间（批准在途提案读版本链 + 重取本行）与确认后的 POST 期间进 busy——
  // 不让第二次点击发生；让位判定仍在 proposalApproval 里。让位 / 读不到 / 过期 / 用户取消 / POST 落定
  // 各条路径都在 finally 恢复
  const restore = btn ? busy(btn) : null;
  try {
    // 在途提案行的批准走共享的知情确认（详情页同一份）：正文点明目标与置顶态、
    // 目标置顶转 danger、请求带前置条件键（置顶态 + 提案内容版本——令牌由
    // proposalApproval 在弹框前读版本链取，再重取本行与列表行比对——列表加载到
    // 点击之间提案被改过的不批准）；普通待审行照旧
    let expected = {};
    const row = fromConflict ? null : state.pending.rows.find((m) => m.id === id);
    if (status === "active" && isLiveProposal(row)) {
      const seq = ++approveSeq;
      const a = await proposalApproval({
        id, m: row, fromList: true,
        stale: () => seq !== approveSeq || !!document.querySelector("dialog[open]"),
      });
      if (!a) return;
      // 版本链或本行读不到：不批准（不带令牌发出去等于静默丢掉保护）
      if (a.failed) { message(t("rev.st.token.fail"), false); return; }
      // 列表加载之后提案被改过：审核人看到的已过期——不开框、不发请求，提示并重读本页
      if (a.changed) { message(t("rev.st.seen.stale"), false); await reload(); return; }
      conf.body = a.body;
      conf.danger = a.danger;
      conf.okText = a.okText;
      expected = a.expected;
    }
    if (!(await confirmAction(conf))) return;
    await guard(async () => {
      const body = { status };
      if (fromConflict && status === "active") body.reason = "veto:review";
      try {
        await api(`/api/memories/${encodeURIComponent(id)}/status`, {
          method: "POST", body: JSON.stringify({ ...body, ...expected }),
        });
      } catch (e) {
        // 409 = 目标置顶态或提案内容与确认时看到的不符：提示并重读本页（行上的
        // 「目标已置顶」tag、正文与下一次确认文案跟上），由用户重新裁决；其余
        // 错误照常上横幅
        if (e.status !== 409) throw e;
        message(t("mem.st.stale"), false);
        await reload();
        return;
      }
      message(status === "active" ? t("rev.st.done.active") : t("rev.st.done.archived"));
      await reload();
    });
  } finally {
    restore?.();
    // 关框时按钮还在 busy（不可聚焦）——浏览器把焦点落到了 body 上：按钮还在页面上、
    // 没有别的框开着就把焦点还给它
    if (btn?.isConnected && !document.querySelector("dialog[open]")) btn.focus();
  }
}

// 不在当前页行里、也还没重取到的选中条目（选择集跨页保留）
function offPageSelected(rows) {
  const onPage = new Set(state.pending.rows.map((m) => m.id));
  return [...state.selected].filter((id) => !onPage.has(id) && !rows.has(id));
}

// 批量前重取不在当前页的选中条目：有上限的并行读（同时最多 6 条在途——上百条一起打出去
// 会占满浏览器与服务的连接池），读到的行按 id 回表。读是看一眼的静默读（?quiet=true：应答与缺省读
// 同形、不刷这些行的 last_accessed_at——批量前的核对不是一次访问）。404 = 行已不在（读接口「不存在 404；
// 403 只对在场条目出」）——从选择集里清掉、计入 gone 后跳过：别页的行已不在待审面就渲染不出
// 它的勾选框，留着会让每次批量都读失败，直到整页刷新。其它失败抛出，由调用方整批不发（状态
// 未知的行不进批量）。读完按当时的选择集再算一遍没读过的别页选中条目，直到没有——核对期间
// 新勾选的别页行补读；每一轮要么读到一个行、要么移出一个行、要么抛出，必然收敛。
// 每条不抛（结果与错误都以 [id, x] 收集），mapLimited 自身就不会抛
async function rereadOffPage() {
  const rows = new Map();
  let gone = 0;
  for (let todo = offPageSelected(rows); todo.length; todo = offPageSelected(rows)) {
    const got = await mapLimited(todo, 6, (id) =>
      api(`/api/memories/${encodeURIComponent(id)}?quiet=true`).then((m) => [id, m], (e) => [id, e]));
    for (const [id, r] of got) {
      if (!(r instanceof Error)) rows.set(id, r);
      else if (r.status === 404) {
        state.selected.delete(id);
        gone++;
      } else throw r;
    }
  }
  return { rows, gone };
}

// 确认正文里点名用：行标题归一空白并去首尾后超过 24 个码点截断（按码点——不切开
// 表情这类代理对；归一——多行标题 / 正文不断开点名行，正文头不以空白起止）；最多
// 列三条，多了带总数。顺序同请求体的条目顺序（勾选的先后）。items = 被点名的那几行
function namesOf(items) {
  const names = items.slice(0, 3).map((m) => {
    const cps = [...headOf(m).replace(/\s+/g, " ").trim()];
    return cps.length > 24 ? `${cps.slice(0, 24).join("")}…` : cps.join("");
  });
  return items.length > 3
    ? t("rev.batch.pinned.more", { titles: names.join(t("rev.batch.pinned.sep")), n: items.length })
    : names.join(t("rev.batch.pinned.sep"));
}

// 分块后每块请求体要带的前置条件键：「期望未置顶」每块照带，提案内容版本的表只留本块 id 的
// 表项（服务端按 id 查表，表外的条目本来就不带前置条件——整表照发会把别块的令牌也带上）
const expectedOf = (expected, part) => {
  if (!expected) return {};
  const keep = new Set(part);
  return {
    expected_target_pinned: expected.expected_target_pinned,
    expected_proposal_versions: Object.fromEntries(
      Object.entries(expected.expected_proposal_versions).filter(([id]) => keep.has(id))),
  };
};

// pending 段批量批准/驳回（M101 C2）：status-batch 恒 200 语义——部分失败逐条上报（fail
// 计数 + 前若干条 error 文案）；单批上限 100 由前端分块消化（选中的条目按 BATCH 切块、顺序
// 提交，逐条结果累加后按同一口径出提示）。核对 / 提交期间两个批量按钮禁用、批量入口单飞，
// 进度经 live region 播报给读屏。
async function batchSetStatus(status) {
  if (!state.selected.size || state.batchBusy || state.batchSending) return; // 核对 / 提交期间单飞
  const conf = status === "active"
    ? { title: t("rev.batch.approve.title"), body: "", okText: t("rev.batch.approve.ok") }
    : { title: t("rev.batch.archive.title"), body: t("rev.batch.archive.body", { n: state.selected.size }), danger: true, okText: t("rev.batch.archive.ok") };
  let ids;
  let expected;
  if (status === "active") {
    // 批准时的在途提案（详情页同口径的知情确认，批量的形态）：目标置顶的不随
    // 批量——置顶行上的提案恒留人审，逐条点行内「批准」或打开详情页裁决；其余
    // 随批量并声明「确认时目标未置顶」与「确认时的提案内容版本」，确认期间目标被
    // 置顶或提案正文被改的由服务端逐条答 stale。
    // 不在当前页的选中条目批量前重取后再判（当前页的行用加载时的置顶位）；
    // 核对期间两个批量按钮禁用
    state.batchBusy = true;
    render();
    announce(t("rev.batch.checking"));
    let rows;
    let gone;
    try {
      ({ rows, gone } = await rereadOffPage());
    } catch {
      message(t("rev.batch.reread.fail"), false);
      return;
    } finally {
      state.batchBusy = false;
      render();
      announce("");
    }
    // 已有弹框开着（重取期间别的流程到了确认）：这份让位
    if (document.querySelector("dialog[open]")) return;
    // 重取答 404 的行已跳过：出确认框时写进正文（提示条在模态遮罩之下、2.8 秒
    // 即散，传不到）；不出确认框的早退路径走提示条
    const goneTip = () => {
      if (gone) message(t("rev.batch.gone", { n: gone }), false);
    };
    ids = [...state.selected]; // 以重取完成后的选择集为准（核对期间取消勾选的不进批量）
    if (!ids.length) { goneTip(); return; } // 核对期间选中的行都没了：没有要发的，不出确认框
    const byId = new Map(state.pending.rows.map((m) => [m.id, m]));
    for (const m of rows.values()) byId.set(m.id, m);
    // 状态未知的行（当前页行与重取到的行都对不上）不当普通行发：整批不发
    if (ids.some((id) => !byId.has(id))) {
      message(t("rev.batch.reread.fail"), false);
      return;
    }
    const props = ids.map((id) => byId.get(id)).filter(isLiveProposal);
    const pinnedProps = props.filter((m) => m.proposal_target_pinned === true);
    if (pinnedProps.length) {
      const skip = new Set(pinnedProps.map((m) => m.id));
      ids = ids.filter((id) => !skip.has(id));
      if (!ids.length) {
        goneTip();
        message(t("rev.batch.pinned.skip", { n: pinnedProps.length }), false);
        return;
      }
    }
    conf.body = t("rev.batch.approve.body", { n: ids.length }); // 第一行报实际发出的条数（被排除的不计）
    if (gone) conf.body += `\n${t("rev.batch.gone", { n: gone })}`; // 跳过的行紧跟第一行
    // 随批的在途提案按类分报——改写与下线轻重不同，各报一行，没有的那类不出
    const sent = new Set(ids);
    const batchProps = props.filter((m) => sent.has(m.id));
    // 随批的提案逐条读版本链取内容版本的令牌，读完链再重取本行、与加载时的行比对内容
    // （两样都是静默读——版本链端点本就静默、重取本行走 ?quiet=true；并行有上限；弹框之前——请求体在确认期间不变）：任一条读不到 → 整批不发
    // （不带令牌发出去等于静默丢掉保护）；任一条与加载时的行不同 → 审核人看到的已过期，
    // 整批不发、提示并重读本页。读的期间两个批量按钮禁用（单飞），读完已有弹框开着的让位
    let proposalVersions = null;
    if (batchProps.length) {
      state.batchBusy = true;
      render();
      announce(t("rev.batch.checking"));
      let read = null;
      try {
        read = await mapLimited(batchProps, 6, async (m) => ({
          m,
          vers: await api(`/api/memories/${encodeURIComponent(m.id)}/versions`),
          now: await api(`/api/memories/${encodeURIComponent(m.id)}?quiet=true`), // 看一眼的静默读（同上）
        }));
      } catch {
        read = null; // 任一条读失败：下面的「读不到」分支整批不发
      } finally {
        state.batchBusy = false;
        render();
        announce("");
      }
      if (document.querySelector("dialog[open]")) return;
      if (!read) {
        goneTip();
        message(t("rev.batch.token.fail"), false);
        return;
      }
      if (read.some((r) => !sameRowSeen(r.now, r.m))) {
        goneTip();
        message(t("rev.batch.seen.stale"), false);
        await reload();
        return;
      }
      proposalVersions = Object.fromEntries(read.map((r) => [r.m.id, latestVersionOf(r.vers)]));
    }
    const edits = batchProps.filter((m) => m.proposal_kind !== "deprecate").length;
    const retires = batchProps.length - edits;
    if (edits) conf.body += `\n${t("rev.batch.proposal.edit", { n: edits })}`;
    if (retires) conf.body += `\n${t("rev.batch.proposal.deprecate", { n: retires })}`;
    if (pinnedProps.length) {
      // 被排除的条数一行、点名一行（最多三条，多了带总数）
      conf.body += `\n${t("rev.batch.pinned.skip", { n: pinnedProps.length })}`;
      conf.body += `\n${t("rev.batch.pinned.names", { titles: namesOf(pinnedProps) })}`;
      conf.danger = true;
    }
    if (batchProps.length) {
      expected = { expected_target_pinned: false, expected_proposal_versions: proposalVersions };
    }
  } else {
    ids = [...state.selected];
  }
  if (!(await confirmAction(conf))) return;
  // 自动分块：按 BATCH 切块、顺序提交（上一个落定才发下一个），每块只带本块的条目与本块提案
  // 的令牌表项，逐条结果累加后按同一口径出提示。提交期间两个批量按钮禁用、批量入口单飞，进度
  //（「正在提交第 k/n 批」）上批量条并经 live region 播报。某一块的请求本身失败（网络错、
  // 4xx / 5xx——拿不到逐条结果）就停下：已提交的块照常落账，未提交的条目保持选中、提示写明
  // 提交到哪一块
  const chunks = [];
  for (let i = 0; i < ids.length; i += BATCH) chunks.push(ids.slice(i, i + BATCH));
  const progress = (k) => {
    state.batchProgress = { k, n: chunks.length };
    render();
    announce(t("rev.batch.sending", state.batchProgress));
  };
  state.batchSending = true;
  progress(1);
  await guard(async () => {
    const results = [];
    let failedAt = 0; // 请求本身失败的那一块（1 起；0 = 全部落定）
    let failure = null;
    try {
      for (const [i, part] of chunks.entries()) {
        if (i) progress(i + 1);
        try {
          const r = await api("/api/memories/status-batch", {
            method: "POST",
            body: JSON.stringify({ ids: part, status, reason: "review batch", ...expectedOf(expected, part) }),
          });
          results.push(...(r.results ?? []));
        } catch (e) {
          failedAt = i + 1;
          failure = e;
          break;
        }
      }
    } finally {
      state.batchSending = false;
      state.batchProgress = null;
      render();
      announce("");
    }
    // 已提交的块里的条目：停下时 = 失败那一块之前的块，全部落定时 = 全部
    const submitted = chunks.slice(0, failedAt ? failedAt - 1 : chunks.length).flat();
    // stale 单独报（目标置顶态或提案内容与确认时看到的不符、未批准——重读后逐条
    // 裁决），不计进通用失败；其余失败照旧逐条上报
    const fails = results.filter((x) => !x.ok);
    const stale = fails.filter((x) => x.code === "stale");
    const rest = fails.filter((x) => x.code !== "stale");
    if (stale.length) message(t("rev.batch.stale", { n: stale.length }), false);
    if (rest.length) {
      message(t("rev.batch.fail", {
        ok: submitted.length - fails.length,
        fail: rest.length,
        first: rest[0]?.error ?? "",
      }), false); // 失败提示用错误样式（此前落在成功样式上）
    } else if (submitted.length > fails.length) {
      // 有条目 stale 时成功条目照样报数（stale 已单独提示、不计进失败）
      message(t("rev.batch.done", { n: submitted.length - fails.length }));
    }
    if (failedAt) {
      // 已提交的条目从选择集清掉，未提交的保持选中（重试不必重选）
      for (const id of submitted) state.selected.delete(id);
      message(t("rev.batch.stopped", {
        k: failedAt, n: chunks.length, done: failedAt - 1, why: failure?.message ?? "",
      }), false);
    } else {
      state.selected.clear();
    }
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
  const restore = btn ? busy(btn) : null; // 键盘流（R7-A）无按钮上下文
  await guard(async () => {
    await api(`/api/conflicts/${encodeURIComponent(cid)}/resolve`, {
      method: "POST",
      body: JSON.stringify(keep ? { action, keep } : { action }),
    });
    message(action === "confirm" ? t("rev.rs.done.confirm") : t("rev.rs.done.dismiss"));
    state.pre = null; // 裁决落地清预选（行已转终态，标记不再有意义）
    await reload();
  });
  restore?.();
}

$("page-body").addEventListener("click", (ev) => {
  const pb = ev.target.closest("[data-seg]");
  if (pb && !pb.disabled) {
    ev.stopPropagation();
    const dir = Number(pb.dataset.dir);
    const map = {
      pending: () => turn("pending", `/api/memories?status=pending&limit=${PAGE + 1}`, PAGE, dir),
      conflicts: () => turn("conflicts", `/api/memories?status=conflict&limit=${PAGE + 1}`, PAGE, dir),
      queue: () => turn("queue", `/api/conflicts?status=all&limit=${QPAGE + 1}`, QPAGE, dir),
    };
    map[pb.dataset.seg]?.();
    return;
  }
  const sb = ev.target.closest("[data-status]");
  if (sb) { ev.stopPropagation(); setStatus(sb.dataset.id, sb.dataset.status, sb); return; }
  const bb = ev.target.closest("[data-batch]");
  if (bb && !bb.disabled) { ev.stopPropagation(); batchSetStatus(bb.dataset.batch); return; }
  // 展开/收起（R7-A）：▾ 按钮与 open 行点击同一动作——单点分发防双 toggle
  //（qexp 按钮命中优先于行，否则按钮点击会再走一遍行分支）
  const cid = ev.target.closest("[data-qexp]")?.dataset.qexp
    ?? ev.target.closest("tr[data-cid]")?.dataset.cid;
  if (cid) {
    ev.stopPropagation();
    state.qexp = state.qexp === cid ? null : cid;
    render();
    return;
  }
  const rb = ev.target.closest("[data-res]");
  if (rb) {
    ev.stopPropagation();
    resolve(rb.dataset.cid, rb.dataset.res, rb.dataset.keep, rb);
  }
});

/* ---------- 键盘流（R7-A，Linear 范式） ---------- */
/* j/k/↓/↑ 选行；1/2/d 预选动作（Enter 执行）；Enter/o 展开；Esc 取消。
   短路三态：confirmAction 弹窗开着（Esc 归弹窗）/ 输入元素聚焦（不劫持
   打字）/ queue 无 open 行（无事可做）。 */
const KEY_NEXT = new Set(["j", "ArrowDown"]);
const KEY_PREV = new Set(["k", "ArrowUp"]);

function openQueueRows() {
  return state.queue.rows.filter((c) => c.status === "open");
}

function moveKbd(dir) {
  const rows = openQueueRows();
  if (!rows.length) return;
  const idx = rows.findIndex((c) => c.id === state.kbd);
  const ni = idx < 0 ? (dir > 0 ? 0 : rows.length - 1)
    : Math.max(0, Math.min(rows.length - 1, idx + dir));
  state.kbd = rows[ni].id;
  render();
  document.querySelector(`tr[data-cid="${CSS.escape(state.kbd)}"]`)
    ?.scrollIntoView({ block: "nearest" });
}

document.addEventListener("keydown", (ev) => {
  if (document.querySelector("dialog[open]")) return; // 弹窗自有键位
  const ae = document.activeElement;
  if (ae && (["INPUT", "TEXTAREA", "SELECT"].includes(ae.tagName) || ae.isContentEditable)) return;
  const rows = openQueueRows();
  if (!rows.length) return;
  const hasKbd = rows.some((c) => c.id === state.kbd);
  if (KEY_NEXT.has(ev.key)) { ev.preventDefault(); moveKbd(1); return; }
  if (KEY_PREV.has(ev.key)) { ev.preventDefault(); moveKbd(-1); return; }
  if (!hasKbd) return; // 1/2/d/Enter/o/Esc 均以选中行为前提
  const pre = (action, keep) => { state.pre = { cid: state.kbd, action, keep }; render(); };
  if (ev.key === "1") { pre("confirm", "left"); return; }
  if (ev.key === "2") { pre("confirm", "right"); return; }
  if (ev.key === "d" || ev.key === "D") { pre("dismiss", undefined); return; }
  if (ev.key === "o" || ev.key === "O") {
    state.qexp = state.qexp === state.kbd ? null : state.kbd;
    render();
    return;
  }
  if (ev.key === "Enter") {
    ev.preventDefault();
    if (state.pre?.cid === state.kbd) resolve(state.pre.cid, state.pre.action, state.pre.keep);
    else { state.qexp = state.qexp === state.kbd ? null : state.kbd; render(); }
    return;
  }
  if (ev.key === "Escape") {
    if (state.pre || state.qexp) { state.pre = null; state.qexp = null; render(); }
  }
});

reload();
refetchOnReturn(reload); // 回到本页（bfcache 恢复 / 切回标签页 / 网络恢复）时重验：走后台——没成功加载过的页面照首载分支重跑，见 common.js
