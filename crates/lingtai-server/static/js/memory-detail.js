// 记忆详情页（独立路由 /app/memories/detail?id=）：全文 + 版本链 + 编辑 + 状态操作
// 数据面：GET /api/memories/{id}；GET /api/memories/{id}/versions；
//        PATCH /api/memories/{id}（type/title/body/tags/confidence/expires_at/pinned）；
//        POST /api/memories/{id}/status；POST /api/memories/{id}/rollback/{version_no}（版本链的「回滚到此版」）；
//        POST /api/memories/{id}/restore（归档行的「恢复」——恢复转移：只翻状态位、不撤回归档后的编辑；
//        两个写请求都带确认时看到的链上最新快照号——确认期间这条行被改过则 409、什么都不写）；
//        POST /api/memories/{id}/status（批准在途提案带确认时看到的置顶态与提案内容版本——
//        同样 409、什么都不写）
import { $, api, esc, fmtAt, init, message, confirmAction, busy, modalForm, relAt, loadScopeNames, scopeHtml, actorTitle, isLiveProposal, proposalApproval, proposalTag, statusName, targetPinnedTag, proposalEndTag, emptyState, canDecide, canWrite, refetchOnReturn } from "./common.js";
import { t } from "./i18n.js";

const id = new URLSearchParams(location.search).get("id") ?? "";
const state = { m: null, vers: [], versFailed: false, loading: true, openDiff: null, loadError: null };

const app = init({
  active: "/app/memories", area: t("common.area.default"), crumb: t("mem.detail"),
  title: t("mem.detail"),
  sub: id ? "" : t("mem.missing.id"),
});
const { guard, load } = app;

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

// ---- 版本 diff（M111/R7-G）：前端手写词级 LCS，零依赖 ----
// 词元化：连续字母/数字/下划线折叠成词（英文不逐字符），其余（CJK/
// 标点/空白/换行）逐字符——中英混合文本通用。
function tokenize(s) {
  const out = [];
  for (const m of String(s ?? "").matchAll(/\w+|./gs)) out.push(m[0]);
  return out;
}
// 词元数上限防护：超限不再跑 O(n×m) LCS，退化整段替换高亮。
const DIFF_TOKEN_CAP = 1500;

// LCS → 合并连续同型的 op 序列 [{t: "="|"-"|"+", s}]；超限返回 null。
function diffOps(a, b) {
  const n = a.length, m = b.length;
  if (n > DIFF_TOKEN_CAP || m > DIFF_TOKEN_CAP) return null;
  const w = m + 1;
  const dp = new Uint32Array((n + 1) * w);
  for (let i = n - 1; i >= 0; i--)
    for (let j = m - 1; j >= 0; j--)
      dp[i * w + j] = a[i] === b[j]
        ? dp[(i + 1) * w + j + 1] + 1
        : Math.max(dp[(i + 1) * w + j], dp[i * w + j + 1]);
  const ops = [];
  const push = (t, s) => {
    const last = ops[ops.length - 1];
    if (last && last.t === t) last.s += s; else ops.push({ t, s });
  };
  let i = 0, j = 0;
  while (i < n && j < m) {
    if (a[i] === b[j]) { push("=", a[i]); i++; j++; }
    else if (dp[(i + 1) * w + j] >= dp[i * w + j + 1]) { push("-", a[i]); i++; }
    else { push("+", b[j]); j++; }
  }
  while (i < n) { push("-", a[i++]); }
  while (j < m) { push("+", b[j++]); }
  return ops;
}

// diff → HTML：esc 后包 diff-del/diff-add 高亮；超限（null）→ 整段替换。
function diffHtml(oldStr, newStr) {
  const ops = diffOps(tokenize(oldStr), tokenize(newStr));
  if (!ops) return `<span class="diff-del">${esc(oldStr)}</span><span class="diff-add">${esc(newStr)}</span>`;
  return ops.map((o) => o.t === "="
    ? esc(o.s)
    : `<span class="diff-${o.t === "-" ? "del" : "add"}">${esc(o.s)}</span>`).join("");
}

