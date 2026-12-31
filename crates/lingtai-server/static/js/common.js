// 灵台静态前端 · 页面公共层（AntD 交互原语 + 主题 + Layout 注入）
// 每页 html 只写 <main> 结构与页面 js；Sider/Header 由 init() 注入。
import { api, esc, setFaceProbe, toLogin } from "./api.js";
import { t, lang, setLang, initI18n } from "./i18n.js";
import { installPalette } from "./command-palette.js";
import { multiFieldHtml, multiValue, wireMulti } from "./pick.js";
import { loadScopeNames, rememberUsers } from "./scope.js";

const $ = (id) => document.getElementById(id);

/* ---------- 主题三态（跟随系统/浅/深，localStorage 记忆） ---------- */

const THEME_KEY = "lt-theme";
const prefMq = matchMedia("(prefers-color-scheme: dark)");

export function applyTheme(mode) {
  const dark = mode === "dark" || (mode === "auto" && prefMq.matches);
  document.documentElement.dataset.bsTheme = dark ? "dark" : "light";
  const btn = $("btn-theme");
  if (btn) {
    btn.textContent = mode === "auto" ? t("common.theme.auto") : mode === "light" ? t("common.theme.light") : t("common.theme.dark");
  }
}

function cycleTheme() {
  let mode = localStorage.getItem(THEME_KEY) ?? "auto";
  mode = mode === "auto" ? "light" : mode === "light" ? "dark" : "auto";
  localStorage.setItem(THEME_KEY, mode);
  applyTheme(mode);
}

/* ---------- AntD 交互原语 ---------- */

// 提示条宿主该挂的父节点：有模态开着就是它——经 showModal() 打开的 <dialog> 在 top layer，挂在 body 下的提示条被压在遮罩之下、
// 还被压暗；没有模态就是 body
const messageHostParent = () => document.querySelector("dialog[open]") ?? document.body;
// 把已有提示条的宿主挪到 parent 之下（缺省 = 该挂的父节点）；还没有宿主（没出过提示）什么都不做。模态打开之后（openModal、命令面板）
// 传那个 dialog；dialog 关掉时由下面捕获阶段的 close 监听挪回——close 不冒泡；关着的 dialog 是 display:none，不挪回提示条会随模态消失
export const placeMessageHost = (parent = messageHostParent()) => {
  const host = $("lt-message");
  if (host && host.parentElement !== parent) parent.appendChild(host);
  return host;
};
document.addEventListener("close", (e) => { if (e.target instanceof HTMLDialogElement) placeMessageHost(); }, true);

export function message(msg, ok = true) {
  let host = placeMessageHost(); // 已有的宿主不在该挂的父节点下（上一次出提示之后开了模态）就挪过去
  if (!host) {
    host = document.createElement("div");
    host.id = "lt-message";
    host.className = "lt-message";
    messageHostParent().appendChild(host);
  }
  const el = document.createElement("div");
  el.className = `item ${ok ? "ok" : "err"}`;
  el.innerHTML = `<span class="dot"></span><span>${esc(msg)}</span>`;
  host.appendChild(el);
  setTimeout(() => { el.style.opacity = "0"; el.style.transition = "opacity .3s"; }, 2400);
  setTimeout(() => el.remove(), 2800);
}

export function confirmAction({ title, body, danger = false, okText = t("common.ok") }) {
  return new Promise((resolve) => {
    const dlg = modalShell({
      id: "lt-confirm",
      size: "confirm",
      maskClose: true,
      headIcon: danger ? "!" : "?",
      title,
      body: `<p class="lt-confirm-text">${esc(body)}</p>`,
      foot: `<button class="lt-btn" data-cancel>${t("common.cancel")}</button>
        <button class="lt-btn ${danger ? "danger" : "primary"}" data-ok>${esc(okText)}</button>`,
    });
    dlg.querySelector("[data-icon]")?.classList.toggle("danger", danger);
    const onClose = () => { dlg.removeEventListener("close", onClose); resolve(dlg.returnValue === "ok"); };
    dlg.querySelector("[data-ok]").onclick = () => { dlg.returnValue = "ok"; dlg.close(); };
    dlg.querySelector("[data-cancel]").onclick = () => dlg.close();
    dlg.addEventListener("close", onClose);
    openModal(dlg, dlg.querySelector("[data-ok]")); // 确认键默认聚焦（AntD 同款）——Enter 即确认
  });
}

// 在途提案行（详情页与审核页共用）：pending 且带提案指针——只有它转启用才
// 应用提案。提案类型：deprecate 下线目标行，其余（edit）改写目标行。
export const isLiveProposal = (m) => m?.status === "pending" && !!m.proposal_kind && !!m.proposal_target;
const proposalTip = (m, id) => m?.proposal_kind === "deprecate"
  ? t("rev.proposal.deprecate.tip", { id }) : t("rev.proposal.edit.tip", { id });

// 提案 / 置顶标注 tag（审核面与详情页共用；m = MemoryDto 同形）：提案行
// 「⚠ 提案」、行自身置顶「置顶行」、提案行且目标置顶「目标已置顶」（置顶
// 行上的提案不自动应用、恒留人审）。尾随空格供标题格拼接。提案 tag 的
// tooltip 按状态取：在途是将来时「批准将改写 / 下线目标」；其它状态上的提案
// 行不会被应用——将来时对它不成立。
export const proposalTag = (m) => m.proposal_kind
  ? `<span class="lt-tag gold" title="${esc(isLiveProposal(m)
    ? proposalTip(m, m.proposal_target?.slice(0, 8) ?? "?") : t("rev.proposal.dormant.tip"))}">⚠ ${t("rev.proposal.tag")}</span> `
  : "";
// 提案行的终态标注（带提案指针的归档行；applied 由详情页按版本链判）：true
// 「已应用」——终局，撤销去处是目标行的版本链；false「未应用」——可恢复；
// null 判不出（版本链为空）不出标注
export const proposalEndTag = (m, applied) => {
  if (applied == null) return "";
  const id = m?.proposal_target?.slice(0, 8) ?? "?";
  if (!applied) {
    return `<span class="lt-tag default" title="${esc(t("rev.proposal.unapplied.tip"))}">${t("rev.proposal.unapplied.tag")}</span> `;
  }
  const tip = m?.proposal_kind === "deprecate"
    ? t("rev.proposal.applied.deprecate.tip", { id }) : t("rev.proposal.applied.edit.tip", { id });
  return `<span class="lt-tag green" title="${esc(tip)}">${t("rev.proposal.applied.tag")}</span> `;
};
export const pinnedTag = (m) => m.pinned
  ? `<span class="lt-tag gold" title="${esc(t("rev.pinned.tip"))}">📌 ${t("rev.pinned.tag")}</span> `
  : "";
export const targetPinnedTag = (m) => m.proposal_kind && m.proposal_target_pinned === true
  ? `<span class="lt-tag gold" title="${esc(t("rev.pinned.target.tip", { id: m.proposal_target?.slice(0, 8) ?? "?" }))}">📌 ${t("rev.pinned.target.tag")}</span> `
  : "";

/* 角色位：服务端按请求者对该行 scope 算好随行下发（行 DTO 的 viewer_role：reader / writer / admin），前端不复制
   角色判定。canDecide = 裁决类动作（批准 / 禁用 / 恢复 / 回滚）要 admin；canWrite = 编辑 / 置顶要 writer 以上。键缺席
   （旧服务端、as-of 读、MCP 面的行）= 不判、放行显示，与键出现之前一致；不可见的行不出现在读面上。 */
