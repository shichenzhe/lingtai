// 团队·项目（AntD 风格静态前端）：左栏团队清单 + 团队信息卡 + 页签（成员 / 项目）
// 数据面：GET+POST /api/teams；PUT+DELETE /api/teams/{team}；
//        GET /api/teams/{team}/members、PUT/DELETE …/members/{user}；
//        GET+POST /api/projects；PUT+DELETE /api/projects/{project}；
//        GET /api/users（成员候选与姓名，403 容缺）
// 团队 = 共享范围的根（team:<代码>）；项目与团队一对一归属（project:<代码>，
// 可暂不归属——左栏「未归属项目」入口集中管理）。
// 代码建后不可改，名称用于界面显示；成员增删按人逐条请求，批量 = 并发 + 汇总。
// 渲染分区：左栏清单 / 右栏信息卡 / 面板各自重画，表格只换行——勾选、筛选、
// 记忆数补齐都不重建正在操作的控件（焦点与未提交的输入不丢）。网址记当前
// 团队与页签（#team:<代码>/<页签>），可直达、刷新不丢。加载经 common.js 的
// 共用加载助手（过期保护、首载失败出块 + 横幅、回到本页的后台重验）。
import { $, api, apiMeta, esc, init, message, confirmAction, busy, modalForm, fieldTaken, loadScopeNames, rememberProjects, rememberTeams, rememberUsers, userLabel, relAt, refetchOnReturn } from "./common.js";
import { t, lang } from "./i18n.js";

const state = {
  teams: [], projects: [], users: [], members: [], counts: {},
  team: null, tab: "members", selected: new Set(),
  loading: true, painted: false, loadError: null, membersReady: false, membersError: "", membersTeam: null,
  mFilter: { q: "", role: "" }, pFilter: { q: "" }, noteOpen: false,
};
const app = init({
  active: "/app/teams", area: t("nav.group.admin"), crumb: t("nav.teams"),
  title: t("nav.teams"), sub: t("team.page.sub"),
});
const { banner, guard, load } = app;
const hideBanner = () => { $("lt-alert").style.display = "none"; };
// 首次加载失败（成功加载过之前）：出失败块。重取失败时 loadError 照样记着——旧内容留屏，原因在横幅里
const firstLoadFailed = () => !!state.loadError && state.loaded !== true;

const enc = encodeURIComponent;
const codeOf = (scope) => String(scope ?? "").replace(/^[a-z]+:/, "");
const teamRow = (scope) => state.teams.find((x) => x.team === scope) ?? null;
const teamName = (scope) => teamRow(scope)?.name || codeOf(scope);
const memberRow = (user) => state.members.find((m) => m.user === user) ?? null;
const projectRow = (slug) => state.projects.find((p) => p.project === slug) ?? null;
const projectName = (slug) => projectRow(slug)?.name || slug;
const projectsOf = (scope) => state.projects.filter((p) => (p.teams ?? []).includes(scope));
const unassignedProjects = () => state.projects.filter((p) => !(p.teams ?? []).length);
// 左栏「未归属项目」入口的哨兵（不是团队线值）；网址片段里记作 unassigned
const UNASSIGNED = "__unassigned__";
const UNASSIGNED_KEY = "unassigned";
const TABS = ["members", "projects"];
const isUnassigned = () => state.team === UNASSIGNED;
const curTeam = () => (isUnassigned() ? null : teamRow(state.team));
const currentProjects = () => (isUnassigned() ? unassignedProjects() : projectsOf(state.team ?? ""));
const filterActive = (f) => !!(f.q.trim() || f.role);
// 并列项分隔：中文顿号、英文逗号
const listSep = () => (lang() === "zh" ? "、" : ", ");
// 代码线值规则与服务端一致（valid_username 白名单）；新建时代码先过格式、
// 再过占用预检（服务端 409 兜底——页面不知道的占用同样落到代码字段下）
const CODE_RULE = /^[a-z0-9][a-z0-9_-]{0,31}$/;
const codeCheck = (v, taken) => (!CODE_RULE.test(v.trim()) ? t("team.err.code") : taken(v.trim()) ? fieldTaken(t("team.f.code")) : "");

const ROLE_OPTIONS = [
  ["reader", t("team.role.reader")],
  ["writer", t("team.role.writer")],
  ["admin", t("team.role.admin")],
];
const ROLE_TAG = {
  reader: `<span class="lt-tag default">${t("team.role.reader")}</span>`,
  writer: `<span class="lt-tag blue">${t("team.role.writer")}</span>`,
  admin: `<span class="lt-tag gold">${t("team.role.admin")}</span>`,
};
const roleTag = (r) => ROLE_TAG[r] ?? `<span class="lt-tag default">${esc(r)}</span>`;
const VIS_OPTIONS = [
  ["internal", t("team.vis.internal")],
  ["private", t("team.vis.private")],
];
const visTag = (v) => (v === "private"
  ? `<span class="lt-tag red">${t("team.vis.private")}</span>`
  : `<span class="lt-tag default no-dot">${t("team.vis.internal")}</span>`);
const isPrivateTeam = (scope) => !!scope && teamRow(scope)?.visibility === "private";

const spinCard = () => `<div class="lt-card lt-spinmask"><div class="lt-card-body">
  <div class="skeleton" style="width:55%"></div><div class="skeleton" style="width:88%"></div>
</div><span class="lt-spin"></span></div>`;
const EMPTY = (text) => `<div class="lt-empty"><svg viewBox="0 0 64 48"><ellipse cx="32" cy="24" rx="28" ry="17"/>
<path d="M8 31c5-3 12-4.5 24-4.5S51 28 56 31"/></svg>${esc(text)}</div>`;
// 整块空态（首次使用 / 无权访问 / 加载失败）：标题 + 说明 + 入口
const BLOCK = (title, text = "", foot = "") => `<div class="lt-empty team-block">
  <div class="tb-title">${esc(title)}</div>
  ${text ? `<div class="tb-text">${esc(text)}</div>` : ""}${foot}</div>`;
