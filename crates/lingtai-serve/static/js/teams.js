// 团队·项目（AntD 风格，公共层 init 注入 Layout）
import { $, api, esc, init, message, confirmAction, busy } from "./common.js";

const state = { team: null, tab: "members", agg: [], mappings: [], metas: [] };
const app = init({
  active: "/app/teams", area: "管理", crumb: "团队·项目",
  title: "团队·项目",
  sub: "团队身份是涌现的：成员 / 档位 / 归属任一行即存在，无独立建团实体。",
});

const { guard } = app;

async function reload() {
  await guard(async () => {
    [state.agg, state.mappings, state.metas] = await Promise.all([
      api("/api/teams"),
      api("/api/project-team"),
      api("/api/scope-meta"),
    ]);
    const teams = teamSet();
    if (!state.team || !teams.has(state.team)) state.team = [...teams][0] ?? null;
    render();
  });
}

function teamSet() {
  return new Set([
    ...state.agg.map((t) => t.scope ?? t.team),
    ...state.mappings.map((m) => m.team),
  ].filter(Boolean));
}
function memberCount(t) {
  return state.agg.find((x) => (x.scope ?? x.team) === t)?.members ?? 0;
}

const spinCard = () => `<div class="lt-card lt-spinmask"><div class="lt-card-body">
  <div class="skeleton" style="width:55%"></div>
  <div class="skeleton" style="width:88%"></div>
  <div class="skeleton" style="width:70%"></div>
</div><span class="lt-spin"></span></div>`;

function render() {
  const teams = [...teamSet()].sort();
  $("page-body").innerHTML = `
<div style="display:grid; grid-template-columns:216px 1fr; gap:16px; align-items:start" class="team-grid">
  <div class="lt-card" style="margin-bottom:0">
    <div class="lt-card-head" style="font-size:14px">团队
      <span class="extra"><span class="lt-tag default no-dot">${teams.length}</span></span>
    </div>
    <div class="lt-card-body" style="padding:8px">
      <div class="lt-teamlist">${
        teams.map((t) => `
        <button type="button" class="${t === state.team ? "active" : ""}" data-team="${esc(t)}">
          <span class="tname">${esc(t)}</span>
          <span class="lt-tag default no-dot">${memberCount(t)}</span>
        </button>`).join("") ||
        `<div class="lt-hint" style="padding:4px 8px">暂无团队——在右侧表单新增成员/归属即创建。</div>`
      }</div>
    </div>
  </div>
  <div>
    <div class="lt-tabs">
      <button data-tab="members" class="${state.tab === "members" ? "active" : ""}">团队成员
        <span class="lt-tag default no-dot">${state.team ? memberCount(state.team) : 0}</span></button>
      <button data-tab="projects" class="${state.tab === "projects" ? "active" : ""}">项目
        <span class="lt-tag default no-dot">${state.team
          ? state.mappings.filter((m) => m.team === state.team).length
          : state.mappings.length}</span></button>
    </div>
    <div id="panel">${spinCard()}</div>
  </div>
</div>`;
  for (const b of document.querySelectorAll("[data-team]")) {
    b.onclick = () => { state.team = b.dataset.team; render(); };
  }
  for (const b of document.querySelectorAll(".lt-tabs [data-tab]")) {
    b.onclick = () => { state.tab = b.dataset.tab; render(); };
  }
  const mq = matchMedia("(max-width: 900px)");
  const sync = () => {
    document.querySelector(".team-grid").style.gridTemplateColumns =
      mq.matches ? "1fr" : "216px 1fr";
  };
  mq.addEventListener("change", sync);
  sync();
  state.tab === "members" ? renderMembers() : renderProjects();
}

const EMPTY = (text) => `<div class="lt-empty">
<svg viewBox="0 0 64 48"><ellipse cx="32" cy="24" rx="28" ry="17"/>
<path d="M8 31c5-3 12-4.5 24-4.5S51 28 56 31"/></svg>${esc(text)}</div>`;

const ROLE_TAG = {
  reader: `<span class="lt-tag default">读 reader</span>`,
  writer: `<span class="lt-tag blue">写 writer</span>`,
  admin: `<span class="lt-tag gold">管理 admin</span>`,
};
const roleTag = (r) => ROLE_TAG[r] ?? `<span class="lt-tag default">${esc(r)}</span>`;
const visTag = (v) => v === "private"
  ? `<span class="lt-tag red">私有 private</span>`
  : `<span class="lt-tag default">内部 internal</span>`;

