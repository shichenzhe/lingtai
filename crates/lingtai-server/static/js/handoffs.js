// 交接单（AntD 风格静态前端）：筛选 + 分页；行点击进独立详情页（流转操作在详情页）
// 数据面：GET /api/handoffs?direction&status；POST /api/handoffs（建单模态）
// 详情/流转 → /app/handoffs/detail?id=（独立路由页）
import { $, api, esc, fmtAt, init, message, modalForm, loadView, userHtml, refetchOnReturn } from "./common.js";
import { t } from "./i18n.js";

const state = { rows: [], loading: false, loadError: null };
const filters = { direction: "all", status: new Set(["pending", "accepted"]) };

const app = init({
  active: "/app/handoffs", area: t("common.area.default"), crumb: t("nav.handoffs"),
  title: t("nav.handoffs"),
  });
const { load } = app;

const STATUS_TAG = {
  pending: `<span class="lt-tag gold">${t("hdo.status.pending")}</span>`,
  accepted: `<span class="lt-tag blue">${t("hdo.status.accepted")}</span>`,
  done: `<span class="lt-tag green">${t("hdo.status.done")}</span>`,
  cancelled: `<span class="lt-tag default">${t("hdo.status.cancelled")}</span>`,
};

async function reload() {
  await load(state, render, async (signal) => {
    const qs = new URLSearchParams({ direction: filters.direction });
    if (filters.status.size) qs.set("status", [...filters.status].join(","));
    const [rows] = await Promise.all([api(`/api/handoffs?${qs}`, { signal }), app.people(signal)]);
    return { rows };
  });
}

function render() {
  const filterBar = `
<div class="lt-card" style="margin-bottom:16px">
  <div class="lt-card-body" style="padding:14px 20px">
    <form id="filter-form" class="lt-form" style="display:flex;gap:24px;flex-wrap:wrap;align-items:end">
      <div class="lt-field"><label>${t("hdo.f.direction")}</label>
        <select class="lt-select" name="direction">
          <option value="all"${filters.direction === "all" ? " selected" : ""}>${t("hdo.dir.all")}</option>
          <option value="in"${filters.direction === "in" ? " selected" : ""}>${t("hdo.dir.in")}</option>
          <option value="out"${filters.direction === "out" ? " selected" : ""}>${t("hdo.dir.out")}</option>
        </select></div>
      <div class="lt-field"><label>${t("hdo.f.status")}</label>
        <div style="display:flex;gap:12px;padding-top:6px">
          ${[["pending", t("hdo.status.pending")], ["accepted", t("hdo.status.accepted")],
             ["done", t("hdo.status.done")], ["cancelled", t("hdo.status.cancelled")]]
            .map(([v, name]) => `<label style="display:flex;gap:4px;align-items:center;white-space:nowrap">
              <input type="checkbox" name="status" value="${v}"${filters.status.has(v) ? " checked" : ""}> ${name}</label>`).join("")}
        </div></div>
      <div class="lt-field"><button class="lt-btn primary" type="submit">${t("hdo.search")}</button>
        <button class="lt-btn" type="button" id="btn-reset" style="margin-left:8px">${t("hdo.reset")}</button></div>
    </form>
  </div>
</div>`;

  const table = state.rows.length
    ? `<div class="lt-tablewrap"><table class="lt-table">
      <thead><tr><th>${t("hdo.h.id")}</th><th>${t("hdo.h.fromto")}</th>
        <th>${t("hdo.h.status")}</th><th>${t("hdo.h.summary")}</th><th>${t("hdo.h.created")}</th><th>${t("hdo.h.closed")}</th></tr></thead>
      <tbody>${state.rows.map((h) => `
        <tr class="rowlink" data-x="${esc(h.id)}" title="${t("hdo.rowdetail")}">
          <td><code>${esc(h.id.slice(0, 16))}</code></td>
          <td style="white-space:nowrap">${userHtml(h.from_user)} <span class="text-body-3">→</span> ${toTargetHtml(h)}</td>
          <td>${STATUS_TAG[h.status] ?? esc(h.status)}</td>
          <td style="max-width:300px; overflow:hidden; text-overflow:ellipsis; white-space:nowrap">
            ${esc(firstLine(h.note?.state)) || t("hdo.emptycell")}</td>
          <td class="text-body-3" style="white-space:nowrap">${esc(fmtAt(h.created_at, "—"))}</td>
          <td class="text-body-3" style="white-space:nowrap">${esc(fmtAt(h.closed_at, "—"))}</td>
        </tr>`).join("")}
      </tbody></table></div>`
    : `<div class="lt-empty"><svg viewBox="0 0 64 48"><ellipse cx="32" cy="24" rx="28" ry="17"/>
       <path d="M8 31c5-3 12-4.5 24-4.5S51 28 56 31"/></svg>${t("hdo.empty")}</div>`;

  const pending = loadView(state, `<div class="lt-card lt-spinmask"><div class="lt-card-body">
        <div class="skeleton" style="width:60%"></div>
        <div class="skeleton" style="width:92%"></div>
        <div class="skeleton" style="width:74%"></div>
      </div><span class="lt-spin"></span></div>`);
  if (pending) { $("page-body").innerHTML = pending; return; }
  $("page-body").innerHTML = `${filterBar}
<div class="lt-card"><div class="lt-card-body p0">${table}</div></div>`;

  const rst = $("btn-reset");
  if (rst) rst.onclick = () => {
    filters.direction = "all";
    filters.status = new Set(["pending", "accepted"]);
    reload();
  };
  const form = $("filter-form");
  if (form) form.onsubmit = (ev) => {
    ev.preventDefault();
    const f = new FormData(ev.target);
    filters.direction = f.get("direction") ?? "all";
    filters.status = new Set(f.getAll("status").map(String));
    reload();
  };
  for (const tr of document.querySelectorAll("tr.rowlink")) {
    tr.onclick = () => { location.href = `/app/handoffs/detail?id=${encodeURIComponent(tr.dataset.x)}`; };
  }
}

