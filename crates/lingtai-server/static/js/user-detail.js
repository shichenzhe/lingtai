// 用户详情页（独立路由 /app/users/detail?username=）：账号信息 + 令牌族 + 操作 + 危险区
// 数据面：GET /api/users + /api/users/{u}/tokens；POST reset-token|disable|enable；
//        PATCH+DELETE /api/users/{u}；DELETE tokens/{id}；GET export；POST purge
import { $, api, emptyState, esc, fmtAt, init, message, confirmAction, busy, showSecret, modalForm, refetchOnReturn } from "./common.js";
import { t } from "./i18n.js";

const username = new URLSearchParams(location.search).get("username") ?? "";
const state = { u: null, tokens: [], loading: true, loadError: null };

const app = init({
  active: "/app/users", area: t("nav.group.admin"), crumb: t("usr.detail"),
  title: t("usr.detail"),
  sub: username ? "" : t("usr.missing.username"),
});
const { guard, load } = app;

async function reload() {
  if (!username) {
    // URL 没带用户名：没有「这一个」可找——页面主体出空态，不留空白
    state.loading = false;
    render();
    return;
  }
  await load(state, render, async (signal) => {
    const [rows, tokens] = await Promise.all([
      api("/api/users", { signal }),
      api(`/api/users/${encodeURIComponent(username)}/tokens`, { signal }),
    ]);
    return { u: rows.find((r) => r.username === username) ?? null, tokens }; // 结果交给助手并入：过期的重读写不进 state
  });
}