// 面板容器：团队视图与未归属视图共用（只此一处，避免出第二个同名容器）
const PANEL = '<div id="panel"></div>';
const RETRY = (act) => `<button class="lt-btn sm" data-act="${act}">${t("common.retry")}</button>`;

/* ---------- 网址：当前团队与页签 ---------- */

// #<团队键>/<页签>：团队键 = team:<代码> 或 unassigned；页签可省略
function readHash() {
  const m = location.hash.slice(1).match(/^(team:[a-z0-9][a-z0-9_-]{0,31}|unassigned)\/?(members|projects)?$/);
  return m ? { team: m[1] === UNASSIGNED_KEY ? UNASSIGNED : m[1], tab: m[2] ?? "" } : null;
}

// 替换历史条目而不是新增——后退仍回到上一页；没有选中项时清掉过期片段
function writeHash() {
  if (!state.team) {
    history.replaceState(null, "", location.pathname + location.search);
    return;
  }
  const key = isUnassigned() ? UNASSIGNED_KEY : state.team;
  history.replaceState(null, "", `#${key}/${state.tab}`);
}

/* ---------- 数据 ---------- */

// 三份清单并行取，只返回结果、不写 state——过期保护由加载助手按返回值做；signal 透传给它这次发出的读
// （名称表页面生存期只取一次，不传：中止它的读会让它永久落空）。remember* 的副作用照旧
async function fetchLists(signal) {
  const [teams, projects, users] = await Promise.all([
    api("/api/teams", { signal }), api("/api/projects", { signal }), api("/api/users", { signal }).catch(() => []), loadScopeNames(),
  ]);
  rememberTeams(teams);
  rememberProjects(projects);
  rememberUsers(users);
  // 按显示名排序（缺名回落代码）——用各自行的名称，新建或改名后立即归位
  return {
    teams: [...teams].sort((a, b) => (a.name || codeOf(a.team)).localeCompare(b.name || codeOf(b.team), "zh")),
    projects,
    users,
  };
}

// 成员清单：请求序号把关——快速连点团队时先发后到的响应直接丢弃。keep =
// 留下仍在团队的勾选（增删改后不清空选集）。membersTeam 记这份清单属于哪个
// 团队——换了团队而新清单还没取回时面板先出骨架，不拿上一个团队的成员顶着
let membersSeq = 0;
async function loadMembers({ keep = false } = {}) {
  const team = state.team;
  const seq = ++membersSeq;
  const prev = new Set(state.selected);
  state.selected.clear();
  state.members = [];
  state.membersError = "";
  state.membersReady = false;
  if (!team || isUnassigned()) { state.membersTeam = team; return true; }
  try {
    const rows = await api(`/api/teams/${enc(team)}/members`);
    if (seq !== membersSeq) return false;
    state.members = rows;
  } catch (e) {
    if (seq !== membersSeq) return false;
    state.membersError = e.message;
  }
  state.membersReady = true;
  state.membersTeam = team;
  if (keep) for (const m of state.members) if (prev.has(m.user)) state.selected.add(m.user);
  return true;
}

// 新建团队之后要当场选中的那一个：清单落地时在 reload 的取数回调里兑现、落地之后清掉
let wantedTeam = null;

// 首屏与增删改后的数据重取，经共用加载助手（过期保护、被顶掉的读中止、首载失败出块 + 横幅、回到本页的后台重验都在助手里）：
// fromUrl = 以网址片段为准选中（首屏与重试），否则沿用当前选中、被删掉的团队回落到首个；background = 登记助手传来的——
// 后台落地没有调用方替它补读记忆数，这里补。清单落地之后（含后台重验没变的那一次）再取一次成员清单——回到本页时成员也是
// 新的；成员页签上成员有变才重画面板（项目页签的面板不依赖成员）。回 true = 清单落地（没变的后台重验也算），调用方按成功走
async function reload({ fromUrl = false, background = false } = {}) {
  // 这次取数定下的当前团队与页签留在本加载函数的局部量里，落地重画之前由传给助手的渲染函数写回。回调不直接写 state——
  // 「没变」与让路的那两次不重画，回调写了 state 就会对不上画面（让路那一次：当前团队已被别处删掉时屏上还是它、state 里
  // 已换成回落的那一个，随后按屏上操作会打到别的团队上）
  let sel = null;
  const render = () => {
    if (sel) { state.team = sel.team; state.tab = sel.tab; }
    renderAll();
  };
  const landed = await load(state, render, async (signal) => {
    const lists = await fetchLists(signal);
    // 当前团队与页签是用户的选择、不是数据，在这里就地算定（同一个同步段里读 state.team、算；读与写之间用户切不了团队；被顶掉
    // 的那次算过的值随更新的那一次重算）。不进返回值：助手拿返回值的 JSON 判「数据没变」，切过团队 / 页签之后再回到本页
    // 不该被判成「变了」而重画。wantedTeam（新建之后当场选中）在这里兑现——提前写 state.team 的话，重取入口那次重渲染时清单里还没有它
    const has = (scope) => lists.teams.some((x) => x.team === scope);
    let team = state.team;
    let tab = state.tab;
    if (wantedTeam && has(wantedTeam)) team = wantedTeam;
    else {
      const h = fromUrl ? readHash() : null;
      if (h && (h.team === UNASSIGNED || has(h.team))) {
        team = h.team;
        if (TABS.includes(h.tab)) tab = h.tab;
      }
    }
    if (team !== UNASSIGNED && !has(team)) team = lists.teams[0]?.team ?? UNASSIGNED;
    if (team === UNASSIGNED) tab = "projects";
    sel = { team, tab };
    return lists;
  });
  if (landed !== true && landed !== "same") return false;
  wantedTeam = null;
  const seen = JSON.stringify([state.members, state.membersError, state.membersTeam, state.membersReady]);
  if (!(await loadMembers({ keep: !fromUrl }))) return true; // 被更新的一次成员读取顶掉：那一次落地后自己重画
  if (state.tab === "members" && seen !== JSON.stringify([state.members, state.membersError, state.membersTeam, state.membersReady])) {
    renderPanel();
  }
  if (background) loadCounts();
  return true;
}

