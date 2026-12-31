// 灵台静态前端 · REST 封装（试点基建）
// 鉴权：same-origin fetch 默认携带 lingtai_auth cookie（已登录无缝）；读答 401 先探身份面——会话已失效去 /login
// （一次离开只去一次；输入中或模态开着不自动跳、出让路提示条），信任态的「无身份」按普通失败抛。
// 非 2xx 抛 ApiError：message 取 `HTTP <状态码> <服务端 error>`（页内横幅沿用），
// 另挂 status / code / field / body——表单模态按 field 把错误落到对应字段下，
// 按 code（conflict 等）换成本地化文案，页面不必解析 message。
// 读请求缺省 30 秒超时（GET / HEAD，带不带调用方的 signal 都配——两个中止源合一）；写请求不设缺省——超时只是客户端放弃，
// 服务端可能已提交，报「失败」会误导。中止的拒绝（缺省超时的、调用方自己的 signal 被中止的）一律映射成 timeout: true、status 0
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
// 带回跳地址：next = 当前路径 + 查询串（根路径不带——登录成功缺省落 /，同一处）；只做一层 encodeURIComponent，
// 开放重定向防护在服务端的白名单（非 / 开头、// 与反斜杠全拒），前端不重复造
export const toLogin = () => {
  if (leaving) return;
  leaving = true;
  const root = location.pathname === "/" || location.pathname === "/app";
  const here = root ? "" : `${location.pathname}${location.search}`;
  const q = here ? `?next=${encodeURIComponent(here)}` : "";
  location.href = `/login${q}`;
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

// 「输入中」的判定：可输入控件聚焦（input/textarea/select/contentEditable）或模态开着（与外壳让路的判定同款）——
// 此时读答 401 不自动跳（自动导航会把没保存的输入一起丢）
const typingHere = () => {
  const el = document.activeElement;
  return !!el && (el.isContentEditable || ["INPUT", "TEXTAREA", "SELECT"].includes(el.tagName));
};

// 会话失效的让路提示条（输入中不自动跳登录的形态）：样式与横幅同款（.lt-alert），文案点明未保存的输入会丢失，
// 「去登录」按钮点了才导航（同一 leaving 单飞）。模态开着时挂进那个 dialog——top layer 之下的 body 挂载会被遮罩
// 压暗；dialog 关掉时挪回 body 顶层（close 不冒泡，捕获段接）
let reloginBar = null;
const placeReloginBar = () => {
  const dlg = document.querySelector("dialog[open]");
  if (dlg) dlg.appendChild(reloginBar);
  else document.body.prepend(reloginBar);
};
function showReloginBar() {
  if (!reloginBar) {
    reloginBar = document.createElement("div");
    reloginBar.className = "lt-alert";
    reloginBar.innerHTML = `<span>⚠</span><span data-text></span><button type="button" class="lt-btn sm" data-go></button>`;
    reloginBar.querySelector("[data-text]").textContent = t("api.relogin.hint");
    reloginBar.querySelector("[data-go]").textContent = t("api.relogin.go");
    reloginBar.querySelector("[data-go]").onclick = () => toLogin();
    document.addEventListener("close", (e) => {
      if (e.target instanceof HTMLDialogElement && reloginBar?.parentElement === e.target) placeReloginBar();
    }, true);
  }
  placeReloginBar();
}

// 读答 401 的处置：先现探一次身份面——鉴权关闭的信任态下 /api/me/* 的 401 只表示「无身份」，该形态没有登录入口，
// 不去；其余形态（有登录身份 / 会话已失效 / 探不出结论）：输入中不自动跳（出让路提示条，用户点了才走），其余照旧
// 去登录页。回 true = 这条 401 按「正在跳登录」处置（真跳了，或已出提示条等用户点）
async function on401() {
  if (faceProbe && (await probeFace()).face === "off") return false;
  if (typingHere() || document.querySelector("dialog[open]")) {
    showReloginBar();
    return true;
  }
  toLogin();
  return true;
}

// 401 的分流已置跳转；抛出的错挂上 status 与 redirecting——加载助手据此认出「正在跳登录」，画面与横幅都不动
const unauth = () => Object.assign(new Error(t("api.unauth")), { status: 401, redirecting: true });
const READ_TIMEOUT_MS = 30_000;
const timedOut = () => Object.assign(new Error(t("api.timeout")), { status: 0, timeout: true });
// 给读请求配缺省计时器（计到响应体读完；finally 里清计时器、摘监听）；写请求不配。调用方自己带了 signal 时沿用它的中止：
// 它一中止、计时器一到，任一发生都中止这次读（React Query 的 queryFn 把传入 signal 与超时组合是同一个做法）
function readTimer(opts) {
  const method = String(opts.method ?? "GET").toUpperCase();
  if (method !== "GET" && method !== "HEAD") return null;
  const ctrl = new AbortController();
  const abort = () => ctrl.abort();
  if (opts.signal?.aborted) abort();
  else if (opts.signal) opts.signal.addEventListener("abort", abort, { once: true });
  return { ctrl, timer: setTimeout(abort, READ_TIMEOUT_MS), detach: () => opts.signal?.removeEventListener("abort", abort) };
}
// 中止的拒绝映射成 timedOut()：缺省计时器到了、或 signal（调用方的 / 这里配的）已中止；别的原因原样抛
const rethrow = (e, timed, opts) => {
  if ((timed?.ctrl.signal ?? opts.signal)?.aborted) throw timedOut();
  throw e;
};

// 三个入口共用：按「正在跳登录」处置（真跳了，或已出让路提示条）才抛 unauth()；信任态的「无身份」按普通失败抛给调用方
const reject = async (resp) => {
  if (await on401()) throw unauth();
  await fail(resp);
};

export async function api(path, opts = {}) {
  const timed = readTimer(opts);
  try {
    const resp = await fetch(path, {
      credentials: "same-origin",
      headers: opts.body ? { "content-type": "application/json" } : {},
      ...opts,
      ...(timed ? { signal: timed.ctrl.signal } : {}),
    });
    if (resp.status === 401) await reject(resp);
    if (!resp.ok) await fail(resp);
    if (resp.status === 204) return null;
    return await resp.json();
  } catch (e) {
    rethrow(e, timed, opts);
  } finally {
    if (timed) { clearTimeout(timed.timer); timed.detach(); }
  }
}

/* 原始响应（非 JSON 体消费方——附件下载）：401/非 2XX 分流与 api() 同源，
   回 Response 本体由调用方处置；不设缺省超时（大附件下载不该被 30 秒掐断） */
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
   body——401/非 2XX 分流语义同源不复制）；读请求的缺省超时与中止的映射同 api() */
export async function apiMeta(path, opts = {}) {
  const timed = readTimer(opts);
  try {
    const resp = await fetch(path, {
      credentials: "same-origin",
      headers: opts.body ? { "content-type": "application/json" } : {},
      ...opts,
      ...(timed ? { signal: timed.ctrl.signal } : {}),
    });
    if (resp.status === 401) await reject(resp);
    if (!resp.ok) await fail(resp);
    const data = resp.status === 204 ? null : await resp.json();
    return { data, headers: resp.headers };
  } catch (e) {
    rethrow(e, timed, opts);
  } finally {
    if (timed) { clearTimeout(timed.timer); timed.detach(); }
  }
}
