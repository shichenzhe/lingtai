// 灵台静态前端 · REST 封装（试点基建）
// 鉴权：same-origin fetch 默认携带 lingtai_auth cookie（REST 三通道等价，
// auth.rs R-M8-2）——已登录无缝；401 跳 /login。
import { t } from "./i18n.js";

export async function api(path, opts = {}) {
  const resp = await fetch(path, {
    credentials: "same-origin",
    headers: opts.body ? { "content-type": "application/json" } : {},
    ...opts,
  });
  if (resp.status === 401) {
    location.href = "/login";
    throw new Error(t("api.unauth"));
  }
  if (!resp.ok) {
    let detail = "";
    try {
      const j = await resp.json();
      detail = j.error || JSON.stringify(j);
    } catch { /* 非 JSON 错误体 */ }
    throw new Error(`HTTP ${resp.status} ${detail}`);
  }
  if (resp.status === 204) return null;
  return resp.json();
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