export const canDecide = (m) => m?.viewer_role == null || m.viewer_role === "admin";
export const canWrite = (m) => m?.viewer_role == null || ["writer", "admin"].includes(m.viewer_role);

/* 批准在途提案的知情确认（详情页与审核页共用）：弹框前重取本行——置顶位随
   本行回填、不触目标行 recency（重取失败沿用加载时的值）；这次重取是看一眼的静默读
   （?quiet=true，应答与缺省读同形、不刷本行 last_accessed_at——它不是一次访问）；正文点明目标与
   置顶态，目标置顶转 danger（置顶行上的提案不自动应用——人工裁决）。回
   { expected, pinned, body, danger, okText }：expected = 请求体要带的前置条件
   键。stale() 为真（重取期间已有弹框开着，或本次点击已被更新的一次取代）
   → 回 null，调用方直接作废：确认框是单实例，叠着开会让一次确认推动多份动作。
   这份快照与文案在重取之后的同一段同步代码里定下来——确认期间的任何重读
   都改不了请求体，用户看到的与声明的一致。
   提案内容版本的令牌（expected_proposal_version）：批准的就是审核时看到的那份内容——
   详情页有版本链，调用方经 version 传页面上的链上最新快照号（取自审核时看到的页面
   数据）；审核页的行 DTO 没有版本号，不传 version 时这里读一次版本链（静默读、不触
   recency），先读链、后重取本行：两次读之间落进的一次写只会让令牌过期（409 → 重读），
   凑不出「旧行 + 新令牌」。链读不到 → 回 { failed: true }：调用方不批准——不带令牌发
   出去等于静默丢掉保护。
   fromList（审核页形态）：m 是列表加载时的行、令牌是点击时读的——列表加载到点击之间
   提案被改过只有重取本行能发现：重取不到 → { failed: true }，重取到的行与 m 的内容
   字段不同 → { changed: true }（审核人看到的已过期），调用方都不批准。详情页不传：
   它的令牌锚在页面加载上，服务端对页面加载之后的改动答 409。 */
export async function proposalApproval({ id, m, stale, version, fromList = false }) {
  let latest = version;
  if (latest === undefined) {
    const vers = await api(`/api/memories/${encodeURIComponent(id)}/versions`).catch(() => null);
    if (stale()) return null;
    if (!Array.isArray(vers)) return { failed: true };
    latest = latestVersionOf(vers);
  }
  const now = await api(`/api/memories/${encodeURIComponent(id)}?quiet=true`).catch(() => null);
  if (stale()) return null;
  if (fromList) {
    if (!now) return { failed: true };
    if (!sameRowSeen(now, m)) return { changed: true };
  }
  const target = m.proposal_target;
  const pinned = now?.proposal_target_pinned !== undefined
    ? now.proposal_target_pinned === true : m.proposal_target_pinned === true;
  const body = proposalTip(m, target);
  return {
    expected: { expected_target_pinned: pinned, expected_proposal_version: latest },
    pinned,
    body: pinned ? `${body}\n${t("rev.pinned.target.tip", { id: target })}` : body,
    danger: pinned,
    okText: t("rev.st.approve.ok"),
  };
}

/* 一条版本链（versions DTO 数组）上的最新快照号：空链是 0。批准的令牌与详情页回滚的
   令牌同口径。 */
export const latestVersionOf = (vers) => vers.reduce((mx, x) => Math.max(mx, x.version_no), 0);

/* 两份行 DTO 是不是「审核时看到的同一份」：内容字段 + modified_at（每一次写都刷新它）
   逐键相等才算；任一缺失不算。批准面的比对用（列表行 vs 弹框前重取的本行）。 */
const SEEN_KEYS = ["type", "scope", "title", "body", "confidence", "status", "modified_at", "pinned"];
export const sameRowSeen = (a, b) => !!a && !!b
  && SEEN_KEYS.every((k) => a[k] === b[k]) && JSON.stringify(a.tags ?? []) === JSON.stringify(b.tags ?? []);

/* 有上限的并行映射：同时最多 limit 个 fn 在跑，结果按 items 的次序回；fn 抛出的第一个
   错在全部落地后照抛（已起的照跑完）。批量前的逐条读取用——上百条同时打出去会把浏览器
   的连接池与服务的池都占满。 */
export async function mapLimited(items, limit, fn) {
  const out = new Array(items.length);
  let next = 0;
  let firstErr;
  const worker = async () => {
    while (next < items.length) {
      const i = next++;
      try { out[i] = await fn(items[i], i); } catch (e) { firstErr ??= e; }
    }
  };
  await Promise.all(Array.from({ length: Math.min(limit, items.length) }, worker));
  if (firstErr) throw firstErr;
  return out;
}

/* 加载失败的空态：没有错误对象（URL 没带定位参数、或读成功却没有行）与读答 404 →「未找到」，那一句由页面用静态键引用
   传入（键集守卫只认静态引用）；403 →「无权查看」；其它失败（5xx / 网络失败 / 超时）→「加载失败」带「重试」按钮——
   点击重入当前这一次的加载（接线在加载助手 load 的失败出口），「未找到」与「无权查看」重试也不会变、不带。原因在顶部
   横幅里，空态不重复它。正在跳登录的 401（错上带 redirecting）在加载助手 load 里早退（画面不动、直接跳登录），到不了
   这里；信任态的「无身份」没有这个标记，照常落「加载失败」。列表页不传「未找到」——列表端点答 404 是路由错，同说「加载失败」 */
export const emptyState = (err, notFound = t("common.loadfail")) =>
  `<div class="lt-empty">${(!err || err.status === 404) ? notFound
    : err.status === 403 ? t("common.noperm") : `${t("common.loadfail")}<div class="cta"><button class="lt-btn" type="button" data-lt-retry>${t("common.retry")}</button></div>`}</div>`;
/* 页面主体的加载三态：加载中 → 骨架；首次加载失败（成功加载过之前，没有可留的旧内容）→ 失败空态；其余回 null、页面自己
   画内容。重取失败时 loadError 照样记着——旧内容留屏、原因在横幅里，不出空态 */
