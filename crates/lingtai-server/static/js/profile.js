// 个人设置（M101 C3 自助面）：本人档案编辑（display_name/email）+
// token 元数据表（无 token 值/hash——凭证等价物不出面）。
// 数据面：GET/PATCH /api/me/profile + GET /api/me/tokens（身份取
// 认证态，路径零参数；超管也走同面——管理面 /app/users 保留不动）。
// 无档案身份（has_profile=false：配置里的 bootstrap 超管，没有 users 行）
// 只出说明不出表单；鉴权关闭形态（没有登录身份，/api/me/* 恒 401）同样只出
// 说明——不走 api() 取数（建文档时探不出结论的文档会走：那时读答 401，api() 现探出
// 信任态就按失败落地，不去 /login——该形态没有登录入口，去了也无济于事）。
import { $, api, esc, fmtAt, init, message, busy, loadView, toLogin, refetchOnReturn } from "./common.js";
import { t } from "./i18n.js";

const state = { profile: null, tokens: [], loading: false, authOff: false, loadError: null };

const app = init({
  active: "/app/profile", area: t("nav.group.work"), crumb: t("nav.profile"),
  title: t("nav.profile"),
});
const { guard, load, selfFace } = app;


async function reload() {
  // 首次加载先画骨架过身份门；恢复 / 重取时不画——旧档案留在屏上（遮罩之下），与其余页面同形
  if (!state.loaded) {
    state.loading = true;
    render();
  }
  // 自助面可用性先于取数（init() 已探过一次，这里只等它的结论）
  const face = await selfFace;
  if (face === "gone") {
    toLogin(); // 会话已失效：与 api() 的 401 分流同一个入口
    return;
  }
  if (face === "off") {
    state.loading = false;
    state.authOff = true;
    render();
    return;
  }
  await load(state, render, async (signal) => {
    const [profile, tokens] = await Promise.all([
      api("/api/me/profile", { signal }),
      api("/api/me/tokens", { signal }),
    ]);
    return { profile, tokens: tokens ?? [] };
  });
}

// 首屏骨架（加载三态里画两次的那一副）
const SKELETON = `<div class="lt-card lt-spinmask"><div class="lt-card-body">
  <div class="skeleton" style="width:40%"></div>
  <div class="skeleton" style="width:70%"></div>
</div><span class="lt-spin"></span></div>`;
function render() {
  if (state.authOff) {
    $("page-body").innerHTML = `<div class="lt-card">
  <div class="lt-card-head"><span>${t("prof.profile.title")}</span></div>
  <div class="lt-card-body" id="profile-noprofile">
    <div class="lt-empty">${esc(t("prof.authoff"))}</div></div>
</div>`;
    return;
  }
  const pending = loadView(state, SKELETON);
  if (pending || !state.profile) {
    $("page-body").innerHTML = pending ?? SKELETON;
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

  // 无档案身份：只给说明，不出编辑表单（服务端对这类身份的 PATCH 答 404）
  const profileCard = p.has_profile === false
    ? `<div class="lt-card" style="margin-bottom:16px">
  <div class="lt-card-head"><span>${t("prof.profile.title")}</span>
    <span class="extra text-body-3">${esc(p.username ?? "")}</span></div>
  <div class="lt-card-body" id="profile-noprofile">
    <div class="lt-empty">${esc(t("prof.noprofile"))}</div></div>
</div>`
    : `<div class="lt-card" style="margin-bottom:16px">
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
</div>`;

  $("page-body").innerHTML = `${profileCard}
<div class="lt-card">
  <div class="lt-card-head"><span>${t("prof.tokens.title")}</span>
    <span class="extra lt-tag default no-dot">${t("prof.count", { n: state.tokens.length })}</span></div>
  <div class="lt-card-body p0"><div class="lt-tablewrap"><table class="lt-table">
    <thead><tr><th>${t("prof.h.id")}</th><th>${t("prof.h.label")}</th><th>${t("prof.h.created")}</th></tr></thead>
    <tbody>${tokenRows}</tbody></table></div></div>
  <div class="lt-card-body text-body-3">${t("prof.tokens.note")}</div>
</div>`;

  const form = $("profile-form");
  if (!form) return;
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
refetchOnReturn(reload); // 回到本页（bfcache 恢复 / 切回标签页 / 网络恢复）时重验：走后台——没成功加载过的页面照首载分支重跑，见 common.js