// 增删改后：数据重取 + 分区重画。again = 弹框关闭时焦点所在控件的选择器，
// 重画后同一控件还在就重新聚焦（键盘操作不中断）
async function refresh(again = "") {
  if (!(await reload())) return;
  hideBanner();
  renderAll();
  if (again) app.body.querySelector(again)?.focus();
  return loadCounts(); // 新建的项目还没有读数
}

function focusOf() {
  const el = document.activeElement;
  if (!el || el === document.body || !el.isConnected) return "";
  if (el.id) return `#${el.id}`;
  const row = el.closest("tr");
  const attr = ["data-edit", "data-del", "data-editp", "data-detach", "data-delp"].find((a) => el.hasAttribute(a));
  if (!row || !attr) return "";
  const key = row.dataset.user !== undefined ? "data-user" : "data-project";
  return `tr[${key}="${CSS.escape(row.dataset[key.slice(5)])}"] [${attr}]`;
}

// 记忆数：团队范围 + 各项目范围各取一次（X-Total-Count）；异步补齐只更新
// 数字，不重画——正在进行的输入与焦点不受影响
async function loadCounts() {
  const team = state.team;
  if (!team) return;
  const scopes = [
    ...(isUnassigned() ? [] : [team]),
    ...currentProjects().map((p) => `project:${p.project}`),
  ];
  const settled = await Promise.allSettled(
    scopes.map((s) => apiMeta(`/api/memories?scope=${enc(s)}&limit=1`)),
  );
  if (team !== state.team) return; // 期间已切团队：旧读数丢弃
  settled.forEach((r, i) => {
    if (r.status === "fulfilled") {
      const n = parseInt(r.value.headers.get("x-total-count") ?? "", 10);
      state.counts[scopes[i]] = Number.isNaN(n) ? null : n;
    }
  });
  for (const td of app.body.querySelectorAll("[data-count]")) {
    const n = state.counts[td.dataset.count];
    td.textContent = n == null ? "—" : String(n);
  }
}
const countText = (scope) => (state.counts[scope] == null ? "—" : String(state.counts[scope]));

// 逐人请求的汇总：全部成功 / 部分失败 / 全部失败 → 一句话提示
function report(results, done, partial) {
  const ok = results.filter((r) => r.status === "fulfilled").length;
  const fail = results.length - ok;
  if (!fail) message(done(ok));
  else {
    const first = results.find((r) => r.status === "rejected")?.reason?.message ?? "";
    message(partial({ ok, fail, first }), false);
  }
}

/* ---------- 骨架 ---------- */

// 整页：骨架 / 首次加载失败的失败块 / 左栏 + 右栏。首次出骨架时先铺两栏的壳
function renderAll() {
  if (state.loading) {
    app.body.innerHTML = `<div class="team-grid"><div>${spinCard()}</div><div>${spinCard()}</div></div>`;
    state.painted = false;
    return;
  }
  // 失败块：403 是按页的管理语义文案；其余失败用共用键，原因在横幅里（与其余页面一致）——「通用键与按页 403 文案」的分工
  if (firstLoadFailed()) {
    const forbidden = state.loadError.status === 403;
    app.body.innerHTML = `<div class="lt-card"><div class="lt-card-body">${BLOCK(
      forbidden ? t("team.load.forbidden") : t("common.loadfail"),
      "",
      forbidden ? "" : RETRY("retry"),
    )}</div></div>`;
    state.painted = false;
    return;
  }
  if (!state.painted) {
    app.body.innerHTML = `<div class="team-grid">
  <div class="lt-card team-side" id="team-side" style="margin-bottom:0"></div>
  <div id="team-right"></div></div>`;
    state.painted = true;
  }
  renderList();
  renderRight();
  writeHash();
}

function renderList() {
  const loose = unassignedProjects();
  $("team-side").innerHTML = `
    <div class="lt-card-head" style="font-size:14px">${t("team.head")}
      <span class="extra"><button class="lt-btn sm primary" id="btn-new-team">✚ ${t("team.btn.new")}</button></span>
    </div>
    ${state.teams.length || loose.length ? `<div class="lt-card-body" style="padding:8px">
      <div class="lt-teamlist">${state.teams.map((x) => `
        <button type="button" class="${x.team === state.team ? "active" : ""}" data-team="${esc(x.team)}" title="${esc(x.name || codeOf(x.team))}">
          <span class="tname"><b>${esc(x.name || codeOf(x.team))}</b><small>${esc(x.team)}</small></span>
          <span class="lt-tag default no-dot" title="${t("team.info.summary", {
            members: esc(x.members ?? 0), projects: esc(projectsOf(x.team).length),
          })}">${x.members ?? 0}</span>
        </button>`).join("")}
        ${state.teams.length ? '<div class="lt-teamlist-sep"></div>' : ""}
        ${state.teams.length || loose.length ? `<button type="button" class="${isUnassigned() ? "active" : ""}" data-team="${UNASSIGNED}" title="${t("team.unassigned.tip")}">
          <span class="tname"><b>${t("team.unassigned")}</b></span>
          <span class="lt-tag default no-dot">${loose.length}</span>
        </button>` : ""}</div>
    </div>` : ""}`;
}