export const loadView = (state, skeleton) => {
  if (state.loading) return skeleton;
  if (state.loadError && !state.loaded) return emptyState(state.loadError);
  return null;
};
// 回到本页的三个触发面——bfcache 恢复（带 persisted 的 pageshow）、切回本页（visibilitychange 到 visible）、网络恢复
// （online，且页面可见）：都让页面把自己的加载重跑一遍——加载过的页面那一次走后台（见 load；数据没变不重画，数据变了而有未提交的
// 输入也不重画、出一句提示），没加载过的照首载
// 分支。恢复出来的是离开前的那一帧——数据可能已旧，读答 401 去登录页的那一次加载停在跳转之前，所以必验；另两个带 soft 票，由 load 按
// 陈旧度、草稿与在途情况放行。这份登记起的重验在途时后到的触发算同一次（真实恢复时 visibilitychange 先于 pageshow 到）；在途的
// 那次失败了也不补跑被忽略的那一次，等下一次触发。一份文档只登记一次。加载之前发一张票，紧随其后的第一次加载取票即清；加载
// 函数没走到 load 的（检索页没有查询词、个人设置页自助面关闭或会话已失效）在它落定之后收票——票不漏到之后的某一次加载上。
// 实参 { background: true } 给要在 load 之前动界面态的页面读，不在意的页面不用接
let restoreTicket = null;
export const refetchOnReturn = (reload) => {
  let active = null; // 这份登记起的重验在途：它那张票
  const attempt = (isSoft) => {
    if (active) return;
    const ticket = (restoreTicket = isSoft ? { soft: true } : {});
    active = ticket;
    Promise.resolve()
      .then(() => reload({ background: true }))
      .finally(() => {
        if (restoreTicket === ticket) restoreTicket = null;
        if (active === ticket) active = null;
      });
  };
  const soft = () => attempt(true);
  addEventListener("pageshow", (e) => { if (e.persisted) attempt(false); });
  document.addEventListener("visibilitychange", () => { if (document.visibilityState === "visible") soft(); });
  addEventListener("online", () => { if (document.visibilityState === "visible") soft(); });
};
/* 错误横幅：写文案并显示——加载助手 load 与动作包装 guard 共用 */
export const banner = (msg) => {
  const el = $("lt-alert");
  el.querySelector("[data-text]").textContent = msg;
  el.style.display = "flex";
};
// 上一次落地的返回值（按 state 记，规范化文本）：后台重验拿它判「数据没变」
const landed = new WeakMap();
// 上一次落地的时刻（按 state 记，「没变」的那一次也算）——soft 票的陈旧度看它；没落地过的算陈旧。失败不记：失败不让数据
// 变新，紧接着的切回 / 网络恢复照常再试（合盖睡醒：切回那一次常在网络恢复之前失败，网络恢复那一次要补得上）
const landedAt = new WeakMap();
// 上一次出「有未提交的输入，已暂停自动刷新」提示的时刻（按 state 记）：后台重验因草稿让路时，同一页连续触发只出一条
const heldAt = new WeakMap();
// 同一页两条「已暂停自动刷新」提示之间的最短间隔——提示自己不到 3 秒就自撤，切回与网络恢复常成对到
const HELD_NOTICE_MS = 10000;
// 在途的加载次数（按 state 记，取数在途才算）——soft 票不顶掉在途的那一次
const inflight = new WeakMap();
// 落地多久算陈旧：切回本页 / 网络恢复只在这之后重验（bfcache 恢复不看）
const STALE_MS = 5000;
// 页面主体里用户改过的表单控件：落地会重画页面主体、连它们的内容一起丢——soft 票遇到还连在文档里的就让路，后台重验取回的
// 数据变了时也让路（见 load）。只认用户的事件（isTrusted；页面代码自己派发的不算）；模态框挂在 body 下、不在页面主体里，不算。
// 被重画换掉的控件钉着旧的页面主体子树，每来一个事件、每次判草稿都先把它们清掉
const drafts = new Set();
const dropGone = () => {
  for (const el of drafts) if (!el.isConnected) drafts.delete(el);
};
const noteEdit = (e) => {
  dropGone();
  if (e.isTrusted && e.target instanceof Element && e.target.closest("#page-body")) drafts.add(e.target);
};
document.addEventListener("input", noteEdit);
document.addEventListener("change", noteEdit);
const hasDraft = () => {
  dropGone();
  return drafts.size > 0;
};
// 页面取数：首次加载画骨架，重取（成功加载过之后）留着旧行到新数据来——页面主体盖一层轻遮罩与转圈、置 inert
// （遮罩挡指针；inert 让页面主体里的控件聚焦不了、点不到、读屏读不到——页面级的键盘流〔审核页的 j / k、命令面板〕
// 不受影响；侧栏、顶栏与横幅在页面主体之外，重取期间照常可用）。
// fn 返回的对象只在这一次仍是最近一次加载时才并入 state：连点起的两次重读里先起的那次，连同它的
// 错误一起丢弃——fn 要这份保护就把结果返回出来，别直接写 state；返回值须 JSON 兼容（判没变拿它的 JSON 文本比——
// 带循环引用或 BigInt 的返回值序列化会抛，按加载失败落地）。起新加载时中止被顶掉的那次的读：fn 接加载助手给的
// signal、透传给它这次发出的读（键变了就中止旧查询——React Query / SWR 的做法），它的拒绝按序号丢弃。fn 抛出时记下错误、复位并重渲染
// （没有行出空态，有旧行留着旧行，原因在横幅里）；正在跳登录的 401（错上带 redirecting）：画面与横幅都不动——信任态的「无身份」
// 没有这个标记，照常按失败落地。回这次加载的结果：true 落地并
// 重画；"same" 后台重验落地而返回值与上一次落地逐字相同、没重画；"held" 后台重验取回的数据变了而页面主体里有未提交的输入——
// 不并入、不重画、不记这次落地（下一次恢复 / 切回仍判「变了」再试），只出一句提示；false 没落地（soft 票没放行 / 过期完成 / 正在跳登录 / 失败）。
// 回到本页的另两个触发面（切回标签页 / 网络恢复）带 soft 票：入口按陈旧度（距上一次落地满 STALE_MS；失败不算落地）、草稿与
// 在途情况放行，没放行回 false、什么都不做
export const load = async (state, render, fn) => {
  const ticket = restoreTicket;
  // 后台重验 = 带票的那一次（取票即清：bfcache 恢复，或放行的 soft 票）且已成功加载过：不盖遮罩、不置 inert、入口不渲染；
  // 正在跳登录的早退留下的首载那一帧不算（loaded 还是假，照旧走首载分支）
  const background = restoreTicket !== null && state.loaded === true;
  restoreTicket = null;
  // soft 票（切回本页 / 网络恢复）：数据够旧、页面主体里没有用户的草稿、没有别的加载在途（在途的那次会带着新数据落定）才重验
  if (ticket?.soft && !((inflight.get(state) ?? 0) === 0 && !hasDraft() && Date.now() - (landedAt.get(state) ?? 0) >= STALE_MS)) return false;
  const seq = (state.loadSeq = (state.loadSeq ?? 0) + 1);
  // 被顶掉的旧读：客户端中止（soft 票没放行的早退在上面，不碰在途的那次）
  state.loadAbort?.abort();
  const ctrl = new AbortController();
  state.loadAbort = ctrl;
  const body = $("page-body");
  // 正在跳登录的早退留下的重取那一帧带着遮罩与 inert 进 bfcache——后台入口把它们撤掉
  if (background) {
    body.classList.remove("lt-refetch");
    body.removeAttribute("aria-busy");
    body.inert = false;
  } else if (state.loaded) {
    body.classList.add("lt-refetch");
    body.setAttribute("aria-busy", "true");
    body.inert = true;
  } else {
    state.loading = true;
  }
  $("lt-alert").style.display = "none";
  if (!background) render();
  const settle = () => {
    body.classList.remove("lt-refetch");
    body.removeAttribute("aria-busy");
    body.inert = false;
    state.loading = false;
    render();
  };
  // 失败出口：取数抛错与序列化抛错共用——记下错误、复位重渲染并接「重试」，原因进横幅。正在跳登录
  // （错上带 redirecting——api() 的 401 分流已置跳转）与过期的失败不落地：不记错误、不渲染、不出横幅
  const failOut = (e) => {
    if (e.redirecting || seq !== state.loadSeq) return false;
    state.loadError = e;
    if (!background) {
      settle(); // 后台重验失败：画面不动，原因进横幅
      // 失败空态的「重试」：重入这一次的加载（同一 render 与取数回调）——首载失败的页面由此自愈
      $("page-body").querySelector("[data-lt-retry]")?.addEventListener("click", () => { load(state, render, fn); }, { once: true });
    }
    banner(e.message);
    return false;
  };
  let result;
  inflight.set(state, (inflight.get(state) ?? 0) + 1);
  try {
    result = await fn(ctrl.signal);
  } catch (e) {
    return failOut(e);
  } finally {
    inflight.set(state, inflight.get(state) - 1);
  }
  if (seq !== state.loadSeq) return false;
  let raw;
  try {
    raw = JSON.stringify(result ?? {});
  } catch (e) {
    // 序列化失败（循环引用 / BigInt）走同一失败出口：不并入 state、原因进横幅
    return failOut(e);
  }
  const same = background && raw === landed.get(state);
  // 数据变了而页面主体里有未提交的输入：不并入、不重画、不记这次落地（下一次恢复 / 切回仍判「变了」再试），只出一句提示
  // （同一页 HELD_NOTICE_MS 内只出一条）——整块重画会把没提交的输入丢掉。只认后台重验：前台加载（用户自己发起的重取）照旧重画，
  // 检索页的查询框本身就是草稿控件。读返回值的页面只认 true / "same"，"held" 落到它们既有的「没落地」分支
  if (background && !same && hasDraft()) {
    if (Date.now() - (heldAt.get(state) ?? 0) >= HELD_NOTICE_MS) {
      heldAt.set(state, Date.now());
      message(t("common.load.held"));
    }
    return "held";
  }
  landedAt.set(state, Date.now());
  landed.set(state, raw);
  if (same) return "same"; // 没变：state 与 DOM 一点不动
  Object.assign(state, result ?? {});
  state.loadError = null;
  state.loaded = true;
  settle();
  return true;
};

