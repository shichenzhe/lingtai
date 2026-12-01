// scope ACL 治理（AntD 风格静态前端）：范围授权行管理
// 数据面：GET /api/acl；PUT /api/acl/{scope} {user, role}；DELETE /api/acl/{scope}?user=
// 管理门（仅超管；无鉴权信任态放行）——403 由服务端裁定横幅提示。
import { $, api, esc, init, message, confirmAction, busy } from "./common.js";

const state = { rows: [], loading: false };

const app = init({
  active: "/app/acl", area: "管理", crumb: "ACL 治理",
  title: "scope ACL",
  sub: "范围级授权行——显式行覆盖默认策略；同 (scope, user) 再保存即改角色。",
});
const { guard } = app;

const ROLE_TAG = {
  reader: `<span class="lt-tag blue">读 reader</span>`,
  writer: `<span class="lt-tag green">写 writer</span>`,
  admin: `<span class="lt-tag purple">治 admin</span>`,
};
const ROLE_LABEL = { reader: "读（检索 / gen / index）", writer: "写（读 + 写入 / 编辑 / embed）", admin: "治（写 + 裁决 / 回滚 / ACL）" };

async function reload() {
  state.loading = true;
  render();
  await guard(async () => {
    state.rows = await api("/api/acl");
    state.loading = false;
    render();
  });
  if (state.loading) state.loading = false;
}

function render() {
  const formCard = `
<div class="lt-card" style="margin-bottom:16px">
  <div class="lt-card-head"><span>新增 / 更新授权</span></div>
  <div class="lt-card-body" style="padding:14px 20px">
    <form id="acl-form" class="lt-form" style="grid-template-columns: 1.2fr 1fr 1.4fr auto">
      <div class="lt-field"><label>范围 scope <span class="req">*</span></label>
        <input class="lt-input" name="scope" required placeholder="team:eng / personal:alice"></div>
      <div class="lt-field"><label>用户 <span class="req">*</span></label>
        <input class="lt-input" name="user" required placeholder="username"></div>
      <div class="lt-field"><label>角色</label>
        <select class="lt-select" name="role">
          <option value="reader">读 reader（检索 / gen / index）</option>
          <option value="writer">写 writer（读 + 写入 / 编辑 / embed）</option>
          <option value="admin">治 admin（写 + 裁决 / 回滚）</option>
        </select></div>
      <div class="lt-field"><button class="lt-btn primary" type="submit">保 存</button></div>
    </form>
    <p class="lt-hint">默认策略（无行时）：personal:&lt;user&gt; 仅本人 admin，其余用户无权限；
    team:* 及其余共享 scope 已认证 reader；超管恒 admin。显式行覆盖默认。</p>
  </div>
</div>`;

  const table = state.rows.length
    ? `<div class="lt-tablewrap"><table class="lt-table">
      <thead><tr><th>范围 scope</th><th>用户</th><th>当前角色</th><th>调整为</th>
        <th style="text-align:right">操作</th></tr></thead>
      <tbody>${state.rows.map((r) => `
        <tr>
          <td><code>${esc(r.scope)}</code></td>
          <td class="strong">${esc(r.user)}</td>
          <td>${ROLE_TAG[r.role] ?? esc(r.role)}</td>
          <td>
            <select class="lt-select sm" data-role data-scope="${esc(r.scope)}" data-user="${esc(r.user)}">
              ${Object.entries(ROLE_LABEL).map(([v, label]) =>
                `<option value="${v}"${r.role === v ? " selected" : ""}>${label}</option>`).join("")}
            </select></td>
          <td style="white-space:nowrap; text-align:right">
            <button class="lt-btn sm primary" data-save data-scope="${esc(r.scope)}" data-user="${esc(r.user)}">保存角色</button>
            <button class="lt-btn sm danger-ghost" data-del data-scope="${esc(r.scope)}" data-user="${esc(r.user)}">删除</button>
          </td>
        </tr>`).join("")}
      </tbody></table></div>`
    : `<div class="lt-empty">暂无 ACL 行——全部 scope 走默认策略</div>`;

  $("page-body").innerHTML = state.loading
    ? `<div class="lt-card lt-spinmask"><div class="lt-card-body">
        <div class="skeleton" style="width:60%"></div>
        <div class="skeleton" style="width:85%"></div>
      </div><span class="lt-spin"></span></div>`
    : `${formCard}
<div class="lt-card"><div class="lt-card-head"><span>现有授权</span>
  <span class="extra lt-tag default no-dot">${state.rows.length} 行</span></div>
  <div class="lt-card-body p0">${table}</div></div>`;

  const form = $("acl-form");
  if (form) form.onsubmit = async (ev) => {
    ev.preventDefault();
    const f = new FormData(ev.target);
    const scope = String(f.get("scope") ?? "").trim();
    const user = String(f.get("user") ?? "").trim();
    const role = String(f.get("role") ?? "");
    const restore = busy(ev.target.querySelector("button[type=submit]"));
    await guard(async () => {
      await api(`/api/acl/${encodeURIComponent(scope)}`, {
        method: "PUT", body: JSON.stringify({ user, role }),
      });
      message("授权已保存");
      form.reset();
      await reload();
    });
    restore();
  };
}

/* ---------- 行操作（委托） ---------- */

$("page-body").addEventListener("click", async (ev) => {
  const save = ev.target.closest("[data-save]");
  if (save) {
    ev.stopPropagation();
    const sel = document.querySelector(
      `select[data-role][data-scope="${CSS.escape(save.dataset.scope)}"][data-user="${CSS.escape(save.dataset.user)}"]`);
    if (!sel) return;
    const restore = busy(save);
    await guard(async () => {
      await api(`/api/acl/${encodeURIComponent(save.dataset.scope)}`, {
        method: "PUT", body: JSON.stringify({ user: save.dataset.user, role: sel.value }),
      });
      message("角色已更新");
      await reload();
    });
    restore();
    return;
  }
  const del = ev.target.closest("[data-del]");
  if (del) {
    ev.stopPropagation();
    if (!(await confirmAction({
      title: "删除授权行",
      body: `移除 ${del.dataset.scope} × ${del.dataset.user} 的显式授权？该用户回到默认策略。`,
      danger: true, okText: "删 除",
    }))) return;
    const restore = busy(del);
    await guard(async () => {
      await api(`/api/acl/${encodeURIComponent(del.dataset.scope)}?user=${encodeURIComponent(del.dataset.user)}`, {
        method: "DELETE",
      });
      message("授权行已删除");
      await reload();
    });
    restore();
  }
});

app.actions.innerHTML = `<button class="lt-btn" id="btn-refresh">↻ 刷新</button>`;
$("btn-refresh").onclick = () => reload();

reload();
