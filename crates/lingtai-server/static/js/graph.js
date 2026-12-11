// 记忆图谱页（/app/graph?seed=&hops=1|2&scope=）：种子记忆的图谱邻域。
// 数据面：GET /api/memories/{id}（种子元数据 + 种子本体可见性门——不可见
// 即 403/404，标题不外泄）；GET /api/graph（邻域子图，行级可见第二道）。
// 渲染：cytoscape 同心环布局（种子居中、跳数成环），边粗细/深浅映射
// weight；vendor 缺席降级为关系列表（信息不丢）。
import { $, api, esc, init, loadScopeNames, scopeDatalistHtml, scopeHtml, scopeLabel } from "./common.js";
import { t } from "./i18n.js";

const state = { seed: "", hops: 1, scope: "", effective: "", mem: null, sub: null, loading: false };
const form = { seed: "", hops: "1", scope: "" }; // 工具栏输入态（独立于已生效的查询态）
// 节点悬停浮层用本地化名称（类型 / 状态线值不出界面）
const TYPE_TEXT = {
  episodic: t("search.type.episodic"), semantic: t("search.type.semantic"),
  procedural: t("search.type.procedural"), feedback: t("search.type.feedback"), user: t("search.type.profile"),
};
const STATUS_TEXT = {
  active: t("mem.status.active"), pending: t("mem.status.pending"),
  conflict: t("mem.status.conflict"), archived: t("mem.status.archived"),
};

// 节点标签上限（码点数）：超长截断加省略号，完整标题留给悬停浮层
const LABEL_MAX = 12;
const shortLabel = (s) => {
  const cps = [...s];
  return cps.length > LABEL_MAX ? `${cps.slice(0, LABEL_MAX - 1).join("")}…` : s;
};
let cy = null; // 当前 cytoscape 实例（重渲染前销毁——见 render）
let seq = 0; // 请求序号：load() 每次领取，晚到的旧响应据此弃置

const app = init({
  active: "/app/graph", area: t("nav.group.work"), crumb: t("nav.graph"),
  title: t("nav.graph"),
});
const { guard } = app;

// URL-as-state：载入时初始化查询态，查询生效时 replaceState 同步
// （分享/刷新不丢，页内动作不产生历史条目）
function loadUrl() {
  const p = new URLSearchParams(location.search);
  state.seed = (p.get("seed") ?? "").trim();
  state.hops = p.get("hops") === "2" ? 2 : 1;
  state.scope = (p.get("scope") ?? "").trim();
  Object.assign(form, { seed: state.seed, hops: String(state.hops), scope: state.scope });
}

function syncUrl() {
  const qs = new URLSearchParams();
  if (state.seed) qs.set("seed", state.seed);
  if (state.hops !== 1) qs.set("hops", String(state.hops));
  if (state.scope) qs.set("scope", state.scope);
  history.replaceState(null, "", qs.toString() ? `?${qs}` : location.pathname);
}

async function load() {
  const my = ++seq;
  const stale = () => my !== seq;
  state.mem = null;
  state.sub = null;
  if (!state.seed) {
    syncUrl();
    await loadScopeNames(); // 工具栏的范围建议清单就位后再出
    render();
    return;
  }
  state.loading = true;
  syncUrl();
  render();
  await guard(async () => {
    try {
      const mem = await api(`/api/memories/${encodeURIComponent(state.seed)}`);
      if (stale()) return;
      state.mem = mem;
      // 查询范围：显式 scope 优先，缺省取种子记忆自身 scope（邻域在种子
      // 所在范围内展开；服务端仍按该 scope 做 Reader 门与行级可见过滤）
      state.effective = state.scope || mem.scope;
      const qs = new URLSearchParams({ seed: state.seed, hops: String(state.hops), scope: state.effective });
      const [sub] = await Promise.all([api(`/api/graph?${qs}`), loadScopeNames()]);
      if (stale()) return;
      state.sub = sub;
      state.loading = false;
      render();
    } catch (e) {
      if (!stale()) throw e; // 被取代的旧链：其错误不盖在新结果上
    }
  });
  // 失败也离开骨架态（工具栏可改条件重查）；被取代的旧链不动现态
  if (!stale() && state.loading) {
    state.loading = false;
    render();
  }
}

// 种子 → 跳数（0/1/2）：边集上的 BFS（深度 ≤ 2，与邻域跳数钳制同源）；
// 未可达的 id（理论不可达——后端装配即邻域）由调用方按外环兜底。
function hopsOf(seed, edges) {
  const adj = new Map();
  const link = (a, b) => {
    if (!adj.has(a)) adj.set(a, []);
    adj.get(a).push(b);
  };
  for (const e of edges) {
    link(e.src, e.dst);
    link(e.dst, e.src);
  }
  const hop = new Map([[seed, 0]]);
  let frontier = [seed];
  for (let d = 1; d <= 2 && frontier.length; d++) {
    const next = [];
    for (const id of frontier) {
      for (const nb of adj.get(id) ?? []) {
        if (!hop.has(nb)) {
          hop.set(nb, d);
          next.push(nb);
        }
      }
    }
    frontier = next;
  }
  return hop;
}

