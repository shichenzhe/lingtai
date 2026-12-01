// 团队·项目管理 · Bootstrap 版（免编译静态前端）
// 交互：危险操作模态确认、Toast 反馈、提交忙碌态、骨架加载、双主题跟随。
import { api, esc } from "./api.js";

const $ = (id) => document.getElementById(id);
const state = { team: null, tab: "members", agg: [], mappings: [], metas: [] };

/* ---------- 通用 UI 助手 ---------- */

function showAlert(msg) {
  $("alert-text").textContent = msg;
  $("alert").classList.remove("d-none");
}

function clearAlert() {
  $("alert").classList.add("d-none");
}

function toast(msg, ok = true) {
  const el = document.createElement("div");
  el.className = `toast align-items-center border-0 text-bg-${ok ? "success" : "danger"}`;
  el.role = "status";
  el.innerHTML = `<div class="d-flex">
    <div class="toast-body">${esc(msg)}</div>
    <button type="button" class="btn-close btn-close-white me-2 m-auto" data-bs-dismiss="toast" aria-label="关闭"></button>
  </div>`;
  $("toasts").appendChild(el);
  const t = new bootstrap.Toast(el, { delay: 2600 });
  el.addEventListener("hidden.bs.toast", () => el.remove());
  t.show();
}

/** 危险操作确认（Promise 形态）——确认 true / 取消 false。 */
function confirmAction(title, body) {
  return new Promise((resolve) => {
    $("confirm-title").textContent = title;
    $("confirm-body").textContent = body;
    const modal = bootstrap.Modal.getOrCreateInstance($("confirm-modal"));
    const ok = $("confirm-ok");
    const onOk = () => { cleanup(); resolve(true); };
    const onHidden = () => { cleanup(); resolve(false); };
    function cleanup() {
      ok.removeEventListener("click", onOk);
      $("confirm-modal").removeEventListener("hidden.bs.modal", onHidden);
    }
    ok.addEventListener("click", onOk);
    $("confirm-modal").addEventListener("hidden.bs.modal", onHidden);
    modal.show();
  });
}

/** 提交忙碌态：禁用 + 内联 spinner，返回恢复函数。 */
function busy(btn) {
  const prev = btn.innerHTML;
  btn.disabled = true;
  btn.innerHTML = `<span class="spinner-border spinner-border-sm me-1"></span>执行中`;
  return () => { btn.disabled = false; btn.innerHTML = prev; };
}

async function guard(fn) {
  try {
    clearAlert();
    await fn();
  } catch (e) {
    showAlert(e.message);
  }
}

/* ---------- 数据面 ---------- */

async function reload() {
  try {
    clearAlert();
    [state.agg, state.mappings, state.metas] = await Promise.all([
      api("/api/teams"),
      api("/api/project-team"),
      api("/api/scope-meta"),
    ]);
    const teams = teamSet();
    if (!state.team || !teams.has(state.team)) state.team = [...teams][0] ?? null;
    render();
  } catch (e) {
    showAlert(e.message);
  }
}

function teamSet() {
  return new Set([
    ...state.agg.map((t) => t.scope ?? t.team),
    ...state.mappings.map((m) => m.team),
  ].filter(Boolean));
}

function memberCount(t) {
  const hit = state.agg.find((x) => (x.scope ?? x.team) === t);
  return hit ? (hit.members ?? 0) : 0;
}

/* ---------- 渲染 ---------- */

function render() {
  renderSidebar();
  renderTabs();
  state.tab === "members" ? renderMembers() : renderProjects();
}