// 右栏：首次使用空态 / 未归属视图 / 团队信息卡 + 页签，面板交给 renderPanel
function renderRight() {
  const right = $("team-right");
  if (!state.teams.length && !unassignedProjects().length) {
    right.innerHTML = `<div class="lt-card"><div class="lt-card-body">${BLOCK(
      t("team.first.title"), t("team.first.text"),
      `<button class="lt-btn primary" data-act="new-team">✚ ${t("team.new.title")}</button>`,
    )}</div></div>`;
    return;
  }
  if (isUnassigned()) {
    const loose = unassignedProjects();
    right.innerHTML = `
<div class="lt-card">
  <div class="lt-card-body team-info">
    <div class="team-main">
      <div class="team-name"><span>${t("team.unassigned")}</span></div>
      <div class="team-sub text-body-3">${t("team.unassigned.summary", { n: esc(loose.length) })}</div>
      <div class="team-note text-body-3">${t("team.unassigned.tip")}</div>
    </div>
    ${state.teams.length ? "" : `<div class="team-acts team-acts-note">
      <span class="lt-form-note">${t("team.empty.side")}</span>
      <button class="lt-btn primary" data-act="new-team">✚ ${t("team.new.title")}</button></div>`}
  </div>
</div>
${PANEL}`;
    renderPanel();
    return;
  }
  const cur = curTeam();
  const projs = currentProjects();
  right.innerHTML = `
<div class="lt-card" id="team-info">
  <div class="lt-card-body team-info">
    <div class="team-main">
      <div class="team-name"><span>${esc(cur.name || codeOf(cur.team))}</span><code>${esc(cur.team)}</code>${visTag(cur.visibility)}</div>
      <div class="team-sub text-body-3">${t("team.info.summary", {
    members: esc(cur.members ?? 0), projects: esc(projs.length),
  })}</div>
      <div class="team-note${cur.note ? "" : " text-body-3"}" data-note>${esc(cur.note || t("team.info.nonote"))}</div>
      ${cur.note ? `<button type="button" class="lt-btn link sm team-note-toggle" data-act="toggle-note" hidden></button>` : ""}
    </div>
    <div class="team-acts">
      <button class="lt-btn" id="btn-edit-team" data-act="edit-team">✎ ${t("team.btn.edit.info")}</button>
      <button class="lt-btn danger-ghost" id="btn-delete-team" data-act="delete-team">${t("team.btn.delete.team")}</button>
    </div>
  </div>
</div>
<div class="lt-tabs" role="tablist">${[["members", t("team.tab.members"), cur.members ?? 0],
    ["projects", t("team.tab.projects"), projs.length]].map(([key, label, n]) =>
    `<button type="button" role="tab" data-tab="${key}" aria-selected="${state.tab === key}" class="${state.tab === key ? "active" : ""}">${esc(label)}
      <span class="lt-tag default no-dot">${esc(n)}</span></button>`).join("")}
</div>
${PANEL}`;
  syncNoteClamp();
  renderPanel();
}

// 团队备注超过三行先折叠：按内容高度判断要不要给「展开 / 收起」
function syncNoteClamp() {
  const note = app.body.querySelector("#team-info [data-note]");
  const btn = app.body.querySelector('#team-info [data-act="toggle-note"]');
  if (!note || !btn) return;
  const lineHeight = parseFloat(getComputedStyle(note).lineHeight) || 20;
  btn.hidden = note.scrollHeight <= lineHeight * 3 + 2;
  btn.textContent = state.noteOpen ? t("team.note.collapse") : t("team.note.expand");
  note.classList.toggle("clamped", !state.noteOpen);
}

// 面板：成员页签要等当前团队的成员清单到位（期间先出骨架——换了团队而新清单还没取回也算）；
// 项目数据随清单已在内存
function renderPanel() {
  const panel = $("panel");
  if (!panel) return;
  if (state.tab === "members" && (!state.membersReady || state.membersTeam !== state.team)) {
    panel.innerHTML = spinCard();
    return;
  }
  if (state.tab === "members") renderMembers(panel);
  else renderProjects(panel);
}

function switchTeam(team) {
  if (team === state.team || state.loading || firstLoadFailed()) return Promise.resolve();
  state.team = team;
  if (isUnassigned()) state.tab = "projects";
  state.noteOpen = false;
  hideBanner();
  return (async () => {
    state.membersReady = false;
    renderList();
    renderRight();
    writeHash();
    if (!(await loadMembers())) return;
    if (state.tab === "members") renderPanel();
    loadCounts();
  })();
}

function switchTab(tab) {
  if (!TABS.includes(tab) || tab === state.tab) return;
  state.tab = tab;
  for (const b of app.body.querySelectorAll(".lt-tabs [data-tab]")) {
    const on = b.dataset.tab === tab;
    b.classList.toggle("active", on);
    b.setAttribute("aria-selected", String(on));
  }
  renderPanel();
  writeHash();
}

// 手改网址锚点（或带着锚点回到本页）同样切换
window.addEventListener("hashchange", () => {
  const h = readHash();
  if (!h) return;
  const apply = () => { if (TABS.includes(h.tab)) switchTab(h.tab); };
  if (h.team !== state.team) {
    if (h.team !== UNASSIGNED && !teamRow(h.team)) return;
    switchTeam(h.team).then(apply);
  } else apply();
});

/* ---------- 成员 ---------- */

function filteredMembers() {
  const f = state.mFilter;
  const q = f.q.trim().toLowerCase();
  return state.members.filter((m) =>
    (!q || m.user.toLowerCase().includes(q) || userLabel(m.user).toLowerCase().includes(q))
    && (!f.role || m.role === f.role));
}