function renderMembers() {
  const t = state.team;
  const panel = $("panel");
  if (!t) {
    panel.innerHTML = `<div class="lt-card"><div class="lt-card-body">${
      EMPTY("暂无团队可选——先在下方表单录入第一个成员")}</div></div>`;
    return;
  }
  api(`/api/teams/${encodeURIComponent(t)}/members`).then((members) => {
    const table = members.length
      ? `<div class="lt-tablewrap"><table class="lt-table">
        <thead><tr><th>用户</th><th>角色</th><th class="right">操作</th></tr></thead>
        <tbody>${members.map((m) => `
          <tr>
            <td class="strong">${esc(m.user)}</td>
            <td>${roleTag(m.role)}</td>
            <td class="right"><button class="lt-btn link danger" data-del="${esc(m.user)}">移除</button></td>
          </tr>`).join("")}
        </tbody></table></div>`
      : EMPTY("暂无成员行——该 team 子树无成员默认授权");
    panel.innerHTML = `
<div class="fade-in">
<div class="lt-card">
  <div class="lt-card-head">成员名册
    <span class="extra"><code>${esc(t)}</code>
      <span class="lt-tag default no-dot">${members.length} 人</span></span>
  </div>
  <div class="lt-card-body p0">${table}</div>
</div>
<div class="lt-card">
  <div class="lt-card-head">新增 / 更新成员</div>
  <div class="lt-card-body">
    <form id="member-form" class="lt-form">
      <div class="lt-field"><label>团队<span class="req"></span></label>
        <input class="lt-input" name="team" list="dl-teams" value="${esc(t)}" required placeholder="team:eng"></div>
      <div class="lt-field"><label>用户<span class="req"></span></label>
        <input class="lt-input" name="user" required placeholder="username"
          pattern="[a-z0-9][a-z0-9_-]{0,31}"></div>
      <div class="lt-field"><label>角色</label>
        <select class="lt-select" name="role">
          <option value="reader">读 reader</option>
          <option value="writer">写 writer</option>
          <option value="admin">管理 admin</option>
        </select></div>
      <div class="lt-field"><button class="lt-btn primary" type="submit">保 存</button></div>
    </form>
    <p class="lt-hint">成员行决定 team 子树的默认可见主体（role_for 第三层成员通道）。</p>
  </div>
</div>
<datalist id="dl-teams">${[...teamSet()].sort().map((s) => `<option value="${esc(s)}">`).join("")}</datalist>
</div>`;
    for (const b of panel.querySelectorAll("[data-del]")) {
      b.onclick = async () => {
        if (!(await confirmAction({
          title: "移除成员",
          body: `确定移除 ${t} 的成员 ${b.dataset.del} 吗？该操作幂等（缺行同成功）。`,
          danger: true, okText: "移 除",
        }))) return;
        await guard(async () => {
          await api(`/api/teams/${encodeURIComponent(t)}/members/${encodeURIComponent(b.dataset.del)}`, { method: "DELETE" });
          message(`已移除成员 ${b.dataset.del}`);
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
          message(`成员 ${f.get("user")} 已保存`);
          await reload();
        } finally { un(); }
      });
    };
  }).catch((e) => app.banner(e.message));
}

const fmtAt = (s) => String(s ?? "").slice(0, 19).replace("T", " ");