export function busy(btn) {
  const prev = btn.innerHTML;
  btn.disabled = true;
  btn.innerHTML = `<span class="spin"></span>${t("common.busy")}`;
  return () => { btn.disabled = false; btn.innerHTML = prev; };
}

/* 密钥一次可见模态（用户令牌 / 订阅签名密钥共用）：明文仅此一次展示 */
export function showSecret(title, secret) {
  const dlg = modalShell({
    id: "lt-secret",
    maskClose: true,
    title,
    body: `<p class="text-body-3" style="margin:0 0 10px">${t("common.secret.once")}</p>
      <div style="display:flex;gap:8px;align-items:center">
        <code data-secret style="flex:1; word-break:break-all; padding:8px 10px;
          background:var(--ant-bg-spotlight); border-radius:6px"></code>
        <button class="lt-btn sm" id="secret-copy">${t("common.secret.copy")}</button>
      </div>`,
    foot: `<button class="lt-btn primary" id="secret-done" data-close>${t("common.close")}</button>`,
  });
  dlg.querySelector("[data-secret]").textContent = secret;
  dlg.querySelector("#secret-copy").onclick = async () => {
    try { await navigator.clipboard.writeText(secret); message(t("common.copied")); }
    catch { message(t("common.copy.fail"), false); }
  };
  openModal(dlg, dlg.querySelector("#secret-done"));
}

/* ---------- 模态壳（AntD Modal 标准形态） ---------- */
/* 表单 / 确认 / 密钥三类模态共用一套壳：标题左上 + 关闭按钮右上 + 内容区
   + 底栏右对齐。同一 id 复用同一个 <dialog>，内容每次重建。
   maskClose：点遮罩是否关闭——确认 / 密钥开，表单关（未保存的输入不该
   被误触丢掉）；关闭按钮与 Esc 恒可关。 */
function modalShell({ id, title, body, foot, size = "default", maskClose = false, headIcon = null }) {
  let dlg = $(id);
  if (!dlg) {
    dlg = document.createElement("dialog");
    dlg.id = id;
    dlg.className = "lt-modal";
    document.body.appendChild(dlg);
    // 遮罩点击：事件目标是 <dialog> 自身（内容区 padding 为 0）
    dlg.addEventListener("click", (ev) => {
      if (ev.target === dlg && dlg.__ltMaskClose) dlg.close();
    });
    dlg.addEventListener("click", (ev) => {
      if (ev.target.closest("[data-close]")) dlg.close();
    });
  }
  dlg.__ltMaskClose = maskClose;
  dlg.dataset.size = size;
  dlg.innerHTML = `
    <div class="lt-modal-head">${headIcon ? `<span class="icon" data-icon></span>` : ""}
      <span class="lt-modal-title" data-title></span>
      <button type="button" class="lt-modal-close" data-close aria-label="${t("common.close")}">✕</button></div>
    <div class="lt-modal-body" data-body></div>
    ${foot ? `<div class="lt-modal-foot">${foot}</div>` : ""}`;
  dlg.querySelector("[data-title]").textContent = title;
  if (headIcon) dlg.querySelector("[data-icon]").textContent = headIcon;
  const bodyEl = dlg.querySelector("[data-body]");
  if (typeof body === "string") bodyEl.innerHTML = body;
  else { bodyEl.remove(); dlg.querySelector(".lt-modal-head").after(body); }
  return dlg;
}

/* 打开模态：重置 returnValue——关闭方式只认本次点击，否则上一次的
   「确定」会残留，之后按 Esc 关闭也会被判成确认。 */
function openModal(dlg, focusEl) {
  dlg.returnValue = "";
  dlg.showModal();
  placeMessageHost(dlg); // 已有提示条的宿主挪进模态（挂在 body 下会被遮罩压暗）
  (focusEl ?? dlg.querySelector(".lt-modal-close"))?.focus();
}

/* ---------- 通用表单模态：fields 声明式渲染，onSubmit(values, h) ---------- */
/* h = { close(), setError(msg|null), setFieldError(name, msg|null) }；
   type: text|select|textarea|checkbox|multiselect（text 分支可选 html_type
   透传 input type 属性）。校验归页内：必填 / 自定义 validate 出字段下行内
   红字（AntD 形态），不落跟随浏览器 UI 语言的系统气泡；onSubmit 抛出的
   错误带 field 的落对应字段下，其余落表单级横幅。note = 表单顶部的
   说明条（如「置信度由系统判定」这类填写须知）。
   字段项：name label type value placeholder required hint disabled
   options[[value,label]] invalid html_type rows half validate(v, values)
   addon_before（前置定冠）；multiselect 另支持 placeholder / groups */