// diff 摘要（回滚弹窗用，纯文本）：变化字段 + 各字段增删词元量；
// 超限字段只列名（量记 "?"）。无变化返回空数组。
const DIFF_FIELDS = [
  ["title", (o) => o.title ?? ""],
  ["body", (o) => o.body ?? ""],
  ["tags", (o) => (o.tags ?? []).join(", ")],
];
function diffSummary(oldObj, newObj) {
  return DIFF_FIELDS.map(([k, get]) => {
    if (get(oldObj) === get(newObj)) return null;
    const ops = diffOps(tokenize(get(oldObj)), tokenize(get(newObj)));
    if (!ops) return { k, n: "?" };
    let add = 0, del = 0;
    for (const o of ops) { if (o.t === "+") add += o.s.length; else if (o.t === "-") del += o.s.length; }
    return add + del > 0 ? { k, n: `+${add}/−${del}` } : null;
  }).filter(Boolean);
}

// 版本行快照取值：serve 已解析为对象，null/缺失 → null（对比降级）。
const snapOf = (v) => (v.snapshot && typeof v.snapshot === "object" ? v.snapshot : null);

// 更近一态：链中下一号快照；链尾（最新快照）→ 当前行全文。
function newerOf(v, vers, m) {
  const next = vers.find((x) => x.version_no === v.version_no + 1);
  return next ? snapOf(next) : m;
}
const FIELD_LABEL = () => ({ title: t("mem.f.title"), body: t("mem.f.body"), tags: t("mem.f.tags") });

// 版本行 diff 块 HTML：三字段逐段（仅变化的字段）；无变化/快照缺失降级文案。
function diffBlockHtml(v, vers, m) {
  const oldObj = snapOf(v);
  const newer = newerOf(v, vers, m);
  if (!oldObj || !newer) return `<div class="lt-empty">${t("mem.diff.unavailable")}</div>`;
  const labels = FIELD_LABEL();
  const changed = DIFF_FIELDS.filter(([k, get]) => get(oldObj) !== get(newer));
  if (!changed.length) return `<div class="lt-empty">${t("mem.diff.none")}</div>`;
  return changed.map(([k, get]) =>
    `<div class="diff-field"><span class="diff-k">${labels[k]}</span><pre class="lt-pre">${diffHtml(get(oldObj), get(newer))}</pre></div>`
  ).join("");
}

// 溯源指针 → 落地页链接：`lt:t:` 三段族 → 会话详情页（指针径的 owner
// 由落地页按当前身份自带）；`lt:e:/lt:promote:/lt:generalize:/
// lt:edit:/lt:deprecate:` 尾段即记忆 id → 记忆详情页；其余族（lt:file: 等
// 无落地页形态）降级纯 code。personal: 反解不出 owner 的形态同降级。
function sourceLink(s, scope) {
  const code = `<code>${esc(s)}</code>`;
  if (/^lt:t:[^:]+:[^:]+:/.test(s)) {
    // 链接带上范围所有者：指针串本身不带 owner，缺它会话详情页答 400
    const owner = /^personal:([^:]+)/.exec(scope ?? "")?.[1];
    return owner
      ? `<a href="/app/transcripts/detail?id=${encodeURIComponent(s)}&owner=${encodeURIComponent(owner)}">${code}</a>`
      : code;
  }
  const tail = /^lt:(e|promote|generalize|edit|deprecate):(.+)$/.exec(s)?.[2];
  return tail
    ? `<a href="/app/memories/detail?id=${encodeURIComponent(tail)}">${code}</a>`
    : code;
}

// 提案批准流程的点击序号：弹框前有一次重取的 await，只认最后一次点击
let approveSeq = 0;

