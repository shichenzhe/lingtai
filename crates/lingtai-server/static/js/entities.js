// 实体管理面（M100）：scope/q 清单 + 行展开详情（别名 provenance/关系）
// + 人工补链 / 拆链（误合并纠错）。数据面：/api/entities 四端点
//（Reader 读 / Writer 补链 / Admin 拆链——门在服务端，UI 按响应呈现）。
import { $, api, esc, fmtAt, init, message, confirmAction, busy, loadScopeNames, loadView, scopeDatalistHtml, refetchOnReturn } from "./common.js";
import { t } from "./i18n.js";

const state = { rows: [], total: 0, loading: false, loadError: null };
const filters = { scope: "", q: "" };
let expanded = null; // 展开行的实体 id（详情按需拉取）

const app = init({
  active: "/app/entities", area: t("nav.group.work"), crumb: t("nav.entities"),
  title: t("nav.entities"),
});
const { guard, load } = app;

const srcTag = (s) => String(s ?? "").startsWith("human")
  ? `<span class="lt-tag green">${t("ent.tag.human")}</span>`
  : `<span class="lt-tag gold">${esc(s ?? "")}</span>`;

// 展开的行详情不在 state 里（按需取回、写进当时的占位）——重读会把那一行重画成占位转圈：列表落地之后照原样重取详情；这一次
// 重读失败（记下的错误对象换了）、或那一行已不在清单里，就把占位收起（旧行与横幅照留）；401 / 过期完成不落地，展开态不动。
// 回到本页（bfcache 恢复 / 切回标签页 / 网络恢复）时起的后台重验数据没变时不重画（助手回 "same"），那一块不动、详情也不重取——
// 除非屏上那一行还是占位：用户发起的重读在途时恢复，那一次被顶成过期、不落地，占位没有人填。后台重验失败时展开的是完整详情卡
// 就留着它、那一块不重画（原因在横幅里）；屏上还是占位的才收起
async function reload({ background } = {}) {
  const open = expanded;
  const err0 = state.loadError;
  const params = new URLSearchParams();
  if (filters.scope.trim()) params.set("scope", filters.scope.trim());
  if (filters.q.trim()) params.set("q", filters.q.trim());
  const landed = await load(state, render, async () => {
    const [r] = await Promise.all([api(`/api/entities?${params}`), loadScopeNames()]);
    return { rows: r.items ?? [], total: r.total ?? 0 };
  });
  if (!open || expanded !== open) return;
  if (landed === true && state.rows.some((e) => e.id === open)) await openDetail(open);
  else if (landed === "same" && detailPending(open)) await openDetail(open);
  else if (landed === true || (state.loadError !== err0 && (!background || detailPending(open)))) { expanded = null; render(); }
}

async function toggleDetail(id) {
  if (expanded === id) { expanded = null; render(); return; }
  expanded = id;
  render();
  await openDetail(id);
}

// 往展开行的占位里取详情（不动展开态——行点击的 toggleDetail 与列表重读落地之后都走这里）
async function openDetail(id) {
  const holder = document.querySelector(`tr[data-detail="${CSS.escape(id)}"] > td`);
  if (!holder) return;
  const params = new URLSearchParams();
  if (filters.scope.trim()) params.set("scope", filters.scope.trim());
  try {
    const d = await api(`/api/entities/${encodeURIComponent(id)}?${params}`);
    holder.innerHTML = detailHtml(d);
    wireDetail(d);
    wireGraph(d);
  } catch (e) {
    holder.innerHTML = `<div class="lt-empty">${esc(e.message)}</div>`;
  }
}
// 展开行的详情到没到：占位格子里还画着转圈就是没到（入口重画画的是占位，openDetail 落地之后换成卡片）
const detailPending = (id) => !!document.querySelector(`tr[data-detail="${CSS.escape(id)}"] > td > .lt-spinmask`);