function renderProjects() {
  const t = state.team;
  const rows = t ? state.mappings.filter((m) => m.team === t) : state.mappings;
  const metaScopes = t ? [t, ...rows.map((r) => `project:${r.project}`)] : state.metas.map((m) => m.scope);
  const metas = state.metas.filter((m) => metaScopes.includes(m.scope));
  const mapTable = rows.length
    ? `<div class="lt-tablewrap"><table class="lt-table">
      <thead><tr><th>项目</th><th>团队</th><th>修改时间</th><th class="right">操作</th></tr></thead>
      <tbody>${rows.map((r) => `
        <tr>
          <td class="strong">${esc(r.project)}</td>
          <td><code>${esc(r.team)}</code></td>
          <td>${esc(fmtAt(r.modified_at))}</td>
          <td class="right"><button class="lt-btn link danger" data-unmap="${esc(r.project)}">解除</button></td>
        </tr>`).join("")}
      </tbody></table></div>`
    : EMPTY("暂无归属行——该项目尚未映射团队 scope");
  const metaTable = metas.length
    ? `<div class="lt-tablewrap"><table class="lt-table">
      <thead><tr><th>范围</th><th>可见性</th></tr></thead>
      <tbody>${metas.map((m) => `
        <tr><td><code>${esc(m.scope)}</code></td><td>${visTag(m.visibility)}</td></tr>`).join("")}
      </tbody></table></div>`
    : EMPTY("暂无档位行——共享 scope 根均走 internal 缺省档");
  $("panel").innerHTML = `
<div class="fade-in">
<div class="lt-card">
  <div class="lt-card-head">项目归属
    <span class="extra"><code>${esc(t ?? "全部")}</code>
      <span class="lt-tag default no-dot">${rows.length} 项</span></span>
  </div>
  <div class="lt-card-body p0">${mapTable}</div>
</div>
<div class="lt-card">
  <div class="lt-card-head">新增 / 更新归属</div>
  <div class="lt-card-body">
    <form id="map-form" class="lt-form">
      <div class="lt-field"><label>项目（slug）<span class="req"></span></label>
        <input class="lt-input" name="project" required placeholder="alpha"></div>
      <div class="lt-field"><label>目标团队<span class="req"></span></label>
        <input class="lt-input" name="team" list="dl-teams2" value="${esc(t ?? "")}" required placeholder="team:eng"></div>
      <div class="lt-field"><button class="lt-btn primary" type="submit">保 存</button></div>
    </form>
    <p class="lt-hint">映射是 L2 泛化的目标解析源；project 档位不得超过映射 team（违例 409 拒写）。</p>
  </div>
</div>
<div class="lt-card">
  <div class="lt-card-head">共享 scope 档位</div>
  <div class="lt-card-body p0">${metaTable}</div>
  <div class="lt-card-body">
    <form id="meta-form" class="lt-form">
      <div class="lt-field grow-2"><label>范围（两段根）<span class="req"></span></label>
        <input class="lt-input" name="scope" list="dl-scopes" required placeholder="team:eng / project:alpha"></div>
      <div class="lt-field"><label>可见性</label>
        <select class="lt-select" name="visibility">
          <option value="internal">内部 internal（缺省档）</option>
          <option value="private">私有 private（更收紧）</option>
        </select></div>
      <div class="lt-field"><button class="lt-btn primary" type="submit">保 存</button></div>
    </form>
  </div>
</div>
<datalist id="dl-teams2">${[...teamSet()].sort().map((s) => `<option value="${esc(s)}">`).join("")}</datalist>
<datalist id="dl-scopes">${[...new Set([
    ...(t ? [t] : []),
    ...rows.map((r) => `project:${r.project}`),
    ...state.metas.map((m) => m.scope),
  ])].sort().map((s) => `<option value="${esc(s)}">`).join("")}</datalist>
</div>`;
  for (const b of $("panel").querySelectorAll("[data-unmap]")) {
    b.onclick = async () => {
      if (!(await confirmAction({
        title: "解除项目归属",
        body: `确定解除项目 ${b.dataset.unmap} 的团队映射吗？`,
        danger: true, okText: "解 除",
      }))) return;
      await guard(async () => {
        await api(`/api/project-team/${encodeURIComponent(b.dataset.unmap)}`, { method: "DELETE" });
        message(`已解除 ${b.dataset.unmap} 的归属`);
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
          method: "PUT", body: JSON.stringify({ team: f.get("team") }),
        });
        state.team = f.get("team");
        message(`项目 ${f.get("project")} 已映射到 ${f.get("team")}`);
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
          method: "PUT", body: JSON.stringify({ visibility: f.get("visibility") }),
        });
        message(`档位已保存：${f.get("scope")}`);
        await reload();
      } finally { un(); }
    });
  };
}

// 页头动作：刷新
const refreshBtn = document.createElement("button");
refreshBtn.className = "lt-btn";
refreshBtn.textContent = "⟳ 刷新";
refreshBtn.onclick = () => reload();
app.actions.appendChild(refreshBtn);

reload();