// 图模型：种子 + 子图节点（按 id 升序，布局输入确定性）+ 边端点兜底节点
function graphModel() {
  const m = state.mem;
  const edges = state.sub?.edges ?? [];
  const hop = hopsOf(m.id, edges);
  const byId = new Map();
  const add = (id, title, scope, type, status, h) =>
    byId.set(id, {
      id, title: title || id, label: shortLabel(title || id), scope, type, status, hop: h,
    });
  add(m.id, m.title?.trim() || m.id, m.scope, m.type, m.status, 0);
  for (const n of state.sub?.nodes ?? []) {
    if (n.id !== m.id) add(n.id, n.title?.trim() || n.id, n.scope, n.type, n.status, hop.get(n.id) ?? 2);
  }
  // 边端点不在节点表时补节点（防渲染库静默丢边）
  for (const e of edges) {
    for (const id of [e.src, e.dst]) {
      if (!byId.has(id)) add(id, id, "", "", "", hop.get(id) ?? 2);
    }
  }
  const nodes = [...byId.values()].sort((a, b) => a.id.localeCompare(b.id));
  return { nodes, edges };
}

function listHtml(nodes, edges) {
  const name = new Map(nodes.map((n) => [n.id, n.title])); // 降级列表无版面约束，给完整标题
  return `<div class="lt-tablewrap"><table class="lt-table">
    <thead><tr><th>${t("gph.h.src")}</th><th>${t("gph.h.dst")}</th>
      <th>${t("gph.h.weight")}</th><th>${t("gph.h.reason")}</th></tr></thead>
    <tbody>${edges.map((e) => `<tr>
      <td class="strong">${esc(name.get(e.src) ?? e.src)}</td>
      <td class="strong">${esc(name.get(e.dst) ?? e.dst)}</td>
      <td class="text-body-3">${esc(Number(e.weight).toFixed(2))}</td>
      <td>${esc(e.reason)}</td></tr>`).join("")}</tbody></table></div>`;
}

// 邻域图：同心环布局（种子居中、1 跳内环、2 跳外环，环半径随环内节点数
// 自适应防重叠）；配色取主题变量（随浅/深主题）；节点点击 = 以该节点为
// 新种子展开；悬停出完整元数据/reason
function wireGraph() {
  const el = $("gph-canvas");
  if (!el) return;
  const { nodes, edges } = graphModel();
  if (typeof window.cytoscape !== "function") {
    el.outerHTML = `<p class="lt-hint">${t("gph.nocy")}</p>${listHtml(nodes, edges)}`;
    return;
  }
  const cssVar = (n) => getComputedStyle(document.documentElement).getPropertyValue(n).trim();
  const seedId = state.mem.id;
  cy = window.cytoscape({
    container: el,
    elements: [
      ...nodes.map((n) => ({ data: n, classes: n.hop === 0 ? "seed" : n.hop === 1 ? "hop1" : "hop2" })),
      ...edges.map((e, i) => ({
        data: { id: `e${i}`, source: e.src, target: e.dst, weight: e.weight, reason: e.reason },
      })),
    ],
    style: [
      // 节点 = 固定尺寸描边框（透明底，边从框下穿过）、标签居中在内；描边
      // 按跳数强调（越近越实）
      { selector: "node", style: {
        width: 132, height: 40, shape: "round-rectangle", "background-opacity": 0,
        "border-width": 1, "border-color": cssVar("--ant-text"),
        label: "data(label)", color: cssVar("--ant-text"), "font-size": 13,
        "text-valign": "center", "text-halign": "center",
        "text-wrap": "wrap", "text-max-width": 116, cursor: "pointer",
      } },
      { selector: "node.seed", style: {
        "border-width": 2, "border-color": cssVar("--ant-primary"),
        color: cssVar("--ant-primary"), "font-weight": "bold",
      } },
      { selector: "node.hop1", style: { "border-width": 1.5, "border-opacity": 0.8 } },
      { selector: "node.hop2", style: { "border-width": 1.2, "border-opacity": 0.55 } },
      { selector: "edge", style: {
        width: "mapData(weight, 0, 1, 1, 4)",
        "line-opacity": "mapData(weight, 0, 1, 0.25, 0.9)",
        "line-color": cssVar("--ant-text"), "curve-style": "haystack", "haystack-radius": 0,
      } },
    ],
    layout: {
      name: "concentric",
      // 分层：值随跳数递减，levelWidth 钉 1——cytoscape 只在「与本层首节点
      // 的值差 ≥ levelWidth」时开新层，而 levelWidth 缺省 = 最大度数/4
      // （随图浮动）：不钉则 1/2 跳同环，高度数枢纽下 1 跳还会塌进种子层
      concentric: (n) => 100 - (n.data("hop") ?? 2),
      levelWidth: () => 1,
      minNodeSpacing: 28, avoidOverlap: true, animate: false,
      startAngle: -Math.PI / 2, clockwise: true, padding: 24,
    },
    wheelSensitivity: 0.2,
  });
  const tip = document.createElement("div");
  tip.className = "gph-tip";
  el.appendChild(tip);
  const show = (ev, text) => {
    tip.textContent = text;
    tip.style.display = "block";
    const r = el.getBoundingClientRect();
    const x = Math.max(4, Math.min(ev.renderedPosition.x + 12, r.width - tip.offsetWidth - 4));
    const y = Math.max(4, Math.min(ev.renderedPosition.y + 12, r.height - tip.offsetHeight - 4));
    tip.style.left = `${x}px`;
    tip.style.top = `${y}px`;
  };
  const hide = () => { tip.style.display = "none"; };
  cy.on("mouseover", "edge", (ev) => show(ev, t("gph.edge.tip", {
    reason: ev.target.data("reason"), w: Number(ev.target.data("weight")).toFixed(2),
  })));
  cy.on("mouseover", "node", (ev) => {
    const d = ev.target.data();
    show(ev, `${d.title} · ${scopeLabel(d.scope)} · ${TYPE_TEXT[d.type] ?? d.type} · ${STATUS_TEXT[d.status] ?? d.status}`);
  });
  cy.on("mouseout", "edge node", hide);
  cy.nodes().on("tap", (ev) => {
    const id = ev.target.id();
    if (id === seedId) return;
    state.seed = id;
    form.seed = id;
    load();
  });
}

