// 团队·项目管理（静态前端试点）：左栏团队清单 + 成员/项目双 Tab。
// 数据面全走既有 REST：
//   GET /api/teams（聚合：团队 × members 计数 × visibility）
//   GET /api/teams/{t}/members、PUT/DELETE /api/teams/{t}/members/{u}
//   GET /api/project-team、PUT/DELETE /api/project-team/{p}
//   GET /api/scope-meta、PUT /api/scope-meta/{s}
import { api, esc, showErr, hideErr } from "./api.js";

const $ = (id) => document.getElementById(id);
const err = $("err");
const state = { team: null, tab: "members", agg: [], mappings: [], metas: [] };

async function reload() {
  try {
    hideErr(err);
    [state.agg, state.mappings, state.metas] = await Promise.all([
      api("/api/teams"),
      api("/api/project-team"),
      api("/api/scope-meta"),
    ]);
    // 团队三源去重（聚合 ∪ 映射 team），升序
    const teams = new Set([
      ...state.agg.map((t) => t.scope ?? t.team),
      ...state.mappings.map((m) => m.team),
    ].filter(Boolean));
    if (!state.team || !teams.has(state.team)) {
      state.team = [...teams][0] ?? null;
    }
    render();
  } catch (e) {
    showErr(err, e);
  } finally {
    $("loading").style.display = "none";
  }
}

function render() {
  renderSidebar();
  renderTabs();
  state.tab === "members" ? renderMembers() : renderProjects();
}

function renderSidebar() {
  const teams = new Set([
    ...state.agg.map((t) => t.scope ?? t.team),
    ...state.mappings.map((m) => m.team),
  ].filter(Boolean));
  $("teams-list").innerHTML = [...teams].sort().map((t) =>
    `<a class="${t === state.team ? "cur" : ""}" data-team="${esc(t)}" href="#">${esc(t)}</a>`
  ).join("") ||
    '<p class="meta" style="padding:.35rem .6rem">暂无团队——在右侧表单新增成员/归属即创建。</p>';
  for (const a of $("teams-list").querySelectorAll("a[data-team]")) {
    a.onclick = (ev) => {
      ev.preventDefault();
      state.team = a.dataset.team;
      render();
    };
  }
}

function renderTabs() {
  $("tab-members").className = state.tab === "members" ? "cur" : "";
  $("tab-projects").className = state.tab === "projects" ? "cur" : "";
}

function fmtAt(s) {
  return String(s ?? "").slice(0, 19);
}

function renderMembers() {
  const t = state.team;
  const rows = t ? (state.agg.find((x) => (x.scope ?? x.team) === t)?.members_list ?? null) : null;
  // 聚合端点若不含成员明细，按团队拉一次明细
  const panel = $("panel");
  if (!t) {
    panel.innerHTML = "<p class='meta'>暂无团队可选。</p>";
    return;
  }
  api(`/api/teams/${encodeURIComponent(t)}/members`).then((members) => {
    const table = members.length
      ? `<table class="fields">
<tr><th>团队</th><th>用户</th><th>角色</th><th>操作</th></tr>
${members.map((m) => `<tr>
<td>${esc(m.team ?? t)}</td><td>${esc(m.user)}</td><td>${esc(m.role)}</td>
<td><button class="danger" data-del="${esc(m.user)}">移除</button></td>
</tr>`).join("")}
</table>`
      : "<p class='meta'>暂无成员行——该 team 子树无成员默认授权。</p>";
    panel.innerHTML = `
<h2>成员名册（team_members）· <code>${esc(t)}</code></h2>
${table}
<h2>新增 / 更新成员</h2>
<form class="edit" id="member-form">
<label>团队（两段 team:&lt;name&gt;，name 走白名单）
<input name="team" list="dl-teams" value="${esc(t)}" required></label>
<label>用户（白名单 [a-z0-9][a-z0-9_-]{0,31}）
<input name="user" list="dl-users" required></label>
<label>角色<select name="role">
<option value="reader">读（reader）</option>
<option value="writer">写（writer，含读）</option>
<option value="admin">管理（admin，含写）</option>
</select></label>
<button class="primary" type="submit">保存</button>
</form>
<datalist id="dl-teams">${[...new Set([...state.agg.map((x) => x.scope ?? x.team), ...state.mappings.map((m) => m.team)])].filter(Boolean).sort().map((s) => `<option value="${esc(s)}">`).join("")}</datalist>`;
    for (const b of panel.querySelectorAll("button[data-del]")) {
      b.onclick = async () => {
        try {
          hideErr(err);
          await api(`/api/teams/${encodeURIComponent(t)}/members/${encodeURIComponent(b.dataset.del)}`, { method: "DELETE" });
          await reload();
        } catch (e) { showErr(err, e); }
      };
    }
    $("member-form").onsubmit = async (ev) => {
      ev.preventDefault();
      const f = new FormData(ev.target);
      try {
        hideErr(err);
        await api(
          `/api/teams/${encodeURIComponent(f.get("team"))}/members/${encodeURIComponent(f.get("user"))}`,
          { method: "PUT", body: JSON.stringify({ role: f.get("role") }) },
        );
        state.team = f.get("team");
        await reload();
      } catch (e) { showErr(err, e); }
    };
  }).catch((e) => showErr(err, e));
}