// 面板壳（卡头 + 工具栏）只在切团队 / 切页签时建一次；行随选集与筛选更新
function renderMembers(panel) {
  panel.innerHTML = `
<div class="lt-card fade-in">
  <div class="lt-card-head">${t("team.tab.members")}
    <span class="extra">
      <span class="lt-tag default no-dot">${t("team.members.count", { n: esc(state.members.length) })}</span>
      <button class="lt-btn sm primary" id="btn-add-members">✚ ${t("team.btn.add.members")}</button>
      <button class="lt-btn sm danger-ghost" id="btn-remove-members">${t("team.btn.remove.members")}</button>
    </span></div>
  <form id="m-toolbar" class="lt-toolbar compact" hidden>
    <div class="lt-field grow"><input class="lt-input" name="q" value="${esc(state.mFilter.q)}" placeholder="${t("team.ph.user")}" aria-label="${t("team.mf.user")}" autocomplete="off"></div>
    <div class="lt-field"><select class="lt-select" name="role" aria-label="${t("team.mf.role")}"><option value="">${t("team.opt.all")}</option>${
      ROLE_OPTIONS.map(([v, l]) => `<option value="${v}"${state.mFilter.role === v ? " selected" : ""}>${l}</option>`).join("")}</select></div>
    <button class="lt-btn" type="button" id="btn-m-reset" hidden>${t("team.filter.clear")}</button>
  </form>
  <div class="lt-card-body p0" data-rows></div>
</div>`;
  paintMemberRows();
}

function paintMemberRows() {
  const host = app.body.querySelector("#panel [data-rows]");
  if (!host) return;
  const rows = filteredMembers();
  host.innerHTML = state.membersError
    ? `<div class="lt-empty">${esc(t("team.members.loadfail"))} ${RETRY("retry-members")}</div>`
    : rows.length
      ? `<div class="lt-tablewrap"><table class="lt-table team-members">
      <thead><tr><th style="width:36px"><input type="checkbox" id="sel-all" aria-label="${t("team.sel.all")}"></th>
        <th>${t("team.mh.user")}</th><th>${t("team.mh.role")}</th><th>${t("team.mh.joined")}</th>
        <th class="right">${t("team.mh.op")}</th></tr></thead>
      <tbody>${rows.map((m) => `
        <tr data-user="${esc(m.user)}"${state.selected.has(m.user) ? ' class="selected"' : ""}>
          <td><input type="checkbox" data-sel="${esc(m.user)}" aria-label="${t("team.sel.one")}"${state.selected.has(m.user) ? " checked" : ""}></td>
          <td class="team-cell"><span class="cell-main">${esc(userLabel(m.user))}</span>${userLabel(m.user) !== m.user
            ? `<span class="cell-sub">${esc(m.user)}</span>` : ""}</td>
          <td>${roleTag(m.role)}</td>
          <td class="text-body-3" style="white-space:nowrap">${relAt(m.created_at)}</td>
          <td class="right" style="white-space:nowrap">
            <button class="lt-btn link" data-edit="${esc(m.user)}">${t("team.btn.edit")}</button>
            <button class="lt-btn link danger" data-del="${esc(m.user)}">${t("team.btn.remove")}</button></td>
        </tr>`).join("")}
      </tbody></table></div>`
      : EMPTY(filterActive(state.mFilter) ? t("team.members.empty.filtered") : t("team.members.empty"));
  syncMemberHead();
}

// 卡头按钮、工具栏显隐与全选框随选集 / 筛选同步——工具栏本身不重建
function syncMemberHead() {
  const remove = $("btn-remove-members");
  if (!remove) return;
  const n = state.selected.size;
  remove.disabled = n === 0;
  remove.textContent = n ? `${t("team.btn.remove.members")} (${n})` : t("team.btn.remove.members");
  $("m-toolbar").hidden = state.members.length === 0 && !filterActive(state.mFilter);
  $("btn-m-reset").hidden = !filterActive(state.mFilter);
  const all = $("sel-all");
  if (!all) return;
  const rows = filteredMembers();
  all.checked = rows.length > 0 && rows.every((m) => state.selected.has(m.user));
  all.indeterminate = n > 0 && !all.checked;
}

const memberApi = (team, method, user, role) =>
  api(`/api/teams/${enc(team)}/members${user ? `/${enc(user)}` : ""}`, {
    method,
    ...(role ? { body: JSON.stringify({ role }) } : {}),
  });

// 批量添加：候选 = 在册用户里排除既有成员（选集是 Set，天然去重）；用户清单
// 取不到时退化为文本框，按分隔符拆分后同样去重并排除既有成员。
function openAddMembers() {
  const team = state.team;
  const existing = new Set(state.members.map((m) => m.user));
  const pick = state.users.length > 0;
  modalForm({
    title: t("team.members.add.title", { team: esc(teamName(team)) }),
    fields: [
      pick
        ? { name: "users", label: t("team.members.pick"), type: "multiselect", required: true,
            options: state.users.filter((u) => !existing.has(u.username)).map((u) => [u.username, userLabel(u.username)]),
            placeholder: t("team.members.pick.ph") }
        : { name: "users", label: t("team.members.pick"), type: "textarea", required: true,
            placeholder: t("team.members.type.ph"), hint: t("team.members.pick.hint") },
      { name: "role", label: t("team.members.f.role"), type: "select", value: "reader", options: ROLE_OPTIONS },
    ],
    onSubmit: async (v, h) => {
      const typed = pick ? v.users : String(v.users).split(/[\s,，;；]+/).map((s) => s.trim()).filter(Boolean);
      const list = [...new Set(typed)].filter((u) => !existing.has(u));
      if (!list.length) { message(t("team.members.add.none"), false); h.close(); return; }
      const results = await Promise.allSettled(list.map((u) => memberApi(team, "PUT", u, v.role)));
      h.close();
      await refresh(focusOf());
      report(results,
        (ok) => t("team.members.add.done", { n: ok }),
        ({ ok, fail, first }) => t("team.members.add.partial", { ok, fail, first }));
    },
  });
}