// background：回到本页（bfcache 恢复 / 切回标签页 / 网络恢复）起的重验那一次（refetchOnReturn 传的）——助手在返回值没变时不重画页面主体
async function reload({ background } = {}) {
  if (!id) {
    // URL 没带 id：没有「这一条」可找——页面主体出空态，不留空白
    state.loading = false;
    render();
    return;
  }
  if (!background) state.openDiff = null; // 版本链刷新后旧行可能已变，展开态收起；后台重验等落地之后按变没变再定
  const landed = await load(state, render, async (signal) => {
    // 先取版本链、再取行（范围名并行、失败静默）：回滚 / 恢复请求的前置条件令牌取自版本链，不得晚于
    // 它所对照的那次行读——两样并行取时，两次读之间落进的一次写会让页面成了「旧行 + 新令牌」，
    // 确认按没看到过的行发出、照常通过；这个次序下那样的写只会让令牌过期（409 → 重读）
    const scopeNames = loadScopeNames();
    // 版本链读失败：页面照常出（链表空），但记一位 versFailed——批准在途提案的内容版本令牌
    // 取自这条链，读不到就不批准（否则令牌是 0，改过的提案会陷进「409 → 重读仍失败 → 再点
    // 又一样」的循环，提示失实）；读恢复后的重读把它清掉
    let versFailed = false;
    const vers = await api(`/api/memories/${encodeURIComponent(id)}/versions`, { signal }).catch(() => {
      versFailed = true;
      return [];
    });
    const m = await api(`/api/memories/${encodeURIComponent(id)}`, { signal });
    await scopeNames;
    return { m, vers, versFailed }; // 结果交给助手并入：过期的重读写不进 state
  });
  if (background && landed === true) { state.openDiff = null; render(); } // 后台重验且数据变了：版本对比收起（同一个任务里再画一次，不出帧）
}