function renderSidebar() {
  const teams = [...teamSet()].sort();
  $("team-count").textContent = teams.length;
  $("teams-list").innerHTML = teams.map((t) => `
    <button type="button" class="list-group-item list-group-item-action d-flex
      justify-content-between align-items-center ${t === state.team ? "active" : ""}"
      data-team="${esc(t)}">
      <span class="text-truncate">${esc(t)}</span>
      ${COUNT(memberCount(t))}
    </button>`).join("") ||
    `<div class="p-3 text-body-secondary small">暂无团队——在右侧表单新增成员/归属即创建。</div>`;
  for (const b of $("teams-list").querySelectorAll("[data-team]")) {
    b.onclick = () => { state.team = b.dataset.team; render(); };
  }
}

function renderTabs() {
  $("cnt-members").innerHTML = state.team ? COUNT(memberCount(state.team)) : COUNT(0);
  $("cnt-projects").innerHTML = COUNT(state.team
    ? state.mappings.filter((m) => m.team === state.team).length
    : state.mappings.length);
  for (const b of document.querySelectorAll("#tabs [data-tab]")) {
    b.classList.toggle("active", b.dataset.tab === state.tab);
  }
}

const EMPTY = (icon, text) =>
  `<div class="empty"><span class="icon">${icon}</span>${esc(text)}</div>`;

function renderMembers() {
  const t = state.team;
  const panel = $("panel");
  if (!t) {
    panel.innerHTML = `<div class="card"><div class="card-body">${
      EMPTY("👥", "暂无团队可选——先在下方表单录入第一个成员")}</div></div>`;
    return;
  }
  api(`/api/teams/${encodeURIComponent(t)}/members`).then((members) => {
    const table = members.length
      ? `<div class="table-responsive"><table class="table table-sm table-hover align-middle mb-0">
        <thead><tr><th>用户</th><th>角色</th><th class="text-end">操作</th></tr></thead>
        <tbody>${members.map((m) => `
          <tr>
            <td class="fw-medium">${esc(m.user)}</td>
            <td>${roleBadge(m.role)}</td>
            <td class="text-end">
              <button class="btn btn-sm btn-outline-danger" data-del="${esc(m.user)}">移除</button>
            </td>
          </tr>`).join("")}
        </tbody></table></div>`
      : EMPTY("👥", "暂无成员行——该 team 子树无成员默认授权");
    panel.innerHTML = `
<div class="card">
  <div class="card-header d-flex justify-content-between align-items-center">
    <span>成员名册 <code class="ms-1">${esc(t)}</code></span>
    ${COUNT(members.length + " 人")}
  </div>
  <div class="card-body p-0">${table}</div>
</div>
<div class="card">
  <div class="card-header">新增 / 更新成员</div>
  <div class="card-body">
    <form id="member-form" class="row g-3 align-items-end">
      <div class="col-md-4">
        <label class="form-label" for="f-team">团队</label>
        <input class="form-control form-control-sm" id="f-team" name="team" list="dl-teams"
          value="${esc(t)}" required placeholder="team:eng">
      </div>
      <div class="col-md-3">
        <label class="form-label" for="f-user">用户</label>
        <input class="form-control form-control-sm" id="f-user" name="user" required
          placeholder="username" pattern="[a-z0-9][a-z0-9_-]{0,31}">
      </div>
      <div class="col-md-3">
        <label class="form-label" for="f-role">角色</label>
        <select class="form-select form-select-sm" id="f-role" name="role">
          <option value="reader">读（reader）</option>
          <option value="writer">写（writer，含读）</option>
          <option value="admin">管理（admin，含写）</option>
        </select>
      </div>
      <div class="col-md-2">
        <button class="btn btn-primary btn-sm w-100" type="submit">保存</button>
      </div>
    </form>
  </div>
</div>
<datalist id="dl-teams">${[...teamSet()].sort().map((s) => `<option value="${esc(s)}">`).join("")}</datalist>`;

    for (const b of panel.querySelectorAll("[data-del]")) {
      b.onclick = async () => {
        if (!(await confirmAction("移除成员", `确定移除 ${t} 的成员 ${b.dataset.del} 吗？该操作幂等（缺行同成功）。`))) return;
        await guard(async () => {
          await api(`/api/teams/${encodeURIComponent(t)}/members/${encodeURIComponent(b.dataset.del)}`, { method: "DELETE" });
          toast(`已移除成员 ${b.dataset.del}`);
          await reload();
        });
      };
    }
    $("member-form").onsubmit = async (ev) => {
      ev.preventDefault();
      const f = new FormData(ev.target);
      await guard(async () => {
        const un = busy(ev.target.querySelector("button[type=submit]"));
        try {
          await api(
            `/api/teams/${encodeURIComponent(f.get("team"))}/members/${encodeURIComponent(f.get("user"))}`,
            { method: "PUT", body: JSON.stringify({ role: f.get("role") }) },
          );
          state.team = f.get("team");
          toast(`成员 ${f.get("user")} 已保存`);
          await reload();
        } finally { un(); }
      });
    };
  }).catch((e) => showAlert(e.message));
}

