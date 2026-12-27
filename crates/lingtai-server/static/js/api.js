// 灵台静态前端 · REST 封装（试点基建）
// 鉴权：same-origin fetch 默认携带 lingtai_auth cookie（已登录无缝）；读答 401 先探身份面——会话已失效去 /login
// （一次离开只去一次），信任态的「无身份」按普通失败抛。
// 非 2xx 抛 ApiError：message 取 `HTTP <状态码> <服务端 error>`（页内横幅沿用），
// 另挂 status / code / field / body——表单模态按 field 把错误落到对应字段下，
// 按 code（conflict 等）换成本地化文案，页面不必解析 message。
import { t } from "./i18n.js";

export class ApiError extends Error {
  constructor(status, body, text) {
    const detail = body?.error ?? (text || "").slice(0, 200);
    super(`HTTP ${status} ${detail}`.trim());
    this.status = status;
    this.code = body?.code ?? null;
    this.field = body?.field ?? null;
    this.body = body;
  }
}

async function fail(resp) {
  const text = await resp.text().catch(() => "");
  let body = null;
  try { body = JSON.parse(text); } catch { /* 非 JSON 错误体 */ }
  throw new ApiError(resp.status, body, text);
}

// 去登录页：一次离开只导航一次——同一轮里并发的读各答 401 时，后到的不再与先到的抢同一条路（同 URL 的两次导航，
// 先发的那次被中止）。文档从 bfcache 恢复出来时复位：那份文档又活了，会话仍失效时重验读答 401 要能再去登录页；
// 导航被取消（卸载前对话框）时复位不了——那之后的读都按「正在跳登录」处置，直到恢复或换一份文档
let leaving = false;
addEventListener("pageshow", (e) => { if (e.persisted) leaving = false; });
export const toLogin = () => {
  if (leaving) return;
  leaving = true;
  location.href = "/login";
};

// 身份面探针由外壳注册（依赖方向是 common.js → api.js，这里不 import 它）；没注册时按「有登录身份」处置。
// 契约三条：须落定；落定值是带 face 字符串的对象；不得 reject（失败须自己兜成 unknown）。后两条违约时在 probeFace 里报出来、
// 按「探不出结论」落地
let faceProbe = null;
export const setFaceProbe = (fn) => {
  faceProbe = fn;
};
// 在途的那一次探共用：同一轮里多个 401 只发一次档案读
let probing = null;
// 探针违约（reject、落定值不合形）时在控制台报出来、按「探不出结论」落地——这条 401 照旧去登录页，不把探针的错抛给调用方
const probeFace = () => (probing ??= Promise.resolve()
  .then(() => faceProbe())
  .then((r) => {
    if (r && typeof r.face === "string") return r;
    console.error("face probe malformed", r);
    return { face: "unknown" };
  })
  .catch((e) => { console.error("face probe rejected", e); return { face: "unknown" }; })
  .finally(() => { probing = null; }));

// 读答 401 的处置：先现探一次身份面——鉴权关闭的信任态下 /api/me/* 的 401 只表示「无身份」，该形态下 /login
// 是 404，不去；其余形态（有登录身份 / 会话已失效 / 探不出结论）去登录页。回 true = 去登录页了
async function on401() {
  if (faceProbe && (await probeFace()).face === "off") return false;
  toLogin();
  return true;
}

// 401 的分流已置跳转；抛出的错挂上 status 与 redirecting——加载助手据此认出「正在跳登录」，画面与横幅都不动
const unauth = () => Object.assign(new Error(t("api.unauth")), { status: 401, redirecting: true });

// 三个入口共用：去了登录页才抛 unauth()；信任态的「无身份」按普通失败抛给调用方
const reject = async (resp) => {
  if (await on401()) throw unauth();
  await fail(resp);
};

export async function api(path, opts = {}) {
  const resp = await fetch(path, {
    credentials: "same-origin",
    headers: opts.body ? { "content-type": "application/json" } : {},
    ...opts,
  });
  if (resp.status === 401) await reject(resp);
  if (!resp.ok) await fail(resp);
  if (resp.status === 204) return null;
  return resp.json();
}

/* 原始响应（非 JSON 体消费方——附件下载）：401/非 2XX 分流与 api() 同源，
   回 Response 本体由调用方处置 */
export async function apiRaw(path) {
  const resp = await fetch(path, { credentials: "same-origin" });
  if (resp.status === 401) await reject(resp);
  if (!resp.ok) await fail(resp);
  return resp;
}

export const esc = (s) =>
  String(s ?? "").replace(/[&<>"']/g, (c) => ({
    "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;",
  })[c]);

export function showErr(el, e) {
  el.style.display = "block";
  el.textContent = t("api.opfail", { msg: esc(e.message) });
}

export function hideErr(el) {
  el.style.display = "none";
}

/* 响应头伴取（X-Total-Count「共 N 条」）：body + headers 一起回（api() 只回
   body——401/非 2XX 分流语义同源不复制） */
export async function apiMeta(path, opts = {}) {
  const resp = await fetch(path, {
    credentials: "same-origin",
    headers: opts.body ? { "content-type": "application/json" } : {},
    ...opts,
  });
  if (resp.status === 401) await reject(resp);
  if (!resp.ok) await fail(resp);
  const data = resp.status === 204 ? null : await resp.json();
  return { data, headers: resp.headers };
}