function render() {
  if (state.loading) {
    $("page-body").innerHTML = `<div class="lt-card lt-spinmask"><div class="lt-card-body">
      <div class="skeleton" style="width:50%"></div><div class="skeleton" style="width:85%"></div>
    </div><span class="lt-spin"></span></div>`;
    return;
  }
  if (!state.u) { $("page-body").innerHTML = emptyState(state.loadError, t("usr.notfound")); return; }
  const u = state.u;
  const disabled = !!u.disabled_at;
  const enc = encodeURIComponent(u.username);
  $("page-body").innerHTML = `
<div class="lt-card" style="margin-bottom:16px">
  <div class="lt-card-head"><span>${esc(u.username)}</span>
    <span class="extra">${u.is_admin
      ? `<span class="lt-tag purple">${t("usr.tag.admin")}</span>` : `<span class="lt-tag default">${t("usr.tag.user")}</span>`}
      ${disabled ? `<span class="lt-tag red">${t("usr.tag.disabled")}</span>` : `<span class="lt-tag green">${t("usr.tag.enabled")}</span>`}
      <button class="lt-btn sm" id="btn-back">${t("usr.back")}</button></span></div>
  <div class="lt-card-body">
    <div class="mem-detail">
      <div class="kv"><span class="k">${t("usr.k.username")}</span><span class="v"><b>${esc(u.username)}</b></span></div>
      <div class="kv"><span class="k">${t("usr.k.displayname")}</span><span class="v">${esc(u.display_name || u.username)}</span></div>
      <div class="kv"><span class="k">${t("usr.k.email")}</span><span class="v">${esc(u.email || "—")}</span></div>
      <div class="kv"><span class="k">${t("usr.k.role")}</span><span class="v">${u.is_admin ? t("usr.admin.label") : t("usr.role.user")}</span></div>
      <div class="kv"><span class="k">${t("usr.k.status")}</span><span class="v">${disabled ? t("usr.status.disabled", { at: esc(fmtAt(u.disabled_at, "—")) }) : t("usr.status.enabled")}</span></div>
      <div class="kv"><span class="k">${t("usr.k.created")}</span><span class="v">${esc(fmtAt(u.created_at, "—"))}</span></div>
      <div class="kv"><span class="k">${t("usr.k.tokens")}</span><span class="v">${t("usr.tokens.count", { n: esc(state.tokens.length) })}</span></div>
      <div class="actions-row">
        <button class="lt-btn primary sm" id="btn-edit">✎ ${t("usr.btn.edit")}</button>
        <button class="lt-btn sm" id="btn-reset">${t("usr.btn.reset")}</button>
        <button class="lt-btn sm ${disabled ? "" : "danger-ghost"}" id="btn-disable">${disabled ? t("usr.btn.enable") : t("usr.btn.disable")}</button>
        <a class="lt-btn sm link" href="/api/users/${enc}/export?format=md" target="_blank">${t("usr.btn.export.md")}</a>
        <a class="lt-btn sm link" href="/api/users/${enc}/export?format=jsonl" target="_blank">${t("usr.btn.export.jsonl")}</a>
      </div>
      <div class="actions-row">
        <span class="text-body-3">${t("usr.danger.label")}</span>
        <button class="lt-btn sm danger" id="btn-delete">${t("usr.btn.delete")}</button>
        <button class="lt-btn sm danger" id="btn-purge">${t("usr.btn.purge")}</button>
      </div>
    </div>
  </div>
</div>
<div class="lt-card">
  <div class="lt-card-head"><span>${t("usr.tokens.title", { n: esc(state.tokens.length) })}</span></div>
  <div class="lt-card-body p0">${state.tokens.length
    ? `<div class="lt-tablewrap"><table class="lt-table">
      <thead><tr><th>ID</th><th>${t("usr.tokens.h.label")}</th><th>${t("usr.tokens.h.issued")}</th><th>${t("usr.tokens.h.expires")}</th><th style="text-align:right">${t("usr.tokens.h.op")}</th></tr></thead>
      <tbody>${state.tokens.map((tk) => `
        <tr>
          <td><code>#${tk.id}</code></td>
          <td>${esc(tk.label)}</td>
          <td class="text-body-3">${esc(fmtAt(tk.created_at, "—"))}</td>
          <td class="text-body-3">${tk.expires_at ? esc(fmtAt(tk.expires_at, "—")) : t("usr.tokens.forever")}</td>
          <td style="text-align:right"><button class="lt-btn sm danger-ghost" data-tk="${tk.id}">${t("usr.tokens.revoke")}</button></td>
        </tr>`).join("")}
      </tbody></table></div>`
    : `<div class="lt-empty">${t("usr.tokens.empty")}</div>`}
  </div>
</div>`;

  $("btn-back").onclick = () => { location.href = "/app/users"; };
  $("btn-edit").onclick = () => {
    modalForm({
      title: t("usr.edit.title", { user: esc(u.username) }),
      fields: [
        { name: "display_name", label: t("usr.f.displayname"), required: true, value: u.display_name ?? "", placeholder: t("usr.ph.displayname") },
        { name: "email", label: t("usr.f.email"), value: u.email ?? "", html_type: "email", placeholder: t("usr.ph.email"),
          invalid: t("usr.err.email") },
        { name: "is_admin", label: t("usr.admin.label"), type: "checkbox", value: u.is_admin },
      ],
      onSubmit: async (v, h) => {
        // is_admin 必填（wire 契约）恒带现值；档案字段仅在变化时携带
        const body = { is_admin: v.is_admin };
        if (v.display_name.trim() !== (u.display_name ?? "")) body.display_name = v.display_name.trim();
        if (v.email.trim() !== (u.email ?? "")) body.email = v.email.trim();
        await api(`/api/users/${encodeURIComponent(u.username)}`, {
          method: "PATCH", body: JSON.stringify(body),
        });
        message(t("usr.edit.done"));
        h.close();
        await reload();
      },
    });
  };
  $("btn-reset").onclick = async (ev) => {
    if (!(await confirmAction({
      title: t("usr.reset.title"),
      body: t("usr.reset.body", { user: esc(u.username) }),
      danger: true, okText: t("usr.reset.ok"),
    }))) return;
    const restore = busy(ev.target);
    await guard(async () => {
      const r = await api(`/api/users/${enc}/reset-token`, { method: "POST" });
      showSecret(t("usr.reset.secret", { user: esc(r.username) }), r.token);
      await reload();
    });
    restore();
  };
  $("btn-disable").onclick = async (ev) => {
    if (!disabled && !(await confirmAction({
      title: t("usr.disable.title"), body: t("usr.disable.body", { user: esc(u.username) }), danger: true, okText: t("usr.ok.disable"),
    }))) return;
    const restore = busy(ev.target);
    await guard(async () => {
      await api(`/api/users/${enc}/${disabled ? "enable" : "disable"}`, { method: "POST" });
      message(disabled ? t("usr.done.enabled") : t("usr.done.disabled"));
      await reload();
    });
    restore();
  };
  const del = $("btn-delete"); del.onclick = () => runDanger("delete", del);
  const purge = $("btn-purge"); purge.onclick = () => runDanger("purge", purge);
  for (const b of document.querySelectorAll("[data-tk]")) {
    b.onclick = async () => {
      const restore = busy(b);
      await guard(async () => {
        await api(`/api/users/${enc}/tokens/${b.dataset.tk}`, { method: "DELETE" });
        message(t("usr.tokens.revoked"));
        await reload();
      });
      restore();
    };
  }
}

async function runDanger(kind, btn) {
  const conf = kind === "delete"
    ? { title: t("usr.del.title"), body: t("usr.del.body", { user: esc(username) }), danger: true, okText: t("usr.del.ok") }
    : { title: t("usr.purge.title"), body: t("usr.purge.body", { user: esc(username) }), danger: true, okText: t("usr.purge.ok") };
  if (!(await confirmAction(conf))) return;
  // 确认之后请求在途期间按钮进 busy——不再可点；出错路径（guard 出横幅）同样恢复
  const restore = busy(btn);
  try {
    await guard(async () => {
      if (kind === "delete") await api(`/api/users/${encodeURIComponent(username)}`, { method: "DELETE" });
      else await api(`/api/users/${encodeURIComponent(username)}/purge`, { method: "POST" });
      message(kind === "delete" ? t("usr.del.done") : t("usr.purge.done"));
      location.href = "/app/users";
    });
  } finally {
    restore();
  }
}

reload();
refetchOnReturn(reload); // 回到本页（bfcache 恢复 / 切回标签页 / 网络恢复）时重验：走后台——没成功加载过的页面照首载分支重跑，见 common.js
