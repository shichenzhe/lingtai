// 实体管理面（M100）：scope/q 清单 + 行展开详情（别名 provenance/关系）
// + 人工补链 / 拆链（误合并纠错）。数据面：/api/entities 四端点
//（Reader 读 / Writer 补链 / Admin 拆链——门在服务端，UI 按响应呈现）。
import { $, api, esc, init, message, confirmAction, busy } from "./common.js";
import { t } from "./i18n.js";

const state = { rows: [], total: 0, loading: false };
const filters = { scope: "", q: "" };
let expanded = null; // 展开行的实体 id（详情按需拉取）

const app = init({
  active: "/app/entities", area: t("nav.group.work"), crumb: t("nav.entities"),
  title: t("nav.entities"),
});
const { guard } = app;

const fmtAt = (s) => String(s ?? "").slice(0, 19).replace("T", " ");
const srcTag = (s) => String(s ?? "").startsWith("human")
  ? `<span class="lt-tag green">${t("ent.tag.human")}</span>`
  : `<span class="lt-tag gold">${esc(s ?? "")}</span>`;

async function reload() {
  state.loading = true;
  render();
  const params = new URLSearchParams();
  if (filters.scope.trim()) params.set("scope", filters.scope.trim());
  if (filters.q.trim()) params.set("q", filters.q.trim());
  await guard(async () => {
    const r = await api(`/api/entities?${params}`);
    state.rows = r.items ?? [];
    state.total = r.total ?? 0;
    state.loading = false;
    render();
  });
  if (state.loading) state.loading = false;
}

async function toggleDetail(id, td) {
  if (expanded === id) { expanded = null; render(); return; }
  expanded = id;
  render();
  const holder = document.querySelector(`tr[data-detail="${CSS.escape(id)}"] > td`);
  if (!holder) return;
  const params = new URLSearchParams();
  if (filters.scope.trim()) params.set("scope", filters.scope.trim());
  try {
    const d = await api(`/api/entities/${encodeURIComponent(id)}?${params}`);
    holder.innerHTML = detailHtml(d);
    wireDetail(d);
  } catch (e) {
    holder.innerHTML = `<div class="lt-empty">${esc(e.message)}</div>`;
  }
}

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
</div>`;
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

  $("page-body").innerHTML = state.loading
    ? `<div class="lt-card lt-spinmask"><div class="lt-card-body">
        <div class="skeleton" style="width:60%"></div>
        <div class="skeleton" style="width:92%"></div>
      </div><span class="lt-spin"></span></div>`
    : `
<div class="lt-card">
  <div class="lt-card-head"><span>${t("ent.list.title")}</span>
    <span class="extra lt-tag default no-dot">${t("ent.count", { n: esc(state.total) })}</span></div>
  <form id="toolbar" class="lt-toolbar">
    <div class="lt-field"><label>${t("ent.f.scope")}</label>
      <input class="lt-input" name="scope" value="${esc(filters.scope)}" placeholder="${t("ent.ph.scope")}"></div>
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