function detailHtml(d) {
  const aliases = d.aliases?.length
    ? d.aliases.map((a) => `
      <tr><td class="strong">${esc(a.alias)}</td>
        <td>${srcTag(a.source)}</td>
        <td class="text-body-3">${esc(fmtAt(a.created_at))}</td>
        <td class="ta-r"><button class="lt-btn sm danger" data-unlink="${esc(a.alias)}">${t("ent.unlink")}</button></td>
      </tr>`).join("")
    : `<tr><td colspan="4"><div class="lt-empty">${t("ent.noalias")}</div></td></tr>`;
  const rels = d.relations?.length
    ? d.relations.map((r) => `
      <tr><td class="strong">${esc(r.predicate)}</td>
        <td>${esc(r.src === d.id ? "→" : "←")}</td>
        <td>${esc(r.src === d.id ? r.dst : r.src)}</td>
        <td class="text-body-3">${r.source_memory ? `${t("ent.src")} ${esc(r.source_memory.title || r.source_memory.id)}（${esc(r.source_memory.status)}）` : "—"}</td>
      </tr>`).join("")
    : `<tr><td colspan="4"><div class="lt-empty">${t("ent.norel")}</div></td></tr>`;
  // R7-F 邻域子图（只读一跳）：有 relations 才渲染图区——无邻居降级
  // 现有列表形态（降级铁则同构）；cytoscape UMD 全局（vendor 单文件，
  // 零构建哲学）
  const graph = d.relations?.length
    ? `<div class="lt-card-head"><span>${t("ent.graph.title")}</span></div>
  <div id="ent-graph" style="height:320px; border:1px solid var(--ant-split); border-radius:8px; overflow:hidden"></div>`
    : "";
  return `
<div class="lt-card-body">
  <form class="lt-toolbar" data-add>
    <div class="lt-field grow"><label>${t("ent.add.label")}</label>
      <input class="lt-input" name="alias" placeholder="${t("ent.add.ph")}"></div>
    <button class="lt-btn primary" type="submit">${t("ent.add")}</button>
  </form>
  <div class="lt-card-head"><span>${t("ent.alias.h")}</span></div>
  <div class="lt-tablewrap"><table class="lt-table"><thead>
    <tr><th>${t("ent.h.alias")}</th><th>${t("ent.h.source")}</th><th>${t("ent.h.created")}</th><th></th></tr>
  </thead><tbody>${aliases}</tbody></table></div>
  <div class="lt-card-head"><span>${t("ent.rel.h")}</span></div>
  <div class="lt-tablewrap"><table class="lt-table"><thead>
    <tr><th>${t("ent.h.predicate")}</th><th>${t("ent.h.dir")}</th><th>${t("ent.h.peer")}</th><th>${t("ent.h.srcmem")}</th></tr>
  </thead><tbody>${rels}</tbody></table></div>
  ${graph}
</div>`;
}

// R7-F：只读邻域子图——点=本实体+一跳邻居，边=predicate（指向可见）；
// 节点点击 = 展开对应实体行详情（实体无独立详情页，行内展开即导航）。
// cytoscape 缺席（vendor 文件缺失/被剥离）静默降级：图区留白、表格仍在。
function wireGraph(d) {
  const el = document.getElementById("ent-graph");
  if (!el || !d.relations?.length || typeof window.cytoscape !== "function") return;
  const peers = new Map([[d.id, { name: d.name }]]);
  for (const r of d.relations) {
    for (const id of [r.src, r.dst]) {
      if (!id) continue;
      const rowName = state.rows.find((e) => e.id === id)?.name;
      peers.set(id, { name: id === d.id ? d.name : (rowName ?? id) });
    }
  }
  const nodes = [...peers.entries()].map(([id, p]) => ({
    data: { id, label: p.name },
    ...(id === d.id ? { classes: "self" } : {}),
  }));
  const seen = new Set();
  const edges = d.relations
    .filter((r) => {
      const k = `${r.src}|${r.predicate}|${r.dst}`;
      if (seen.has(k)) return false;
      seen.add(k);
      return true;
    })
    .map((r) => ({ data: { source: r.src, target: r.dst, label: r.predicate } }));
  const cy = window.cytoscape({
    container: el,
    elements: [...nodes, ...edges],
    style: [
      { selector: "node", style: {
        label: "data(label)", "background-color": "#6366f1", color: "#1f2329",
        "font-size": 11, "text-valign": "bottom", "text-margin-y": 4,
        padding: 8, shape: "round-rectangle", "border-width": 1,
        "border-color": "#c9ccd4",
      } },
      { selector: "node.self", style: {
        "background-color": "#1667ff", color: "#1667ff", "font-weight": "bold",
      } },
      { selector: "edge", style: {
        label: "data(label)", "font-size": 9, color: "#8a8f99",
        "curve-style": "bezier", "target-arrow-shape": "triangle",
        "arrow-scale": 0.9, width: 1.4, "line-color": "#c9ccd4",
        "target-arrow-color": "#c9ccd4", "text-background-color": "#fff",
        "text-background-opacity": 1, "text-background-padding": 2,
      } },
    ],
    layout: { name: "cose", animate: false, padding: 24, nodeOverlap: 12 },
    wheelSensitivity: 0.2,
  });
  cy.nodes().on("tap", (ev) => {
    const id = ev.target.id();
    if (id === d.id) return;
    const row = document.querySelector(`tr.rowlink[data-id="${CSS.escape(id)}"]`);
    if (row) { row.scrollIntoView({ block: "center" }); toggleDetail(id); }
  });
}