function openMemberForm(m) {
  modalForm({
    title: t("team.member.edit.title", { user: esc(userLabel(m.user)) }),
    fields: [
      { name: "user", label: t("team.member.f.user"), value: userLabel(m.user), disabled: true },
      { name: "role", label: t("team.members.f.role"), type: "select", value: m.role, options: ROLE_OPTIONS },
    ],
    onSubmit: async (v, h) => {
      await memberApi(state.team, "PUT", m.user, v.role);
      message(t("team.member.done", { user: esc(userLabel(m.user)) }));
      h.close();
      await refresh(focusOf());
    },
  });
}

async function removeMembers(users) {
  if (!users.length) return;
  const team = state.team;
  const bulk = users.length > 1;
  if (!(await confirmAction({
    title: bulk ? t("team.members.del.title") : t("team.member.del.title"),
    body: bulk
      ? t("team.members.del.body", { team: esc(teamName(team)), n: esc(users.length) })
      : t("team.member.del.body", { team: esc(teamName(team)), user: esc(userLabel(users[0])) }),
    danger: true, okText: t("team.btn.remove"),
  }))) return;
  const results = await Promise.allSettled(users.map((u) => memberApi(team, "DELETE", u)));
  await refresh();
  report(results,
    (ok) => t("team.members.del.done", { n: ok }),
    ({ ok, fail, first }) => t("team.members.del.partial", { ok, fail, first }));
}

/* ---------- 项目 ---------- */

function renderProjects(panel) {
  panel.innerHTML = `
<div class="lt-card fade-in">
  <div class="lt-card-head">${t("team.tab.projects")}
    <span class="extra"><span class="lt-tag default no-dot">${t("team.projects.count", { n: esc(currentProjects().length) })}</span>
      <button class="lt-btn sm primary" id="btn-new-project">✚ ${t("team.projects.add")}</button></span></div>
  <form id="p-toolbar" class="lt-toolbar compact" hidden>
    <div class="lt-field grow"><input class="lt-input" name="q" value="${esc(state.pFilter.q)}" placeholder="${t("team.ph.project")}" aria-label="${t("team.pf.project")}" autocomplete="off"></div>
    <button class="lt-btn" type="button" id="btn-p-reset" hidden>${t("team.filter.clear")}</button>
  </form>
  <div class="lt-card-body p0" data-rows></div>
</div>`;
  paintProjectRows();
}

function paintProjectRows() {
  const host = app.body.querySelector("#panel [data-rows]");
  if (!host) return;
  const q = state.pFilter.q.trim().toLowerCase();
  const all = currentProjects();
  const rows = all.filter((p) =>
    !q || p.project.toLowerCase().includes(q) || projectName(p.project).toLowerCase().includes(q));
  host.innerHTML = rows.length
    ? `<div class="lt-tablewrap"><table class="lt-table team-projects">
      <colgroup><col><col class="c-vis"><col class="c-count"><col class="c-time"><col class="c-ops"></colgroup>
      <thead><tr><th>${t("team.pth.project")}</th><th>${t("team.pth.vis")}</th>
        <th class="right">${t("team.pth.memories")}</th><th>${t("team.pth.modified")}</th>
        <th class="right">${t("team.pth.op")}</th></tr></thead>
      <tbody>${rows.map((p) => `
        <tr data-project="${esc(p.project)}">
          <td class="team-cell"><span class="cell-main">${esc(projectName(p.project))}</span><span class="cell-sub">${esc(`project:${p.project}`)}</span>${p.note
            ? `<span class="cell-note" title="${esc(p.note)}">${esc(p.note)}</span>` : ""}</td>
          <td>${visTag(p.visibility)}</td>
          <td class="right" data-count="project:${esc(p.project)}">${countText(`project:${p.project}`)}</td>
          <td class="text-body-3" style="white-space:nowrap">${relAt(p.modified_at)}</td>
          <td class="right" style="white-space:nowrap">
            <button class="lt-btn link" data-editp="${esc(p.project)}">${t("team.btn.edit")}</button>
            ${isUnassigned() ? "" : `<button class="lt-btn link" data-detach="${esc(p.project)}">${t("team.btn.detach")}</button>`}
            <button class="lt-btn link danger" data-delp="${esc(p.project)}">${t("team.btn.delete")}</button></td>
        </tr>`).join("")}
      </tbody></table></div>`
    : EMPTY(q ? t("team.projects.empty.filtered")
      : isUnassigned() ? t("team.unassigned.empty") : t("team.projects.empty"));
  $("p-toolbar").hidden = all.length === 0 && !q;
  $("btn-p-reset").hidden = !q;
  syncScrollHint();
}

// 表格横向可滚时给钉住的操作列加一道投影——提示底下还有列没露出来
function syncScrollHint() {
  for (const wrap of app.body.querySelectorAll("#panel .lt-tablewrap")) {
    wrap.classList.toggle("is-scrollable", wrap.scrollWidth > wrap.clientWidth + 1);
  }
}
window.addEventListener("resize", syncScrollHint);