function render() {
  // 旧实例的渲染循环/监听随 destroy 释放；延迟到当前事件分发栈之外——
  // 换种子由旧实例的 tap 回调触发，就地销毁会让 cytoscape 回到已毁实例
  if (cy) {
    const oldCy = cy;
    cy = null;
    queueMicrotask(() => oldCy.destroy());
  }
  const toolbar = `
<div class="lt-card" style="margin-bottom:16px">
  <form id="gph-form" class="lt-toolbar">
    <div class="lt-field grow"><label>${t("gph.f.seed")}</label>
      <input class="lt-input" name="seed" value="${esc(form.seed)}" placeholder="${t("gph.ph.seed")}" autocomplete="off"></div>
    <div class="lt-field"><label>${t("gph.f.scope")}</label>
      <input class="lt-input" name="scope" value="${esc(form.scope)}" placeholder="${t("gph.ph.scope")}" autocomplete="off"
        list="scope-options">${scopeDatalistHtml("scope-options")}</div>
    <div class="lt-field"><label>${t("gph.f.hops")}</label>
      <select class="lt-select" name="hops">
        <option value="1"${form.hops === "1" ? " selected" : ""}>${t("gph.hops1")}</option>
        <option value="2"${form.hops === "2" ? " selected" : ""}>${t("gph.hops2")}</option>
      </select></div>
    <button class="lt-btn primary" type="submit">${t("gph.view")}</button>
  </form>
</div>`;

  let body;
  if (state.loading) {
    body = `<div class="lt-card lt-spinmask"><div class="lt-card-body">
      <div class="skeleton" style="width:60%"></div><div class="skeleton" style="width:92%"></div>
    </div><span class="lt-spin"></span></div>`;
  } else if (!state.seed) {
    body = `<div class="lt-card"><div class="lt-card-body">
      <p>${t("gph.prompt")}</p>
      <p><a href="/app/entities">${t("gph.entities.link")}</a></p>
    </div></div>`;
  } else if (state.mem) {
    const m = state.mem;
    const nodes = state.sub?.nodes ?? [];
    const edges = state.sub?.edges ?? [];
    const title = m.title?.trim() || (m.body ?? "").replace(/\s+/g, " ").slice(0, 60) || m.id;
    body = `
<div class="lt-card">
  <div class="lt-card-head"><span>${t("gph.nbr.h1")}</span>
    <span class="extra text-body-3">${t("gph.count", { n: nodes.length, m: edges.length })}</span></div>
  <div class="lt-card-body">
    <div class="mem-detail">
      <div class="kv"><span class="k">${t("gph.seed")}</span><span class="v">
        <a href="/app/memories/detail?id=${encodeURIComponent(m.id)}">${esc(title)}</a>
        · ${scopeHtml(state.effective, { code: true })} · ${state.hops === 2 ? t("gph.hops2") : t("gph.hops1")}</span></div>
    </div>
    ${edges.length
      ? `<p class="lt-hint">${t("gph.legend")}</p>
         <div id="gph-canvas" style="height:460px;margin-top:8px;position:relative;overflow:hidden;
           border:1px solid var(--ant-split); border-radius:8px"></div>`
      : `<div class="lt-empty">${t("gph.empty")}</div>`}
  </div>
</div>`;
  } else {
    // 查询失败（横幅已出）：仅工具栏，改条件重查
    body = "";
  }
  $("page-body").innerHTML = toolbar + body;

  $("gph-form").onsubmit = (ev) => {
    ev.preventDefault();
    const d = new FormData(ev.target);
    state.seed = String(d.get("seed") ?? "").trim();
    state.scope = String(d.get("scope") ?? "").trim();
    state.hops = d.get("hops") === "2" ? 2 : 1;
    Object.assign(form, { seed: state.seed, scope: state.scope, hops: String(state.hops) });
    load();
  };
  wireGraph();
}

loadUrl();
load();