export function modalForm({ title, fields = [], okText = t("common.save"), onSubmit, note = "" }) {
  const form = document.createElement("form");
  form.id = "modal-form";
  form.className = "lt-modal-body lt-modal-form";
  form.noValidate = true;
  form.innerHTML = `${note ? `<div class="lt-form-note" data-note>${esc(note)}</div>` : ""}
    <div class="lt-modal-grid">${fields.map((f) => fieldHtml(f)).join("")}</div>
    <div class="lt-alert" data-err style="display:none"><span>⚠</span><span data-text></span></div>`;
  for (const f of fields.filter((x) => x.type === "multiselect")) {
    wireMulti(form.querySelector(`[data-multi="${CSS.escape(f.name)}"]`), {
      options: f.options ?? [], groups: f.groups ?? [], value: f.value ?? [],
    });
  }
  const dlg = modalShell({
    id: "lt-modal-form",
    title,
    body: form,
    foot: `<button class="lt-btn" id="modal-cancel" data-close>${t("common.close")}</button>
      <button class="lt-btn primary" id="modal-ok" type="submit" form="modal-form">${esc(okText)}</button>`,
  });
  const okBtn = $("modal-ok");
  const errBox = dlg.querySelector("[data-err]");
  const setFieldError = (name, msg) => {
    const box = form.querySelector(`[data-field="${CSS.escape(name)}"]`);
    if (!box) return;
    box.classList.toggle("has-error", !!msg);
    const el = box.querySelector(".lt-field-error");
    el.textContent = msg ?? "";
    el.style.display = msg ? "" : "none";
  };
  const h = {
    close: () => dlg.close(),
    setError: (msg) => {
      errBox.querySelector("[data-text]").textContent = msg ?? "";
      errBox.style.display = msg ? "flex" : "none";
    },
    setFieldError,
  };
  // 出过错后一输入即清该字段的错（AntD validateTrigger 同款）
  const clearFieldError = (ev) => {
    const box = ev.target.closest("[data-field]");
    if (box?.classList.contains("has-error")) setFieldError(box.dataset.field, null);
  };
  form.addEventListener("input", clearFieldError);
  form.addEventListener("change", clearFieldError);
  form.onsubmit = async (ev) => {
    ev.preventDefault();
    const values = {};
    for (const f of fields) {
      if (f.type === "multiselect") values[f.name] = multiValue(form, f.name);
      else values[f.name] = f.type === "checkbox" ? form.elements[f.name].checked : form.elements[f.name].value;
    }
    const bad = validate(fields, values, form);
    if (bad.length) {
      for (const b of bad) setFieldError(b.name, b.msg);
      form.elements[bad[0].name]?.focus();
      return;
    }
    okBtn.disabled = true;
    okBtn.innerHTML = `<span class="spin"></span>${t("common.submitting")}`;
    h.setError(null);
    try {
      await onSubmit(values, h);
    } catch (e) {
      const label = fields.find((f) => f.name === e.field)?.label;
      if (label) {
        setFieldError(e.field, e.code === "conflict" ? fieldTaken(label) : e.message);
        form.elements[e.field]?.focus();
      } else if (e.code === "conflict") {
        h.setError(t("common.form.conflict", { msg: e.message }));
      } else {
        h.setError(e.message);
      }
    }
    okBtn.disabled = false;
    okBtn.textContent = okText;
  };
  openModal(dlg, form.querySelector("input:not([type=checkbox]), select, textarea"));
}

function fieldHtml(f) {
  const req = f.required ? '<span class="req" aria-hidden="true">*</span>' : "";
  const hint = f.hint ? `<div class="lt-field-hint">${esc(f.hint)}</div>` : "";
  const err = '<div class="lt-field-error" style="display:none" aria-live="polite"></div>';
  const dis = f.disabled ? " disabled" : "";
  const common = `placeholder="${esc(f.placeholder ?? "")}"${f.required ? " required" : ""}${dis}`;
  let ctl;
  if (f.type === "checkbox") {
    return `<div class="lt-field${f.half ? " half" : ""}" data-field="${esc(f.name)}"><label>&nbsp;</label>
      <label class="lt-check">${req}<input type="checkbox" name="${esc(f.name)}"${f.value ? " checked" : ""}${dis}>
      ${esc(f.label)}</label>${hint}${err}</div>`;
  }
  if (f.type === "multiselect") {
    ctl = multiFieldHtml(f.name, f.placeholder);
  } else if (f.type === "select") {
    ctl = `<select class="lt-select" name="${esc(f.name)}"${f.required ? " required" : ""}${dis}>${(f.options ?? [])
      .map(([v, l]) => `<option value="${esc(v)}"${String(f.value ?? "") === String(v) ? " selected" : ""}>${esc(l)}</option>`).join("")}</select>`;
  } else if (f.type === "textarea") {
    ctl = `<textarea class="lt-input" name="${esc(f.name)}" rows="${f.rows ?? 3}"${common}>${esc(f.value ?? "")}</textarea>`;
  } else {
    // html_type 透传 input type（datetime-local 等）；addon_before = 前置
    // 定冠（如 team: 前缀定死、只录 id）
    const itype = ` type="${esc(f.html_type ?? "text")}"`;
    const input = `<input class="lt-input"${itype} name="${esc(f.name)}" value="${esc(f.value ?? "")}"${common}>`;
    ctl = f.addon_before
      ? `<div class="lt-input-group"><span class="lt-input-addon">${esc(f.addon_before)}</span>${input}</div>`
      : input;
  }
  return `<div class="lt-field${f.half ? " half" : ""}" data-field="${esc(f.name)}">
    <label>${req}${esc(f.label)}</label>${ctl}${hint}${err}</div>`;
}

/* 未通过的字段清单（提交时一次全标，焦点落第一个）：必填 → 「请输入 /
   请选择 {label}」；原生约束（type / min 等）→ 字段自带的 invalid 文案；
   validate → 页面自定义。 */
function validate(fields, values, form) {
  const bad = [];
  for (const f of fields) {
    if (f.type === "checkbox" || form.elements[f.name]?.disabled) continue;
    if (f.type === "multiselect") {
      if (f.required && !values[f.name].length) bad.push({ name: f.name, msg: t("common.form.select", { label: f.label }) });
      continue;
    }
    const empty = !String(values[f.name] ?? "").trim();
    if (f.required && empty) {
      const msg = f.type === "select"
        ? t("common.form.select", { label: f.label })
        : t("common.form.required", { label: f.label });
      bad.push({ name: f.name, msg });
      continue;
    }
    if (!empty && !form.elements[f.name].checkValidity()) {
      bad.push({ name: f.name, msg: f.invalid ?? form.elements[f.name].validationMessage });
      continue;
    }
    const custom = f.validate?.(values[f.name], values, form);
    if (custom) bad.push({ name: f.name, msg: custom });
  }
  return bad;
}

/** 「已存在」行内文案（唯一性预检与服务端 409 共用一句话）。 */
export const fieldTaken = (label) => t("common.form.taken", { label });

export function alertHost() {
  const el = $("lt-alert");
  el.style.display = "flex";
  return (msg) => { el.querySelector("[data-text]").textContent = msg; el.style.display = "flex"; };
}

/* ---------- 审核 MENU badge（M107/R7-C） ---------- */
/* 数据源 = /api/stats 现有键（memories.by_status.pending +
   invalidation.conflict_open，零后端改动）；30s 轮询 + 页面可见门
   （不可见跳 fetch——业界默认）；非 401 的失败静默（badge 保持旧值不刷错）。
   回到本页另读一次（init 的 shellReturn）：恢复必读，切回 / 网络恢复
   按陈旧度——从读成那一刻算，失败不记（与页面主体的 landedAt 同款）；读在途时切回 / 网络恢复 / 轮询不另起
   （在途的那次会带着新数据落定，它失败了也不补——与页面主体 load 的在途门同款），恢复必读那一次不看在途。走 api()：
   401 交封装的统一处置（先探身份面，去登录只发起一次）——会话失效之后只剩这条读的页面也被带到登录页。 */
let badgeAt = 0; // 上一次读成角标的时刻：建文档、轮询、恢复、切回、网络恢复都算
let badgeInflight = 0; // 在途的角标读：切回 / 网络恢复 / 轮询在途时不另起；恢复必读那一次不看它
async function refreshReviewBadge(force = false) {
  if (document.visibilityState !== "visible") return;
  if (!force && (badgeInflight > 0 || Date.now() - badgeAt < STALE_MS)) return;
  badgeInflight += 1;
  try {
    const s = await api("/api/stats");
    badgeAt = Date.now();
    const pending = s?.memories?.by_status?.pending ?? 0;
    const conflict = s?.invalidation?.conflict_open ?? 0;
    const n = pending + conflict;
    const el = document.getElementById("nav-badge-review");
    if (!el) return;
    el.textContent = n > 99 ? "99+" : (n > 0 ? String(n) : "");
    el.hidden = n <= 0;
    el.title = t("common.badge.review.title", { pending, conflict });
  } catch { /* 静默降级 */ } finally { badgeInflight -= 1; }
}