function openProjectForm(p) {
  const taken = (code) => (state.projects.some((x) => x.project === code.trim())
    ? fieldTaken(t("team.project.f.code")) : "");
  // 项目的可见性不得高于所属团队
  const ceiling = (team) => t("team.project.ceiling", { team: esc(teamName(team)) });
  modalForm({
    title: p ? t("team.project.edit.title", { name: esc(projectName(p.project)) }) : t("team.project.new.title"),
    fields: [
      { name: "code", label: t("team.project.f.code"), addon_before: "project:", required: true,
        value: p?.project ?? "", disabled: !!p, placeholder: t("team.ph.pcode"),
        validate: p ? undefined : (v) => codeCheck(v, taken) },
      { name: "name", label: t("team.project.f.name"), required: true, value: p?.name ?? "", placeholder: t("team.ph.pname") },
      { name: "team", label: t("team.project.f.teams"), type: "select",
        options: [["", t("team.project.no.team")], ...state.teams.map((x) => [x.team, teamName(x.team)])],
        value: p ? (p.teams ?? [])[0] ?? "" : isUnassigned() ? "" : state.team ?? "" },
      { name: "visibility", label: t("team.project.f.visibility"), type: "select",
        value: p?.visibility ?? "internal", options: VIS_OPTIONS, hint: t("team.project.hint.vis"),
        validate: (v, values) => (v === "internal" && isPrivateTeam(values.team) ? ceiling(values.team) : "") },
      { name: "note", label: t("team.project.f.note"), type: "textarea", rows: 3,
        value: p?.note ?? "", placeholder: t("team.ph.pnote") },
    ],
    onSubmit: async (v, h) => {
      // 归属走 teams 线位（0 或 1 个团队——一对一）
      const body = {
        name: v.name.trim(), teams: v.team ? [v.team] : [], visibility: v.visibility, note: v.note.trim(),
      };
      try {
        if (p) await api(`/api/projects/${enc(p.project)}`, { method: "PUT", body: JSON.stringify(body) });
        else await api("/api/projects", { method: "POST", body: JSON.stringify({ code: v.code.trim(), ...body }) });
      } catch (e) {
        // 页面不知道的天花板违例（服务端 409 列明细）：同样落到可见性字段下
        if (Array.isArray(e.body?.violations)) { h.setFieldError("visibility", ceiling(v.team)); return; }
        throw e;
      }
      message(t("team.project.done", { name: esc(v.name.trim()) }));
      h.close();
      await refresh(focusOf());
    },
  });
  // 选了私有团队：可见性自动落到私有（仍可硬选内部，提交时字段下说明）
  const form = $("modal-form");
  const follow = () => {
    if (isPrivateTeam(form.elements.team.value) && form.elements.visibility.value === "internal") {
      form.elements.visibility.value = "private";
    }
  };
  follow();
  form.elements.team.addEventListener("change", follow);
}

// 移出本团队：归属一对一，移出即成为未归属项目（记忆留在原范围）
async function detachProject(slug, btn) {
  if (!(await confirmAction({
    title: t("team.detach.title"),
    body: t("team.detach.body", { project: esc(projectName(slug)), team: esc(teamName(state.team)) }),
    danger: true, okText: t("team.detach.ok"),
  }))) return;
  const restore = busy(btn);
  await guard(async () => {
    await api(`/api/projects/${enc(slug)}`, { method: "PUT", body: JSON.stringify({ teams: [] }) });
    message(t("team.detach.done"));
    await refresh();
  });
  restore();
}

async function deleteProject(slug, btn) {
  const scope = `project:${slug}`;
  // 页面已知范围下有记忆：直接拒绝，不必先确认再吃报错
  if (state.counts[scope] > 0) return banner(t("team.project.del.refused", { n: state.counts[scope] }));
  if (!(await confirmAction({
    title: t("team.project.del.title"),
    body: t("team.project.del.body", { project: esc(projectName(slug)) }),
    danger: true, okText: t("team.btn.delete"),
  }))) return;
  const restore = busy(btn);
  await guard(async () => {
    try {
      await api(`/api/projects/${enc(slug)}`, { method: "DELETE" });
    } catch (e) {
      // 范围下仍有记忆：服务端 409 带条数——点名条数而不是甩一行协议错误
      if (Number.isInteger(e.body?.memories)) throw new Error(t("team.project.del.refused", { n: e.body.memories }));
      throw e;
    }
    message(t("team.project.del.done"));
    await refresh();
  });
  restore();
}

/* ---------- 团队：新建 / 编辑信息 / 删除 ---------- */

function openTeamForm(row) {
  const taken = (code) => (state.teams.some((x) => codeOf(x.team) === code.trim())
    ? fieldTaken(t("team.f.code")) : "");
  // 团队的可见性是旗下项目可见性的上限：仍有内部项目就不能改私有
  const ceiling = (slugs) => t("team.edit.ceiling", {
    projects: slugs.map((s) => esc(projectName(s))).join(listSep()),
  });
  modalForm({
    title: row ? t("team.edit.title") : t("team.new.title"),
    fields: [
      { name: "code", label: t("team.f.code"), addon_before: "team:", required: true,
        value: row ? codeOf(row.team) : "", disabled: !!row, placeholder: t("team.ph.code"),
        validate: row ? undefined : (v) => codeCheck(v, taken) },
      { name: "name", label: t("team.f.name"), required: true, value: row?.name ?? "", placeholder: t("team.ph.name") },
      { name: "visibility", label: t("team.f.visibility"), type: "select",
        value: row?.visibility ?? "internal", options: VIS_OPTIONS, hint: t("team.hint.vis"),
        validate: row ? (v) => {
          if (v !== "private") return "";
          const open = projectsOf(row.team).filter((p) => p.visibility !== "private").map((p) => p.project);
          return open.length ? ceiling(open) : "";
        } : undefined },
      { name: "note", label: t("team.f.note"), type: "textarea", rows: 3,
        value: row?.note ?? "", placeholder: t("team.ph.note") },
    ],
    onSubmit: async (v, h) => {
      if (row) {
        try {
          await api(`/api/teams/${enc(row.team)}`, {
            method: "PUT", body: JSON.stringify({ name: v.name.trim(), visibility: v.visibility, note: v.note.trim() }),
          });
        } catch (e) {
          // 页面不知道的内部项目（别处刚建）：先把清单读回来才叫得出名字（弹框开着，不经加载助手——读回来直接并入）
          if (!Array.isArray(e.body?.violations)) throw e;
          const lists = await fetchLists().catch(() => null);
          if (lists) Object.assign(state, lists);
          h.setFieldError("visibility", ceiling(e.body.violations.map((x) => x.project)));
          renderAll();
          return;
        }
        message(t("team.edit.done"));
      } else {
        const r = await api("/api/teams", {
          method: "POST",
          body: JSON.stringify({ code: v.code.trim(), name: v.name.trim(), visibility: v.visibility, note: v.note.trim() }),
        });
        // 当场选中：留给清单落地时兑现（见 wantedTeam）
        wantedTeam = r.team;
        message(t("team.new.done", { name: esc(v.name.trim()) }));
      }
      h.close();
      await refresh(focusOf());
    },
  });
}