function wireDetail(d) {
  const holder = document.querySelector(`tr[data-detail="${CSS.escape(d.id)}"] > td`);
  if (!holder) return;
  const form = holder.querySelector("form[data-add]");
  if (form) form.onsubmit = async (ev) => {
    ev.preventDefault();
    const alias = String(new FormData(ev.target).get("alias") ?? "").trim();
    if (!alias) return;
    const restore = busy(form.querySelector("button[type=submit]"));
    await guard(async () => {
      await api(`/api/entities/${encodeURIComponent(d.id)}/aliases${scopeQ()}`, {
        method: "POST", body: JSON.stringify({ alias }),
      });
      message(t("ent.add.done"));
      await reload();
      await toggleDetail(d.id);
    });
    restore();
  };
  for (const b of holder.querySelectorAll("button[data-unlink]")) {
    b.onclick = async () => {
      const alias = b.dataset.unlink;
      if (!(await confirmAction({
        title: t("ent.unlink.title"),
        body: t("ent.unlink.body", { alias: esc(alias) }),
        danger: true, okText: t("ent.unlink"),
      }))) return;
      const restore = busy(b);
      await guard(async () => {
        await api(
          `/api/entities/${encodeURIComponent(d.id)}/aliases/${encodeURIComponent(alias)}${scopeQ()}`,
          { method: "DELETE" },
        );
        message(t("ent.unlink.done"));
        await reload();
        await toggleDetail(d.id);
      });
      restore();
    };
  }
}

const scopeQ = () => (filters.scope.trim() ? `?scope=${encodeURIComponent(filters.scope.trim())}` : "");

function render() {
  const rows = state.rows.length
    ? state.rows.map((e) => `
      <tr class="rowlink" data-id="${esc(e.id)}" title="${t("ent.rowdetail")}">
        <td class="strong">${esc(e.name)}</td>
        <td>${e.type ? `<span class="lt-tag default">${esc(e.type)}</span>` : `<span class="lt-tag default">—</span>`}</td>
        <td>${e.aliases?.length ?? 0}</td>
        <td>${e.degree ?? 0}</td>
        <td class="text-body-3" style="white-space:nowrap">${esc(fmtAt(e.created_at))}</td>
      </tr>
      ${expanded === e.id
        ? `<tr data-detail="${esc(e.id)}"><td colspan="5"><div class="lt-spinmask"><span class="lt-spin"></span></div></td></tr>`
        : ""}`)
      .join("")
    : `<tr><td colspan="5"><div class="lt-empty">${t("ent.empty")}</div></td></tr>`;

  const pending = loadView(state, `<div class="lt-card lt-spinmask"><div class="lt-card-body">
        <div class="skeleton" style="width:60%"></div>
        <div class="skeleton" style="width:92%"></div>
      </div><span class="lt-spin"></span></div>`);
  if (pending) { $("page-body").innerHTML = pending; return; }
  $("page-body").innerHTML = `
<div class="lt-card">
  <div class="lt-card-head"><span>${t("ent.list.title")}</span>
    <span class="extra lt-tag default no-dot">${t("ent.count", { n: esc(state.total) })}</span></div>
  <form id="toolbar" class="lt-toolbar">
    <div class="lt-field"><label>${t("ent.f.scope")}</label>
      <input class="lt-input" name="scope" value="${esc(filters.scope)}" placeholder="${t("ent.ph.scope")}"
        list="scope-options" autocomplete="off">${scopeDatalistHtml("scope-options")}</div>
    <div class="lt-field grow"><label>${t("ent.f.q")}</label>
      <input class="lt-input" name="q" value="${esc(filters.q)}" placeholder="${t("ent.ph.q")}"></div>
    <button class="lt-btn primary" type="submit">${t("ent.search")}</button>
  </form>
  <div class="lt-card-body p0"><div class="lt-tablewrap"><table class="lt-table">
    <thead><tr><th>${t("ent.h.name")}</th><th>${t("ent.h.type")}</th><th>${t("ent.h.aliases")}</th>
      <th>${t("ent.h.degree")}</th><th>${t("ent.h.created")}</th></tr></thead>
    <tbody>${rows}</tbody></table></div></div>
</div>`;

  const tb = $("toolbar");
  if (tb) tb.onsubmit = (ev) => {
    ev.preventDefault();
    const f = new FormData(ev.target);
    filters.scope = String(f.get("scope") ?? "");
    filters.q = String(f.get("q") ?? "");
    expanded = null;
    reload();
  };

  for (const tr of document.querySelectorAll("tr.rowlink")) {
    tr.onclick = () => toggleDetail(tr.dataset.id);
  }
}

reload();
refetchOnReturn(reload); // 回到本页（bfcache 恢复 / 切回标签页 / 网络恢复）时重验：走后台——没成功加载过的页面照首载分支重跑，见 common.js