function startReviewBadge() {
  refreshReviewBadge(true); // 角标此刻还没有值
  setInterval(refreshReviewBadge, 30000);
}

/* ---------- Layout 注入（Sider + Header） ---------- */

// export 供命令面板（M112/R7-H）复用——页面路由清单单一事实源
export const MENU = [
  ["group", t("nav.group.work")],
  ["/app/search", "search", t("nav.search")],
  ["/app/memories", "db", t("nav.memories")],
  ["/app/entities", "tag", t("nav.entities")],
  ["/app/transcripts", "chat", t("nav.transcripts")],
  ["/app/review", "review", t("nav.review")],
  ["/app/handoffs", "doc", t("nav.handoffs")],
  ["/app/stats", "chart", t("nav.stats")],
  ["/app/profile", "user", t("nav.profile")],
  ["group", t("nav.group.admin")],
  ["/app/acl", "shield", t("nav.acl")],
  ["/app/users", "user", t("nav.users")],
  ["/app/teams", "team", t("nav.teams")],
  ["/app/webhooks", "hook", t("nav.webhooks")],
  ["/app/audit", "doc", t("nav.audit")],
  ["/app/export", "export", t("nav.export")],
  ["/app/system", "gauge", t("nav.system")],
  ["/app/settings", "gear", t("nav.settings")],
];

const ICONS = {
  search: '<circle cx="10.5" cy="10.5" r="6.5"/><path d="M15.5 15.5 21 21"/>',
  tag: '<path d="M20.6 13.4 13.4 20.6a2 2 0 0 1-2.83 0L3 13V3h10l7.6 7.6a2 2 0 0 1 0 2.83z"/><circle cx="7.5" cy="7.5" r="1.5"/>',
  db: '<ellipse cx="12" cy="5.5" rx="8" ry="3"/><path d="M4 5.5v6c0 1.66 3.58 3 8 3s8-1.34 8-3v-6"/><path d="M4 11.5v6c0 1.66 3.58 3 8 3s8-1.34 8-3v-6"/>',
  chat: '<path d="M21 12a8 8 0 0 1-8 8H4l2.5-2.5A8 8 0 1 1 21 12z"/>',
  review: '<path d="M4 6h16M4 12l2 2 3-4M4 19h16M13 15l2 2 3-4"/>',
  doc: '<path d="M6 3h9l4 4v14H6z"/><path d="M14 3v5h5"/><path d="M9 13h7M9 17h5"/>',
  chart: '<path d="M4 20V10M10 20V4M16 20v-7M21 20H3"/>',
  shield: '<path d="M12 3l8 3v6c0 4.4-3.4 7.6-8 9-4.6-1.4-8-4.6-8-9V6z"/>',
  user: '<circle cx="12" cy="8" r="4"/><path d="M4 21c0-4 3.6-6 8-6s8 2 8 6"/>',
  team: '<circle cx="9" cy="8" r="3.5"/><path d="M2.5 20c0-3.4 2.9-5 6.5-5s6.5 1.6 6.5 5"/><circle cx="17" cy="9" r="2.5"/><path d="M15.5 15.2c2.9.3 6 1.5 6 4.8"/>',
  hook: '<path d="M18 16.98h-5.99c-1.66 0-3.01-1.34-3.01-3s1.34-3 3-3h.01"/><path d="M16 8l4-4M20 8l-4-4"/>',
  export: '<path d="M12 3v10M8 9l4 4 4-4M4 17v2a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-2"/>',
  gauge: '<path d="m12 14 4-4"/><path d="M3.34 19a10 10 0 1 1 17.32 0"/>',
  gear: '<circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.7 1.7 0 0 0 .34 1.87l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06A1.7 1.7 0 0 0 15 19.4a1.7 1.7 0 0 0-1 1.55V21a2 2 0 1 1-4 0v-.09A1.7 1.7 0 0 0 9 19.4a1.7 1.7 0 0 0-1.87.34l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06A1.7 1.7 0 0 0 4.6 15a1.7 1.7 0 0 0-1.55-1H3a2 2 0 1 1 0-4h.09A1.7 1.7 0 0 0 4.6 9a1.7 1.7 0 0 0-.34-1.87l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06A1.7 1.7 0 0 0 9 4.6a1.7 1.7 0 0 0 1-1.55V3a2 2 0 1 1 4 0v.09a1.7 1.7 0 0 0 1 1.511.7 1.7 0 0 0 1.87-.34l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06A1.7 1.7 0 0 0 19.4 9c.14.36.44.65.81.81H21a2 2 0 1 1 0 4h-.09a1.7 1.7 0 0 0-1.51 1z"/>',
};

// 管理组路由前缀（超管专属页）：按角色裁剪的单源清单（与管理组 MENU 条目同步）
const ADMIN_PATH_PREFIXES = [
  "/app/acl", "/app/users", "/app/teams", "/app/webhooks",
  "/app/audit", "/app/export", "/app/system", "/app/settings",
];
const isAdminPath = (p) => ADMIN_PATH_PREFIXES.some((x) => p.startsWith(x));

// 按 is_super 裁管理组——profile 200 且 is_super=false 才裁；401（auth off
// 信任态）/失败/缺席键一律不裁（信任态全显）。DOM 与 MENU 数组双同步
// （palette 重读数组）。
function trimMenuForRole(isSuper) {
  if (isSuper) return;
  const superPaths = MENU.filter((m) => m[0] !== "group").map((m) => m[0]).filter(isAdminPath);
  if (!superPaths.length) return;
  for (const p of superPaths) {
    document.querySelector(`.lt-sider nav a[href="${p}"]`)?.remove();
    const i = MENU.findIndex((m) => m[0] === p);
    if (i >= 0) MENU.splice(i, 1);
  }
  // 管理组条目清空后移除组标注（页面上最后一个 .lt-menu-group）
  if (!MENU.some((m) => m[0] !== "group" && isAdminPath(m[0]))) {
    document.querySelectorAll(".lt-menu-group").forEach((el, _i, all) => {
      if (el === all[all.length - 1]) el.remove();
    });
  }
}

// 无自助面形态（鉴权关闭的信任态）：摘掉「个人设置」入口——没有登录身份
// 就没有「本人」，该页只剩说明。DOM 与 MENU 数组双同步（palette 重读数组）。

// 探一次身份面（建文档时与回到本页时各探；api() 读答 401 时也经它现探——注册在下面）：两条读都是原生 fetch 而非
// api()，不然成环。401 在这里有正常形态：鉴权关闭的信任态无身份（本端点恒 401，且该形态没有登录入口）。401 时再探
// /api/stats（身份无关的已认证全局门）：匿名可读 = 鉴权关闭 → off；401 = 会话已失效 → gone；其余失败一律 unknown（信任态全显，降级铁则）
const probeSelfFace = async () => {
  try {
    const r = await fetch("/api/me/profile", { credentials: "same-origin" });
    if (r.ok) return { face: "on", profile: await r.json() };
    if (r.status !== 401) return { face: "unknown" };
    const s = await fetch("/api/stats", { credentials: "same-origin" });
    return s.ok ? { face: "off" } : { face: s.status === 401 ? "gone" : "unknown" };
  } catch {
    return { face: "unknown" };
  }
};
setFaceProbe(probeSelfFace); // api() 读答 401 时的现探——与建文档、回到本页用的是同一条判定
function hideProfileEntry() {
  document.querySelector('.lt-sider nav a[href="/app/profile"]')?.remove();
  const i = MENU.findIndex((m) => m[0] === "/app/profile");
  if (i >= 0) MENU.splice(i, 1);
}