async function deleteTeam(row, btn) {
  if (!(await confirmAction({
    title: t("team.del.title"),
    body: t("team.del.body", { team: esc(teamName(row.team)) }),
    danger: true, okText: t("team.btn.delete"),
  }))) return;
  // 确认之后 DELETE 在途期间按钮进 busy——不再可点；出错路径（409 带项目清单等经 guard 出横幅）同样恢复
  const restore = busy(btn);
  try {
    await guard(async () => {
      try {
        await api(`/api/teams/${enc(row.team)}`, { method: "DELETE" });
      } catch (e) {
        // 仍被项目引用：服务端 409 带项目清单——点名项目名称
        if (Array.isArray(e.body?.projects)) {
          throw new Error(t("team.del.refused", { projects: e.body.projects.map((s) => esc(projectName(s))).join(listSep()) }));
        }
        throw e;
      }
      message(t("team.del.done"));
      // 不预置 state.team：清单落地时「被删掉的团队回落到首个」自会换掉它（预置成空会让重取入口那次重渲染没有当前团队）
      await refresh();
    });
  } finally {
    restore();
  }
}

/* ---------- 事件（委托在页面上，重画后不用重新绑定） ---------- */

async function run(b) {
  if (b.id === "btn-new-team" || b.dataset.act === "new-team") return openTeamForm(null);
  if (b.dataset.act === "edit-team") return openTeamForm(curTeam());
  if (b.dataset.act === "delete-team") return deleteTeam(curTeam(), b);
  if (b.id === "btn-add-members") return openAddMembers();
  if (b.id === "btn-remove-members") return removeMembers([...state.selected]);
  if (b.id === "btn-m-reset" || b.id === "btn-p-reset") {
    const member = b.id === "btn-m-reset";
    if (member) state.mFilter = { q: "", role: "" };
    else state.pFilter.q = "";
    const form = $(member ? "m-toolbar" : "p-toolbar");
    form.elements.q.value = "";
    if (member) form.elements.role.value = "";
    (member ? paintMemberRows : paintProjectRows)();
    form.elements.q.focus();
    return;
  }
  if (b.dataset.edit !== undefined) {
    const m = memberRow(b.dataset.edit);
    if (m) return openMemberForm(m);
  }
  if (b.dataset.del !== undefined) return removeMembers([b.dataset.del]);
  if (b.id === "btn-new-project") return openProjectForm(null);
  if (b.dataset.editp !== undefined) {
    const p = projectRow(b.dataset.editp);
    if (p) return openProjectForm(p);
  }
  if (b.dataset.detach !== undefined) return detachProject(b.dataset.detach, b);
  if (b.dataset.delp !== undefined) return deleteProject(b.dataset.delp, b);
  if (b.dataset.act === "retry") {
    if (await reload({ fromUrl: true })) return loadCounts();
    return;
  }
  if (b.dataset.act === "retry-members") {
    if (await loadMembers({ keep: true })) renderPanel();
    return;
  }
  if (b.dataset.act === "toggle-note") {
    state.noteOpen = !state.noteOpen;
    return syncNoteClamp();
  }
}

app.body.addEventListener("click", async (ev) => {
  const teamBtn = ev.target.closest(".lt-teamlist [data-team]");
  if (teamBtn) return switchTeam(teamBtn.dataset.team);
  const tabBtn = ev.target.closest(".lt-tabs [data-tab]");
  if (tabBtn) return switchTab(tabBtn.dataset.tab);
  const b = ev.target.closest("[data-act], [data-edit], [data-del], [data-editp], [data-detach], [data-delp], #btn-add-members, #btn-remove-members, #btn-new-team, #btn-new-project, #btn-m-reset, #btn-p-reset");
  if (!b || b.disabled) return;
  try {
    await run(b);
  } catch (e) {
    banner(e.message);
  }
});

app.body.addEventListener("change", (ev) => {
  const el = ev.target;
  const cb = el.closest?.('#panel input[type="checkbox"]');
  if (cb) {
    if (cb.id === "sel-all") filteredMembers().forEach((m) => (cb.checked ? state.selected.add(m.user) : state.selected.delete(m.user)));
    else if (cb.dataset.sel) cb.checked ? state.selected.add(cb.dataset.sel) : state.selected.delete(cb.dataset.sel);
    else return;
    for (const tr of app.body.querySelectorAll("#panel tr[data-user]")) {
      tr.classList.toggle("selected", state.selected.has(tr.dataset.user));
    }
    syncMemberHead();
    return;
  }
  if (el.matches?.("#m-toolbar [name=role]")) {
    state.mFilter.role = el.value;
    paintMemberRows();
  }
});

// 筛选输入即筛：数据都在内存里，不必再点搜索；只换行，输入框不重建
app.body.addEventListener("input", (ev) => {
  if (ev.target.matches?.("#m-toolbar [name=q]")) {
    state.mFilter.q = ev.target.value;
    paintMemberRows();
  } else if (ev.target.matches?.("#p-toolbar [name=q]")) {
    state.pFilter.q = ev.target.value;
    paintProjectRows();
  }
});

// 搜索框里回车：筛选已生效，只拦掉表单提交
app.body.addEventListener("submit", (ev) => {
  if (ev.target.matches?.("#m-toolbar, #p-toolbar")) ev.preventDefault();
});

async function start() {
  if (await reload({ fromUrl: true })) return loadCounts();
}
renderAll(); // 先出骨架，数据到位后分区重画
start();
refetchOnReturn(reload); // 回到本页（bfcache 恢复 / 切回标签页 / 网络恢复）时重验：走后台——没成功加载过的页面照首载分支重跑，见 common.js
