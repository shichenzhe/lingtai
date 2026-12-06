// 个人设置（M101 C3 自助面）：本人档案编辑（display_name/email）+
// token 元数据表（无 token 值/hash——凭证等价物不出面）。
// 数据面：GET/PATCH /api/me/profile + GET /api/me/tokens（身份取
// 认证态，路径零参数；超管也走同面——管理面 /app/users 保留不动）。
import { $, api, esc, init, message, busy } from "./common.js";
import { t } from "./i18n.js";

const state = { profile: null, tokens: [], loading: false };

const app = init({
  active: "/app/profile", area: t("nav.group.work"), crumb: t("nav.profile"),
  title: t("nav.profile"),
});
const { guard } = app;

const fmtAt = (s) => String(s ?? "").slice(0, 19).replace("T", " ");

async function reload() {
  state.loading = true;
  render();
  await guard(async () => {
    const [profile, tokens] = await Promise.all([
      api("/api/me/profile"),
      api("/api/me/tokens"),
    ]);
    state.profile = profile;
    state.tokens = tokens ?? [];
    state.loading = false;
    render();
  });
  if (state.loading) state.loading = false;
}

function render() {
  if (state.loading || !state.profile) {
    $("page-body").innerHTML = `
<div class="lt-card lt-spinmask"><div class="lt-card-body">
  <div class="skeleton" style="width:40%"></div>
  <div class="skeleton" style="width:70%"></div>
</div><span class="lt-spin"></span></div>`;
    return;
  }
  const p = state.profile;
  const tokenRows = state.tokens.length
    ? state.tokens.map((tk) => `
      <tr>
        <td class="text-body-3">${tk.id}</td>
        <td class="strong">${esc(tk.label || "—")}</td>
        <td class="text-body-3" style="white-space:nowrap">${esc(fmtAt(tk.created_at))}</td>
      </tr>`).join("")
    : `<tr><td colspan="3"><div class="lt-empty">${t("prof.tokens.empty")}</div></td></tr>`;

  $("page-body").innerHTML = `
<div class="lt-card" style="margin-bottom:16px">
  <div class="lt-card-head"><span>${t("prof.profile.title")}</span>
    <span class="extra text-body-3">${esc(p.username ?? "")}</span></div>
  <form id="profile-form" class="lt-card-body" style="display:flex;flex-direction:column;gap:12px;max-width:480px">
    <div class="lt-field"><label>${t("prof.profile.display_name")}</label>
      <input class="lt-input" name="display_name" value="${esc(p.display_name ?? "")}"
        placeholder="${t("prof.ph.display_name")}"></div>
    <div class="lt-field"><label>${t("prof.profile.email")}</label>
      <input class="lt-input" name="email" value="${esc(p.email ?? "")}"
        placeholder="${t("prof.ph.email")}" type="email"></div>
    <div><button class="lt-btn primary" type="submit">${t("prof.save")}</button></div>
    <div class="text-body-3">${t("prof.profile.note")}</div>
  </form>
</div>
<div class="lt-card">
  <div class="lt-card-head"><span>${t("prof.tokens.title")}</span>
    <span class="extra lt-tag default no-dot">${t("prof.count", { n: state.tokens.length })}</span></div>
  <div class="lt-card-body p0"><div class="lt-tablewrap"><table class="lt-table">
    <thead><tr><th>${t("prof.h.id")}</th><th>${t("prof.h.label")}</th><th>${t("prof.h.created")}</th></tr></thead>
    <tbody>${tokenRows}</tbody></table></div></div>
  <div class="lt-card-body text-body-3">${t("prof.tokens.note")}</div>
</div>`;

  const form = $("profile-form");
  form.onsubmit = async (ev) => {
    ev.preventDefault();
    const f = new FormData(ev.target);
    const displayName = String(f.get("display_name") ?? "").trim();
    const email = String(f.get("email") ?? "").trim();
    const restore = busy(form.querySelector("button[type=submit]"));
    await guard(async () => {
      // PATCH 逐字段语义与服务端对齐：未改字段**不发**（缺键 → None
      // → 不改）；改动字段发字符串（空串 = 清除——Some("") 覆盖）
      const body = {};
      if (displayName !== (p.display_name ?? "")) {
        body.display_name = displayName;
      }
      if (email !== (p.email ?? "")) {
        body.email = email;
      }
      if (!Object.keys(body).length) {
        message(t("prof.nochange"));
        return;
      }
      const updated = await api("/api/me/profile", {
        method: "PATCH", body: JSON.stringify(body),
      });
      state.profile = { ...p, ...updated };
      message(t("prof.save.done"));
      render();
    });
    restore();
  };
}

reload();