function renderProjects() {
  const t = state.team;
  const panel = $("panel");
  const rows = t ? state.mappings.filter((m) => m.team === t) : state.mappings;
  const metaScopes = t
    ? [t, ...rows.map((r) => `project:${r.project}`)]
    : state.metas.map((m) => m.scope);
  const metas = state.metas.filter((m) => metaScopes.includes(m.scope));
  const mapTable = rows.length
    ? `<table class="fields">
<tr><th>项目</th><th>团队</th><th>修改时间</th><th>操作</th></tr>
${rows.map((r) => `<tr>
<td>${esc(r.project)}</td><td>${esc(r.team)}</td><td>${esc(fmtAt(r.modified_at))}</td>
<td><button class="danger" data-undel="${esc(r.project)}">删除</button></td>
</tr>`).join("")}
</table>`
    : "<p class='meta'>暂无归属行——该项目尚未映射团队 scope。</p>";
  const metaTable = metas.length
    ? `<table class="fields">
<tr><th>范围</th><th>可见性</th></tr>
${metas.map((m) => `<tr><td>${esc(m.scope)}</td><td>${esc(m.visibility)}</td></tr>`).join("")}
</table>`
    : "<p class='meta'>暂无档位行——共享 scope 根均走 internal 缺省档。</p>";
  panel.innerHTML = `
<h2>项目归属（project_team）${t ? `· <code>${esc(t)}</code>` : ""}</h2>
${mapTable}
<h2>新增 / 更新归属</h2>
<form class="edit" id="map-form">
<label>项目（slug：非空 / 无冒号 / ≤64 chars）<input name="project" required></label>
<label>目标团队（两段 team:&lt;name&gt;）<input name="team" list="dl-teams2" value="${esc(t ?? "")}" required></label>
<button class="primary" type="submit">保存</button>
</form>
<h2>共享 scope 档位（scope_meta）</h2>
${metaTable}
<h2>设共享 scope 档位</h2>
<form class="edit" id="meta-form">
<label>范围（两段根 team:&lt;name&gt; / project:&lt;slug&gt;）<input name="scope" list="dl-scopes" required></label>
<label>可见性<select name="visibility">
<option value="internal">内部（internal，已认证可读，缺省档）</option>
<option value="private">私有（private，仅成员 / 显式行，更收紧）</option>
</select></label>
<button class="primary" type="submit">保存</button>
</form>
<datalist id="dl-teams2">${[...new Set([...state.agg.map((x) => x.scope ?? x.team), ...state.mappings.map((m) => m.team)])].filter(Boolean).sort().map((s) => `<option value="${esc(s)}">`).join("")}</datalist>
<datalist id="dl-scopes">${[...new Set([...(t ? [t] : []), ...rows.map((r) => `project:${r.project}`), ...state.metas.map((m) => m.scope)])].sort().map((s) => `<option value="${esc(s)}">`).join("")}</datalist>`;
  for (const b of panel.querySelectorAll("button[data-undel]")) {
    b.onclick = async () => {
      try {
        hideErr(err);
        await api(`/api/project-team/${encodeURIComponent(b.dataset.undel)}`, { method: "DELETE" });
        await reload();
      } catch (e) { showErr(err, e); }
    };
  }
  $("map-form").onsubmit = async (ev) => {
    ev.preventDefault();
    const f = new FormData(ev.target);
    try {
      hideErr(err);
      await api(`/api/project-team/${encodeURIComponent(f.get("project"))}`, {
        method: "PUT",
        body: JSON.stringify({ team: f.get("team") }),
      });
      state.team = f.get("team");
      await reload();
    } catch (e) { showErr(err, e); }
  };
  $("meta-form").onsubmit = async (ev) => {
    ev.preventDefault();
    const f = new FormData(ev.target);
    try {
      hideErr(err);
      await api(`/api/scope-meta/${encodeURIComponent(f.get("scope"))}`, {
        method: "PUT",
        body: JSON.stringify({ visibility: f.get("visibility") }),
      });
      await reload();
    } catch (e) { showErr(err, e); }
  };
}

$("tab-members").onclick = (ev) => {
  ev.preventDefault();
  state.tab = "members";
  render();
};
$("tab-projects").onclick = (ev) => {
  ev.preventDefault();
  state.tab = "projects";
  render();
};

reload();