function render() {
  if (state.loading) {
    $("page-body").innerHTML = `<div class="lt-card lt-spinmask"><div class="lt-card-body">
      <div class="skeleton" style="width:50%"></div><div class="skeleton" style="width:90%"></div>
    </div><span class="lt-spin"></span></div>`;
    return;
  }
  if (!state.m) {
    // 空态只说状态：404 是「未找到」，403 是「无权查看」，其余失败（5xx / 网络）是「加载失败」——原因在顶部横幅里
    $("page-body").innerHTML = emptyState(state.loadError, t("mem.notfound"));
    return;
  }
  const m = state.m;
  const vers = sortedVersions();
  const propTags = proposalHeadTags(m, vers);
  // 提案行是否已应用：带指针 × 链上有应用快照——看的是账本，不是状态列。已应用是终局：
  // 归档的已应用行不给恢复；状态列回到待审的存量行（旧版本经回滚复活的）不给批准。
  // 版本链为空（含取数失败降级）判不出 → null，按未应用走，服务端守卫兜底
  const applied = m.proposal_kind ? proposalApplied(vers) : false;
  // 归档行的恢复入口：归档态且未应用，链上找得到归档前那一版的状态（目标状态——服务端按同一条
  // 规则从版本链取，这里只用来出入口与写确认框）；找不到不出
  const restorable = m.status === "archived" && !applied ? restoreVersion(vers) : null;
  // 动作按钮按请求者的角色出（角色位由服务端随行下发）：编辑 / 置顶要 writer，批准 / 禁用 / 恢复 / 回滚要
  // admin——没有对应角色的按钮不出，原本会出按钮的位置给一句权限说明（让人看得出是权限不够、不是功能没了）；
  // 键缺席（旧服务端）放行显示。「裁决类说明」的出场条件除待审 / 启用 / 可恢复三态外也算上版本链里会被
  // 收起的回滚入口（矛盾态等行只有这一处裁决入口，否则入口静默消失、看不出是权限不够）
  const write = canWrite(m);
  const decide = canDecide(m);
  const decideOffered = (m.status === "pending" && !applied) || m.status === "active" || !!restorable
    || vers.some((v) => rollbackOffered(v, applied));
  $("page-body").innerHTML = `
<div class="lt-card" style="margin-bottom:16px">
  <div class="lt-card-head"><span>${esc(m.title?.trim()) || t("mem.untitled")}</span>
    <span class="extra">${TYPE_TAG[m.type] ?? esc(m.type)} ${STATUS_TAG[m.status] ?? esc(m.status)}${m.pinned ? ` <span class="lt-tag gold">📌 ${t("common.pinned.tag")}</span>` : ""}${propTags ? ` ${propTags}` : ""}
      <button class="lt-btn sm" id="btn-back">${t("mem.back")}</button></span></div>
  <div class="lt-card-body">
    <div class="mem-detail">
      <div class="kv"><span class="k">${t("mem.k.id")}</span><span class="v"><code>${esc(m.id)}</code></span></div>
      <div class="kv"><span class="k">${t("mem.k.scope")}</span><span class="v">${scopeHtml(m.scope, { code: true })}</span></div>
      <div class="kv"><span class="k">${t("mem.k.conf")}</span><span class="v">${(m.confidence ?? 0).toFixed(2)}</span></div>
      <div class="kv"><span class="k">${t("mem.k.created")}</span><span class="v">${relAt(m.modified_at)}</span></div>
      ${m.expires_at ? `<div class="kv"><span class="k">${t("mem.k.expires")}</span><span class="v">${esc(fmtAt(m.expires_at, "—"))}</span></div>` : ""}
      ${(m.tags ?? []).length ? `<div class="kv"><span class="k">${t("mem.k.tags")}</span><span class="v">${(m.tags ?? []).map((tg) => `<span class="lt-tag default no-dot">${esc(tg)}</span>`).join(" ")}</span></div>` : ""}
      ${(m.sources ?? []).length ? `<div class="kv"><span class="k">${t("mem.k.sources")}</span><span class="v">${(m.sources ?? []).map((s) => sourceLink(s, m.scope)).join(" ")}</span></div>` : ""}
      <div class="kv"><span class="k">${t("mem.k.body")}</span><pre class="lt-pre">${esc(m.body)}</pre></div>
      <div class="actions-row">
        ${write ? `<button class="lt-btn primary sm" id="btn-edit">✎ ${t("mem.btn.edit")}</button>
        <button class="lt-btn sm" id="btn-pin">📌 ${m.pinned ? t("mem.btn.unpin") : t("mem.btn.pin")}</button>` : ""}
        ${m.status === "pending" && !applied && canDecide(m) ? `<button class="lt-btn primary sm" id="btn-approve">${t("mem.btn.approve")}</button>` : ""}
        ${m.status === "active" && canDecide(m) ? `<button class="lt-btn danger sm" id="btn-archive">${t("mem.btn.archive")}</button>` : ""}
        ${restorable && canDecide(m) ? `<button class="lt-btn primary sm" id="btn-restore">${t("mem.btn.restore")}</button>` : ""}
        ${decideOffered && !decide ? `<span class="text-body-3" data-role-note="decide">${t("mem.role.decide.note")}</span>` : ""}
        ${!write ? `<span class="text-body-3" data-role-note="write">${t("mem.role.write.note")}</span>` : ""}
      </div>
    </div>
  </div>
</div>
<div class="lt-card">
  <div class="lt-card-head"><span>${t("mem.versions.title", { n: esc(state.vers.length) })}</span></div>
  ${applied ? `<div class="lt-card-body" style="padding-bottom:0">${m.status === "pending" ? t("mem.versions.revived.note") : t("mem.versions.final.note")}</div>` : ""}
  <div class="lt-card-body p0">${vers.length
    ? `<div class="lt-tablewrap"><table class="lt-table">
      <thead><tr><th>${t("mem.versions.h.version")}</th><th>${t("mem.versions.h.at")}</th><th>${t("mem.versions.h.actor")}</th><th>${t("mem.versions.h.reason")}</th><th style="text-align:right">${t("mem.versions.h.op")}</th></tr></thead>
      <tbody>${vers.map((v) => `
        <tr>
          <td><code>v${v.version_no}</code></td>
          <td class="text-body-3" style="white-space:nowrap">${esc(fmtAt(v.at, "—"))}</td>
          <td class="text-body-3" title="${esc(v.actor)}">${esc(actorTitle(v.actor))}</td>
          <td class="text-body-3">${esc(v.reason ?? "—")}</td>
          <td style="text-align:right">
            <button class="lt-btn sm" data-diff="${v.version_no}">${t("mem.versions.diff")}</button>
            ${rollbackOffered(v, applied) && canDecide(m) ? `<button class="lt-btn sm danger-ghost" data-rb="${v.version_no}">${t("mem.versions.rollback")}</button>` : ""}
          </td>
        </tr>
        ${state.openDiff === v.version_no
          ? `<tr class="diff-row"><td colspan="5">${diffBlockHtml(v, vers, m)}</td></tr>`
          : ""}`).join("")}
      </tbody></table></div>`
    : `<div class="lt-empty">${t("mem.versions.empty")}</div>`}
  </div>
</div>`;

  const be = $("btn-edit"); // 无编辑权的行不出编辑按钮（见上面的角色位）
  if (be) be.onclick = openEdit;
  const bp = $("btn-pin");
  if (bp) {
    // 在途期间入口不接（禁用之外的一道守卫）：禁用失效——被强置可用——时的程序点击也不发第二个 PATCH
    let inflight = false;
    bp.onclick = async () => {
      if (inflight) return;
      inflight = true;
      const on = state.m.pinned;
      const restore = busy(bp);
      try {
        await guard(async () => {
          await api(`/api/memories/${encodeURIComponent(id)}`, {
            method: "PATCH",
            body: JSON.stringify({ pinned: !on }),
          });
          message(on ? t("mem.pin.done.off") : t("mem.pin.done.on"));
          await reload();
        });
      } finally {
        restore();
        inflight = false;
      }
    };
  }
  const ap = $("btn-approve"); if (ap) ap.onclick = () => setStatus("active", ap);
  const ar = $("btn-archive"); if (ar) ar.onclick = () => setStatus("archived", ar);
  const rs = $("btn-restore"); if (rs) rs.onclick = () => restore(rs);
  $("btn-back").onclick = () => { location.href = "/app/memories"; };
  for (const b of document.querySelectorAll("[data-diff]")) {
    b.onclick = () => {
      const vno = Number(b.dataset.diff);
      // 单开铁则：切行收旧行，再点同行收起
      state.openDiff = state.openDiff === vno ? null : vno;
      render();
    };
  }
  for (const b of document.querySelectorAll("[data-rb]")) {
    b.onclick = async () => {
      // 回滚摘要（R7-G）：目标版本快照 vs 当前的变化字段 + 增删量
      // （纯文本——confirmAction body 不吃 HTML）；快照缺失降级基础文案
      const vno = Number(b.dataset.rb);
      const tgt = snapOf(state.vers.find((x) => x.version_no === vno) ?? {});
      // 前置条件令牌与确认正文取自同一刻的页面数据
      const expected = latestVersion(sortedVersions());
      let body = t("mem.rb.body", { v: esc(b.dataset.rb) });
      if (tgt && state.m) {
        const parts = diffSummary(tgt, state.m).map((c) => `${FIELD_LABEL()[c.k]} ${c.n}`);
        if (parts.length) body = `${t("mem.rb.summary")}: ${parts.join("; ")}\n${body}`;
        // 回滚连同状态一起覆盖——目标快照的状态与当前不同就点明（提案行的批准 /
        // 归档不改内容，只看内容摘要会像是无变化）；带指针的行回到待审 = 重新是在途
        // 提案，追加备注
        if (tgt.status && tgt.status !== state.m.status) {
          body += `\n${t("mem.rb.status.change", statusVars(state.m.status, tgt.status))}`;
          if (state.m.proposal_kind && tgt.status === "pending") body += `\n${t("mem.restore.proposal.note")}`;
        }
      }
      if (!(await confirmAction({
        title: t("mem.rb.title"),
        body,
        danger: true, okText: t("mem.rb.ok"),
      }))) return;
      const restore = busy(b);
      await guard(async () => {
        if (!(await rollbackTo(b.dataset.rb, expected))) return;
        message(t("mem.rb.done", { v: esc(b.dataset.rb) }));
        await reload();
      });
      restore();
    };
  }
}