function roleLabel(r) {
  return { reader: "读（reader）", writer: "写（writer）", admin: "管理（admin）" }[r] ?? r;
}

function roleBadge(r) {
  return `<span class="badge-soft role-${esc(r)}">${esc(roleLabel(r))}</span>`;
}

function visBadge(v) {
  const label = { internal: "内部（internal）", private: "私有（private）" }[v] ?? v;
  return `<span class="badge-soft vis-${esc(v)}">${esc(label)}</span>`;
}

const COUNT = (n) => `<span class="badge-soft count">${n}</span>`;

const fmtAt = (s) => String(s ?? "").slice(0, 19).replace("T", " ");

function renderProjects() {
  const t = state.team;
  const rows = t ? state.mappings.filter((m) => m.team === t) : state.mappings;
  const metaScopes = t ? [t, ...rows.map((r) => `project:${r.project}`)] : state.metas.map((m) => m.scope);
  const metas = state.metas.filter((m) => metaScopes.includes(m.scope));
  const mapTable = rows.length
    ? `<div class="table-responsive"><table class="table table-sm table-hover align-middle mb-0">
      <thead><tr><th>项目</th><th>团队</th><th>修改时间</th><th class="text-end">操作</th></tr></thead>
      <tbody>${rows.map((r) => `
        <tr>
          <td class="fw-medium">${esc(r.project)}</td>
          <td><code>${esc(r.team)}</code></td>
          <td class="text-body-secondary">${esc(fmtAt(r.modified_at))}</td>
          <td class="text-end">
            <button class="btn btn-sm btn-outline-danger" data-unmap="${esc(r.project)}">解除</button>
          </td>
        </tr>`).join("")}
      </tbody></table></div>`
    : EMPTY("🗂", "暂无归属行——该项目尚未映射团队 scope");
  const metaTable = metas.length
    ? `<div class="table-responsive"><table class="table table-sm table-hover align-middle mb-0">
      <thead><tr><th>范围</th><th>可见性</th></tr></thead>
      <tbody>${metas.map((m) => `
        <tr><td><code>${esc(m.scope)}</code></td>
        <td>${visBadge(m.visibility)}</td></tr>`).join("")}
      </tbody></table></div>`
    : EMPTY("🛡", "暂无档位行——共享 scope 根均走 internal 缺省档");
  $("panel").innerHTML = `
<div class="card">
  <div class="card-header d-flex justify-content-between align-items-center">
    <span>项目归属 <code class="ms-1">${esc(t ?? "全部")}</code></span>
    ${COUNT(rows.length + " 项")}
  </div>
  <div class="card-body p-0">${mapTable}</div>
</div>
<div class="card">
  <div class="card-header">新增 / 更新归属</div>
  <div class="card-body">
    <form id="map-form" class="row g-3 align-items-end">
      <div class="col-md-5">
        <label class="form-label" for="m-project">项目（slug）</label>
        <input class="form-control form-control-sm" id="m-project" name="project" required placeholder="alpha">
      </div>
      <div class="col-md-5">
        <label class="form-label" for="m-team">目标团队</label>
        <input class="form-control form-control-sm" id="m-team" name="team" list="dl-teams2"
          value="${esc(t ?? "")}" required placeholder="team:eng">
      </div>
      <div class="col-md-2">
        <button class="btn btn-primary btn-sm w-100" type="submit">保存</button>
      </div>
    </form>
    <p class="text-body-secondary small mt-2 mb-0">映射是 L2 泛化的目标解析源；project 档位不得超过映射 team（违例 409 拒写）。</p>
  </div>
</div>
<div class="card">
  <div class="card-header">共享 scope 档位</div>
  <div class="card-body p-0">${metaTable}</div>
  <div class="card-body border-top">
    <form id="meta-form" class="row g-3 align-items-end">
      <div class="col-md-6">
        <label class="form-label" for="mt-scope">范围（两段根）</label>
        <input class="form-control form-control-sm" id="mt-scope" name="scope" list="dl-scopes"
          required placeholder="team:eng / project:alpha">
      </div>
      <div class="col-md-4">
        <label class="form-label" for="mt-vis">可见性</label>
        <select class="form-select form-select-sm" id="mt-vis" name="visibility">
          <option value="internal">内部（internal，已认证可读，缺省档）</option>
          <option value="private">私有（private，仅成员 / 显式行）</option>
        </select>
      </div>
      <div class="col-md-2">
        <button class="btn btn-primary btn-sm w-100" type="submit">保存</button>
      </div>
    </form>
  </div>
</div>
<datalist id="dl-teams2">${[...teamSet()].sort().map((s) => `<option value="${esc(s)}">`).join("")}</datalist>
<datalist id="dl-scopes">${[...new Set([
    ...(t ? [t] : []),
    ...rows.map((r) => `project:${r.project}`),
    ...state.metas.map((m) => m.scope),
  ])].sort().map((s) => `<option value="${esc(s)}">`).join("")}</datalist>`;

  for (const b of $("panel").querySelectorAll("[data-unmap]")) {
    b.onclick = async () => {
      if (!(await confirmAction("解除项目归属", `确定解除项目 ${b.dataset.unmap} 的团队映射吗？`))) return;
      await guard(async () => {
        await api(`/api/project-team/${encodeURIComponent(b.dataset.unmap)}`, { method: "DELETE" });
        toast(`已解除 ${b.dataset.unmap} 的归属`);
        await reload();
      });
    };
  }
  $("map-form").onsubmit = async (ev) => {
    ev.preventDefault();
    const f = new FormData(ev.target);
    await guard(async () => {
      const un = busy(ev.target.querySelector("button[type=submit]"));
      try {
        await api(`/api/project-team/${encodeURIComponent(f.get("project"))}`, {
          method: "PUT",
          body: JSON.stringify({ team: f.get("team") }),
        });
        state.team = f.get("team");
        toast(`项目 ${f.get("project")} 已映射到 ${f.get("team")}`);
        await reload();
      } finally { un(); }
    });
  };
  $("meta-form").onsubmit = async (ev) => {
    ev.preventDefault();
    const f = new FormData(ev.target);
    await guard(async () => {
      const un = busy(ev.target.querySelector("button[type=submit]"));
      try {
        await api(`/api/scope-meta/${encodeURIComponent(f.get("scope"))}`, {
          method: "PUT",
          body: JSON.stringify({ visibility: f.get("visibility") }),
        });
        toast(`档位已保存：${f.get("scope")}`);
        await reload();
      } finally { un(); }
    });
  };
}

/* ---------- 事件绑定 ---------- */

for (const b of document.querySelectorAll("#tabs [data-tab]")) {
  b.onclick = () => { state.tab = b.dataset.tab; render(); };
}
$("btn-refresh").onclick = () => reload();
$("alert-close").onclick = () => clearAlert();

reload();