const firstLine = (v) => {
  if (typeof v === "string") return v.split("\n")[0].trim();
  if (Array.isArray(v)) return v.map(String).join("；").slice(0, 80);
  return v == null ? "" : JSON.stringify(v).slice(0, 80);
};

// 受赠目标：池单（to_team 有值）显示 team: 短码 + 池标记（认领后 to_user
// 物化但池单出身标记保留）；定向单照旧 userHtml 出姓名
const toTargetHtml = (h) => h.to_team
  ? `<b>${esc(h.to_team.replace(/^team:/, ""))}</b> <span class="lt-tag default">${t("hdo.list.pool")}</span>`
  : `<b>${userHtml(h.to_user)}</b>`;

/* ---------- 建单模态（页头按钮触发） ---------- */

async function openCreate() {
  // 团队池下拉数据源 /api/me/teams 属 me 面：鉴权关闭形态无身份恒 401——先问身份，
  // 无身份就不取，省一次注定失败的读（peersNames 同法；api() 读答 401 时自己会先探
  // 身份面，不会再去 /login）；失败 / 无身份 / 零团队一律降级为仅占位项，不挡建单
  // 模态（to_user 与 to_team 都留空 = serve 缺省物化，多团队的 400 文案走表单错误管道显示）
  const teams = (await app.selfFace) === "off"
    ? []
    : await api("/api/me/teams").then((r) => (Array.isArray(r?.teams) ? r.teams : [])).catch(() => []);
  const teamOpts = [
    ["", t("hdo.ph.toteam")],
    ...teams.map((x) => [x.team, String(x.team ?? "").replace(/^team:/, "")]),
  ];
  modalForm({
    title: t("hdo.new.title"),
    fields: [
      { name: "to_user", label: t("hdo.f.to_user"), placeholder: t("hdo.ph.touser") },
      { name: "to_team", label: t("hdo.f.to_team"), type: "select", options: teamOpts },
      { name: "to_machine", label: t("hdo.f.to_machine"), placeholder: t("hdo.ph.optional") },
      { name: "to_agent", label: t("hdo.f.to_agent"), placeholder: t("hdo.ph.optional") },
      { name: "parent", label: t("hdo.f.parent"), placeholder: t("hdo.ph.parent") },
      { name: "state", label: t("hdo.f.state"), type: "textarea", required: true, rows: 2 },
      { name: "decisions", label: t("hdo.f.decisions"), type: "textarea", required: true, rows: 2 },
      { name: "next_steps", label: t("hdo.f.next"), type: "textarea", required: true, rows: 2 },
      { name: "pitfalls", label: t("hdo.f.pitfalls"), type: "textarea", required: true, rows: 2 },
    ],
    onSubmit: async (v, h) => {
      const lines = (s) => s.split("\n").map((x) => x.trim()).filter(Boolean);
      const r = await api("/api/handoffs", {
        method: "POST",
        body: JSON.stringify({
          to_user: v.to_user.trim(),
          to_team: v.to_team || null,
          to_machine: v.to_machine.trim() || null,
          to_agent: v.to_agent.trim() || null,
          parent_handoff_id: v.parent.trim() || null,
          note: {
            state: lines(v.state), decisions: lines(v.decisions),
            next_steps: lines(v.next_steps), pitfalls: lines(v.pitfalls),
          },
          docs: [], memory_snapshots: [], session_refs: [],
        }),
      });
      message(t("hdo.new.done", { id: esc(r.id.slice(0, 12)) }));
      h.close();
      await reload();
    },
  });
}

app.actions.innerHTML = `<button class="lt-btn primary" id="btn-new">✚ ${t("hdo.new.btn")}</button>`;
$("btn-new").onclick = openCreate;

reload();
refetchOnReturn(reload); // 回到本页（bfcache 恢复 / 切回标签页 / 网络恢复）时重验：走后台——没成功加载过的页面照首载分支重跑，见 common.js
