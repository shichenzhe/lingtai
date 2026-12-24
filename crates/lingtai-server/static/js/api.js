// 灵台静态前端 · REST 封装（试点基建）
// 鉴权：same-origin fetch 默认携带 lingtai_auth cookie（已登录无缝）；401 跳 /login。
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

// 401 的分流已置跳转；抛出的错挂上 status——加载助手据此认出「正在跳登录」，画面与横幅都不动
const unauth = () => Object.assign(new Error(t("api.unauth")), { status: 401 });

export async function api(path, opts = {}) {
  const resp = await fetch(path, {
    credentials: "same-origin",
    headers: opts.body ? { "content-type": "application/json" } : {},
    ...opts,
  });
  if (resp.status === 401) {
    location.href = "/login";
    throw unauth();
  }
  if (!resp.ok) await fail(resp);
  if (resp.status === 204) return null;
  return resp.json();
}

/* 原始响应（非 JSON 体消费方——附件下载）：401/非 2XX 分流与 api() 同源，
   回 Response 本体由调用方处置 */
export async function apiRaw(path) {
  const resp = await fetch(path, { credentials: "same-origin" });
  if (resp.status === 401) {
    location.href = "/login";
    throw unauth();
  }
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
  if (resp.status === 401) {
    location.href = "/login";
    throw unauth();
  }
  if (!resp.ok) await fail(resp);
  const data = resp.status === 204 ? null : await resp.json();
  return { data, headers: resp.headers };
}