export function init(opts = {}) {
  const active = opts.active ?? "";
  const area = opts.area ?? t("common.area.default");
  const sider = document.createElement("aside");
  sider.className = "lt-sider";
  sider.innerHTML = `<div class="lt-brand">${t("nav.brand")}</div><nav class="lt-menu">${
    MENU.map((m) => m[0] === "group"
      ? `<div class="lt-menu-group">${esc(m[1])}</div>`
      : `<a href="${m[0]}"${m[0] === active ? ' class="active"' : ""}>${
          m[1] ? `<svg viewBox="0 0 24 24" class="mi">${ICONS[m[1]] ?? ""}</svg>` : ""
        }${esc(m[2])}${m[0] === "/app/review"
          ? '<span class="lt-badge" id="nav-badge-review" hidden></span>'
          : ""}</a>`).join("")
  }</nav>`;
  const main = document.createElement("div");
  main.className = "lt-main";
  main.innerHTML = `
    <header class="lt-header">
      <nav class="lt-crumb"><span>${esc(area)}</span><span class="sep">/</span><b>${esc(opts.crumb ?? "")}</b></nav>
      <span class="spacer"></span>
      <button class="lt-btn sm" id="btn-theme" title="${t("common.theme.title")}"></button>
      <button class="lt-btn sm" id="btn-lang" title="${t("common.lang.title")}">${t("common.lang.toggle")}</button>
    </header>
    <div class="lt-content">
      <div class="lt-pagehead">
        <div><h1>${esc(opts.title ?? "")}</h1>${opts.sub ? `<p class="sub">${esc(opts.sub)}</p>` : ""}</div>
        <div class="actions" id="page-actions"></div>
      </div>
      <div class="lt-alert" id="lt-alert" style="display:none">
        <span>⚠</span><span data-text></span>
        <button class="x" id="lt-alert-close" aria-label="${t("common.close")}">✕</button>
      </div>
      <div class="lt-refetch-spin" aria-hidden="true"><span class="lt-spin"></span></div>
      <div id="page-body"></div>
    </div>`;
  const layout = document.createElement("div");
  layout.className = "lt-layout";
  layout.append(sider, main);
  document.body.prepend(layout);

  $("btn-theme").onclick = cycleTheme;
  $("btn-lang").onclick = () => setLang(lang() === "zh" ? "en" : "zh");
  $("lt-alert-close").onclick = () => { $("lt-alert").style.display = "none"; };
  applyTheme(localStorage.getItem(THEME_KEY) ?? "auto");
  prefMq.addEventListener("change", () => {
    const m = localStorage.getItem(THEME_KEY) ?? "auto";
    if (m === "auto") applyTheme("auto");
  });
  initI18n();
  startReviewBadge();
  installPalette(); // 全局命令面板（M112/R7-H）：任意页面 Cmd/Ctrl+K 唤起
  // 自助面可用性（异步不阻塞骨架；profile 取一次裁管理组）。探测在 probeSelfFace 里——建文档时与回到本页时各探一次；
  // 结论的分流在这里：on → 记档案、按 is_super 裁管理组；off → 摘「个人设置」入口；gone / unknown → 静默
  // （后续 api() 调用自会分流）；缺席键不裁 = 信任态全显（降级铁则）。
  let profile = null; // /api/me/profile 的档案（已登录身份才有）
  let face = "unknown"; let faceAt = Date.now(); // 建文档时探到的身份面结论；上一次探成身份面的时刻
  const selfFace = probeSelfFace()
    .then(({ face: got, profile: p }) => {
      if (got === "on") {
        profile = p;
        if (typeof p?.is_super === "boolean") trimMenuForRole(p.is_super);
      } else if (got === "off") {
        hideProfileEntry();
      }
      face = got;
      return got;
    })
    .catch(() => "unknown");

  // 回到本页时外壳跟上——三个触发面与页面主体的重验同款（refetchOnReturn）。恢复出来的文档是离开前那一帧：
  //   · 语言在别处切过 → 整页重载（t() 现读 cookie：不重载，之后每一次重画都是新语言、外壳还是旧的）；
  //   · 主题 → 按 localStorage 就地重套（跟随系统那一档顺带重看系统配色）；
  //   · 身份面 → 再探一次，探到的身份形态与建文档时不同才整页重载：换了人 / 权限面变了 / 有登录身份 ↔ 信任态 / 建文档时探不出
  //     结论或会话已失效而现在有了确定形态（侧栏按建文档时那次结论裁过，摘掉的入口接不回来；页面模块手里的 selfFace 也是
  //     那一次的结论）；探不出结论与会话已失效不动——页面自己的重验读会分流到登录页，探不出结论也不算探过（不记时刻，
  //     紧接着的切回照常再探）；
  //   · 审核角标 → 另读一次。
  // 切回标签页与网络恢复同样核一遍（语言与主题不用读网络）：角标与身份面距上一次读成 / 探成满 STALE_MS 才读，读在途时不另起
  // （必读必探那一次不看在途）。两条读排到下一个任务；切回那一路同一轮里接连到的触发并成一次（真实恢复先 visibilitychange 再
  // pageshow）：页面的重验读先发，同一次回来不重复读。网络恢复那一路自己排到下一个任务、不并进这个槽，靠在途门挡。
  const builtLang = lang();
  let identityInflight = 0; // 在途的身份面探：切回 / 网络恢复那一次不另起；恢复必探那一次不看它；再探在等建文档那一探落定也算在途
  // 回到本页时外壳发起的整页重载都从这里走。切回 / 网络恢复那一次遇到没提交的输入就让路——重载会把它们一起丢掉，两类都算：
  // 页面主体里用户改过的控件（与页面主体的 soft 票同款）、开着模态框（挂在 body 下、不在页面主体里：soft 票的重画碰不到它，重载
  // 碰得到）。让路时整份文档停在离开前那一帧——外壳不换档案、不重裁剪、不换语言（不重载就补不回来），下一次回到本页再核（身份面
  // 5 秒内不再探）；输入随页面主体重画换掉、模态框关掉之后的那一次才重载。恢复那一次必核，不让路（同页面主体的恢复必验）。
  // 回 true = 已发起重载
  const reloadShell = (forced) => {
    if (!forced && (hasDraft() || document.querySelector("dialog[open]"))) return false;
    location.reload();
    return true;
  };
  // 再探排在建文档那一探（selfFace）之后：它还在途时 face 是初值，抢在它前面再探、或先取结论再等，都会把同一个人判成「建文档时
  // 探不出结论而现在有了」白重载一次——结论在再探的回调里取（那时建文档那一探必然已落定）。在途计数在排队之前就置位：等它落定的
  // 这一段里后来的软触发不另起
  const checkIdentity = (forced) => {
    identityInflight += 1;
    selfFace.then(() => probeSelfFace()).then(({ face: now, profile: p }) => {
      const built = face;
      if (now === "unknown") return;
      faceAt = Date.now();
      if (now === "off" && built !== "off") { reloadShell(forced); return; }
      if (now !== "on") return;
      if (built === "on" && p?.username === profile?.username && p?.is_super === profile?.is_super) { profile = p; return; }
      reloadShell(forced);
    }).catch(() => { /* 静默：下一次回到本页再探 */ }).finally(() => { identityInflight -= 1; });
  };
  // 软的那一路（切回 / 网络恢复）：角标与身份面都按陈旧度读，读在途时不另起（必读必探不在这里）
  const shellSoft = () => {
    refreshReviewBadge();
    if (Date.now() - faceAt >= STALE_MS && identityInflight === 0) checkIdentity(false);
  };
  let returnTimer = null; let returnForce = false; // 待执行的那一次回到本页；它是不是「必读」的那一次
  const shellReturn = (force) => {
    if (lang() !== builtLang && reloadShell(force)) return;
    applyTheme(localStorage.getItem(THEME_KEY) ?? "auto");
    returnForce = returnForce || force;
    if (returnTimer === null) {
      returnTimer = setTimeout(() => {
        returnTimer = null;
        const forced = returnForce;
        returnForce = false;
        if (forced) { refreshReviewBadge(true); checkIdentity(true); } else shellSoft();
      }, 0);
    }
  };
  addEventListener("pageshow", (e) => { if (e.persisted) shellReturn(true); });
  document.addEventListener("visibilitychange", () => { if (document.visibilityState === "visible") shellReturn(false); });
  addEventListener("online", () => { if (document.visibilityState === "visible") setTimeout(shellSoft, 0); });

  // 动作包装：开头清横幅；fn 抛出就把原因写进横幅（页面取数走 load）
  const guard = async (fn, okMsg) => {
    try {
      $("lt-alert").style.display = "none";
      await fn();
      if (okMsg) message(okMsg);
    } catch (e) {
      banner(e.message);
    }
  };
  // 超管专属清单（团队 / 项目）：身份已确定不是超管就不取——这两个端点对
  // 非超管恒 403，先问再取，免得每次加载都打出一串 403
  const adminLists = async () => {
    if ((await selfFace) === "on" && profile?.is_super === false) return [[], []];
    const soft = (u) => api(u).catch(() => []);
    return Promise.all([soft("/api/teams"), soft("/api/projects")]);
  };
  // 在册用户清单（姓名表来源）：同样先问身份——对非超管恒 403
  // 这两条读可带调用方（页面加载回调）的 signal：被顶掉的加载中止它们
  const adminUsers = async (signal) =>
    ((await selfFace) === "on" && profile?.is_super === false) ? [] : api("/api/users", { signal }).catch(() => []);
  // 当前用户名（「是不是本人的行」的判据）：已登录取档案（顺带把本人姓名
  // 记入姓名表）、鉴权关闭为内置 default 身份；探测不出回 null——页面按
  // 「都是本人的」处理，判权交给服务端
  const whoami = async () => {
    const face = await selfFace;
    if (face === "on" && profile) {
      if (profile.display_name?.trim()) rememberUsers([profile]);
      return profile.username;
    }
    return face === "off" ? "default" : null;
  };
  // 同事姓名表属 /api/me 自助面：鉴权关闭形态没有身份、该端点恒 401——先问身份，
  // 无身份就不取，省一次注定失败的读（adminUsers 同法；api() 读答 401 时自己会先探身份面，不会再去 /login）
  const peersNames = async (signal) =>
    (await selfFace) === "off"
      ? []
      : api("/api/me/peers", { signal })
          .then((r) => (Array.isArray(r?.peers) ? r.peers : []))
          .catch(() => []);
  // 姓名表取齐（所有者 / 收发人列）：本人档案 + 超管的在册用户清单 +
  // 同事姓名（/api/me/peers = 本人 + 同团队成员，非超管也可见）+ 可见范围名
  const people = async (signal) => {
    const [, users, peers] = await Promise.all([
      whoami(),
      adminUsers(signal),
      peersNames(signal),
      loadScopeNames(),
    ]);
    rememberUsers(users);
    rememberUsers(peers);
  };
  // selfFace：自助面可用性，resolve 为 "on"（已登录）/ "off"（鉴权关闭，无
  // 身份）/ "gone"（会话已失效）/ "unknown"（探测失败，交页面按常规取数）
  return { banner, guard, load, actions: $("page-actions"), body: $("page-body"), selfFace, adminLists, adminUsers, whoami, people };
}