// RFC3339 → datetime-local 控件值（浏览器时区的 YYYY-MM-DDTHH:mm）：与新建弹框
// 同款换算的逆向。空值与认不出的串回空串（控件留空）。
const toLocalInput = (rfc3339) => {
  if (!rfc3339) return "";
  const d = new Date(rfc3339);
  if (Number.isNaN(d.getTime())) return "";
  const p = (n) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())}T${p(d.getHours())}:${p(d.getMinutes())}`;
};

function openEdit() {
  const m = state.m;
  modalForm({
    title: t("mem.edit.title"),
    fields: [
      { name: "title", label: t("mem.f.title"), value: m.title ?? "", placeholder: t("mem.ph.title") },
      { name: "type", label: t("mem.f.type"), type: "select", value: m.type,
        options: Object.entries(TYPE_NAME).map(([v, l]) => [v, l]) },
      // 到期时间与新建同款（datetime-local → toISOString 归一 UTC）；留空不带键 = 保留现值
      { name: "expires_at", label: t("mem.f.ttl"), html_type: "datetime-local", hint: t("mem.ph.ttl"), value: toLocalInput(m.expires_at) },
      { name: "tags", label: t("mem.f.tags"), value: (m.tags ?? []).join(",") },
      // 置信度是服务端判定值，编辑面不改（与新建面一致，不给手填）
      { name: "body", label: t("mem.f.body"), type: "textarea", value: m.body, required: true, rows: 8 },
    ],
    onSubmit: async (v, h) => {
      const body = {
        title: v.title.trim() || null,
        type: v.type,
        tags: v.tags.split(",").map((s) => s.trim()).filter(Boolean),
        body: v.body,
      };
      // 未改动的存量值省键（控件是分钟粒度，回填值与原值换算一致即视为没改）——不把存量值的秒毫秒静默截断；真改了才带 expires_at
      if (v.expires_at.trim() && toLocalInput(m.expires_at) !== v.expires_at) {
        const d = new Date(v.expires_at.trim());
        if (Number.isNaN(d.getTime())) {
          h.setFieldError("expires_at", t("mem.new.err.time", { f: t("mem.f.ttl") }));
          return;
        }
        body.expires_at = d.toISOString();
      }
      await api(`/api/memories/${encodeURIComponent(id)}`, {
        method: "PATCH",
        body: JSON.stringify(body),
      });
      message(t("mem.edit.done"));
      h.close();
      await reload();
    },
  });
}

// 版本链新在前（展示与终态判定共用）
const sortedVersions = () => [...state.vers].sort((a, b) => b.version_no - a.version_no);

// 头部提案标注：不带指针的行不出；链上有应用快照 = 终态标注「已应用」（归档的已应用行，
// 以及状态列回到待审的存量行——它不会再被批准，不出在途的「提案」与置顶标注）；在途 =
// 提案 tag + 目标置顶 tag；归档 = 终态标注（已应用 / 未应用，按版本链判）；其它状态
//（矛盾 / 启用）= 提案 tag——tooltip 说明它不会被应用
function proposalHeadTags(m, vers) {
  if (!m.proposal_kind) return "";
  if (proposalApplied(vers) === true) return proposalEndTag(m, true).trimEnd();
  if (isLiveProposal(m)) return (proposalTag(m) + targetPinnedTag(m)).trimEnd();
  if (m.status === "archived") return proposalEndTag(m, proposalApplied(vers)).trimEnd();
  return proposalTag(m).trimEnd();
}

// 归档的提案行是否已应用：版本链里有一条应用归档快照就是——看的是链上
// 有没有，不是最新一条（之后的置顶 / 编辑各落一条新快照，按最新一条判会
// 翻回「未应用」并重新给出恢复入口）；读的是 versions DTO 的结构化键
// proposal_applied（服务端按保留 reason 算，这里不认字面）；版本链为空
// （含取数失败降级）判不出 → null
function proposalApplied(vers) {
  if (!vers.length) return null;
  return vers.some((x) => x.proposal_applied === true);
}

// 归档行恢复的目标状态：新在前第一条快照状态在场且不是归档态的版本——它的状态就是归档前
// 一刻的状态，恢复后回到它（与服务端恢复转移的目标状态同一条快照）；没有这样的版本 → null
//（不出恢复入口；目标状态本身由服务端从版本链取，请求不带它）
function restoreVersion(vers) {
  return vers.find((x) => {
    const s = snapOf(x)?.status;
    return !!s && s !== "archived";
  }) ?? null;
}

// 状态名插值（受控文案；快照缺 status 时回落空串。正文统一由 confirmAction
// 转义——这里再转一次会显示成实体原文）
const statusVars = (from, to, v) => ({
  status: statusName(from),
  from: statusName(from),
  to: statusName(to),
  v,
});
const DREAM_ACTOR = "dream";

// 版本链的「回滚到此版」对哪些版本提供：已应用的提案行是终局——回到非归档态
// 的回滚不提供（会让它重新在途、同一次改写可再发生）；归档后的内容修改仍可回退
const rollbackOffered = (v, applied) => {
  const s = snapOf(v)?.status;
  return !(applied && s && s !== "archived");
};

// 链上最新快照号（页面已有的版本链上的最大 version_no）——回滚 / 恢复请求的前置条件：服务端
// 在行锁之后比对，确认期间这条行被改过则答 409、什么都不写。令牌不得晚于它所对照的那次
// 行读——reload 的取数次序（先版本链、后行）保证这一点
const latestVersion = (vers) => vers.reduce((mx, x) => Math.max(mx, x.version_no), 0);

// 发回滚：版本链的「回滚到此版」用它（归档行的「恢复」另走 restoreArchived），请求体带确认时
// 看到的链上最新快照号（expected 由调用方在算确认正文的地方取——令牌与确认框对照的是同一份
// 页面数据）。
// 409 = 这条记忆在确认期间被改过：提示并重读本行（入口与确认文案跟上），由用户重新
// 裁决；其它错误照常上错误横幅。回没滚成由返回值告诉调用方（409 之后不出「已回滚」）
async function rollbackTo(versionNo, expected) {
  // 令牌必须是调用方看到的那个非负整数：缺省进请求体是缺键、非数是 null——服务端都按
  // 「不带前置条件」放行，那是静默丢掉保护；宁可不发
  if (!Number.isInteger(expected) || expected < 0) {
    message(t("mem.rb.token.missing"), false);
    return false;
  }
  try {
    await api(`/api/memories/${encodeURIComponent(id)}/rollback/${versionNo}`, {
      method: "POST",
      body: JSON.stringify({ expected_latest_version: expected }),
    });
    return true;
  } catch (e) {
    if (e.status !== 409) throw e;
    message(t("mem.rb.stale"), false);
    await reload();
    return false;
  }
}

// 发恢复：归档行离开归档态的恢复转移——只翻状态位、不撤回归档后的编辑（版本链的
//「回滚到此版」另走 rollbackTo）；请求体恰 { expected_latest_version }（确认时看到的链上
// 最新快照号，不带任何内容字段——目标状态由服务端按同一条规则从版本链取）。
// 409 = 这条记忆在确认期间被改过：提示并重读本行，回 false（入口据此不出「已恢复」）；
// 其它错误照常上错误横幅
async function restoreArchived(expected) {
  // 令牌必须是调用方看到的那个非负整数：缺省进请求体是缺键、非数是 null——服务端都按
  //「不带前置条件」放行，那是静默丢掉保护；宁可不发
  if (!Number.isInteger(expected) || expected < 0) {
    message(t("mem.restore.token.missing"), false);
    return false;
  }
  try {
    await api(`/api/memories/${encodeURIComponent(id)}/restore`, {
      method: "POST",
      body: JSON.stringify({ expected_latest_version: expected }),
    });
    return true;
  } catch (e) {
    if (e.status !== 409) throw e;
    message(t("mem.restore.stale"), false);
    await reload();
    return false;
  }
}

// 归档行「恢复」：确认框写明恢复成哪种状态（归档前那一版的状态——与服务端的目标状态同一条
// 快照）、归档后的修改保持原样、归档原因（未应用的提案行另点明恢复后重新待审；dream 归档的
// 行警示会被重判——恢复不撤置顶，直接提示置顶），确认后发恢复转移端点（restoreArchived）；
// 不回到某一版、不列撤回
async function restore(btn) {
  const m = state.m;
  const v = restoreVersion(sortedVersions());
  if (!v) return;
  // 前置条件令牌与确认正文取自同一刻的页面数据
  const expected = latestVersion(sortedVersions());
  const snap = snapOf(v);
  const lines = [t("mem.restore.body", statusVars(snap?.status))];
  // 归档操作的留痕就是目标快照自己的 reason / actor：dream 归档的行没有翻案
  // 记忆（置顶是唯一豁免）——恢复后下一轮提炼可能再次归档
  if (v.reason) lines.push(t("mem.restore.archived.by", { reason: v.reason }));
  if (v.actor === DREAM_ACTOR) lines.push(t("mem.restore.dream.note"));
  if (m.proposal_kind) lines.push(t("mem.restore.proposal.note"));
  const conf = {
    title: t("mem.restore.title"),
    body: lines.join("\n"),
    okText: t("mem.btn.restore"),
  };
  if (!(await confirmAction(conf))) return;
  const done = busy(btn);
  await guard(async () => {
    if (!(await restoreArchived(expected))) return;
    message(t("mem.restore.done"));
    await reload();
  });
  done();
}

async function setStatus(status, btn) {
  const conf = {
    active: {
      title: status === "archived" ? t("mem.st.disable.title") : t("mem.st.approve.title"),
      body: status === "archived" ? t("mem.st.to.archived") : t("mem.st.to.active"),
      okText: t("common.ok"),
    },
    archived: { title: t("mem.st.disable.title"), body: t("mem.st.archived.body"), danger: true, okText: t("mem.ok.disable") },
  }[status] ?? { title: t("mem.st.fallback.title"), body: t("mem.st.fallback.body", { status: esc(statusName(status)) }), okText: t("common.ok") };
  // 被点的按钮在弹框前的读期间（批准在途提案的重取）与确认后的 POST 期间进 busy——不让第二次点击
  // 发生；让位判定仍在 proposalApproval 里。让位 / 读不到 / 过期 / 用户取消 / POST 落定各条路径都在 finally 恢复
  const restore = btn ? busy(btn) : null;
  try {
    // 在途提案行批准 = 改写 / 下线目标行：走共享的知情确认（审核页同一份）——
    // 正文点明目标与置顶态、目标置顶转 danger（置顶行上的提案不自动应用——
    // 人工裁决）、前置条件键带上确认框据以渲染的置顶态（键缺席按未置顶——
    // 目标实为置顶则 409，重读后下一次确认必带 danger）；弹框前重取与让位
    // 守卫都在 proposalApproval 里。提案内容版本的令牌取自页面上的版本链——
    // 点击时看到的那一份（重取只回填置顶位、不刷新版本链）：页面加载之后提案
    // 正文被改过则令牌过期，服务端 409、页面重读
    let expected = {};
    if (status === "active" && isLiveProposal(state.m)) {
      // 版本链读不到：令牌无从取——不开框、不发请求，提示刷新（审核页同一句）；重读成功后照常
      if (state.versFailed) {
        message(t("rev.st.token.fail"), false);
        return;
      }
      const seq = ++approveSeq;
      const proposalVersion = latestVersion(sortedVersions());
      const a = await proposalApproval({
        id, m: state.m, version: proposalVersion,
        // 重取期间让位：期间已有弹框开着（另点了回滚 / 编辑等入口），或本次点击
        // 已被更新的一次点击取代（响应错峰时取消后会复开）
        stale: () => seq !== approveSeq || !!document.querySelector("dialog[open]"),
      });
      if (!a) return;
      state.m.proposal_target_pinned = a.pinned;
      conf.body = a.body;
      conf.danger = a.danger;
      conf.okText = a.okText;
      expected = a.expected;
    }
    if (!(await confirmAction(conf))) return;
    await guard(async () => {
      try {
        await api(`/api/memories/${encodeURIComponent(id)}/status`, {
          method: "POST", body: JSON.stringify({ status, ...expected }),
        });
      } catch (e) {
        // 409 = 目标置顶态或提案内容与确认时看到的不符：提示并重读本行（tag、
        // 正文与下一次确认文案跟上），由用户重新裁决；其余错误照常上错误横幅
        if (e.status !== 409) throw e;
        message(t("mem.st.stale"), false);
        await reload();
        return;
      }
      message(status === "active" ? t("mem.st.done.active") : t("mem.st.done.archived"));
      await reload();
    });
  } finally {
    restore?.();
    // 关框时按钮还在 busy（不可聚焦）——浏览器把焦点落到了 body 上：按钮还在页面上、
    // 没有别的框开着就把焦点还给它
    if (btn?.isConnected && !document.querySelector("dialog[open]")) btn.focus();
  }
}

reload();
refetchOnReturn(reload); // 回到本页（bfcache 恢复 / 切回标签页 / 网络恢复）时重验：走后台——没成功加载过的页面照首载分支重跑，见 common.js