export { $, api, esc, toLogin };
export { apiMeta } from "./api.js"; // 页面模块统一从 common.js 取数据面助手
export { loadScopeNames, scopeChoices, scopeDatalistHtml, scopeHtml, scopeLabel, scopeOptions, rememberProjects, rememberScopeNames, rememberTeams, rememberUsers, userLabel, userHtml } from "./scope.js";
export { loadKindCatalog, kindTitle, kindHtml, kindPicker, kindGroups, domainLabel, actorTitle } from "./kinds.js";
export { multiFieldHtml, multiValue, wireMulti } from "./pick.js";

/* ---------- 记忆状态名（纯文本）：详情页 / 审核页 / 审计页共用 ---------- */
// 认不得的状态值回落线值（线值是服务端枚举，审计摘要里原样可见）；用 switch
// 而不是对象查表——对象查表对 constructor 一类原型链上的键取到的是函数，不回落
export function statusName(status) {
  switch (status) {
    case "active": return t("mem.status.active");
    case "pending": return t("mem.status.pending");
    case "conflict": return t("mem.status.conflict");
    case "archived": return t("mem.status.archived");
    default: return String(status ?? "");
  }
}

/* ---------- 时间显示：服务端时间戳恒 UTC，界面按浏览器时区 ---------- */
/* 只认「完整日期 + 时刻」的串；无时区标记的裸串按 UTC 读（服务端全系统
   UTC）。只有日期的值与认不出的串不换算——返回 null，由调用方原样显示。 */
function parseAt(raw) {
  if (!/^\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}/.test(raw)) return null;
  const naive = /^\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}(:\d{2}(\.\d+)?)?$/.test(raw);
  const at = new Date(naive ? `${raw.replace(" ", "T")}Z` : raw);
  return Number.isNaN(at.getTime()) ? null : at;
}

/** 绝对时间 YYYY-MM-DD HH:mm:ss（浏览器时区）；空值回落 empty（缺省空串）。 */
export function fmtAt(s, empty = "") {
  const raw = String(s ?? "").trim();
  if (!raw) return empty;
  const at = parseAt(raw);
  if (!at) return raw;
  const p = (n) => String(n).padStart(2, "0");
  return `${at.getFullYear()}-${p(at.getMonth() + 1)}-${p(at.getDate())} ${p(at.getHours())}:${p(at.getMinutes())}:${p(at.getSeconds())}`;
}

/* ---------- 相对时间：列表与详情统一形态 ---------- */
/* <60s 刚刚 / <1h N 分钟前 / <24h N 小时前 / <30d N 天前 / 其余日期；
   未来时刻（trigger_at 等）直接日期。relAt 包一层 hover title =
   绝对值（相对形态可读性 + 精确时刻可溯两全）。 */
export function relTime(s) {
  if (!s) return "—";
  const raw = String(s);
  const at = parseAt(raw);
  if (!at) return raw;
  const diff = Date.now() - at.getTime();
  if (diff < 0) return fmtAt(raw).slice(0, 10);
  if (diff < 60_000) return t("common.rel.now");
  if (diff < 3_600_000) return t("common.rel.min", { n: Math.floor(diff / 60_000) });
  if (diff < 86_400_000) return t("common.rel.hour", { n: Math.floor(diff / 3_600_000) });
  if (diff < 30 * 86_400_000) return t("common.rel.day", { n: Math.floor(diff / 86_400_000) });
  return fmtAt(raw).slice(0, 10);
}

export function relAt(s) {
  return `<span title="${esc(fmtAt(s))}">${esc(relTime(s))}</span>`;
}
