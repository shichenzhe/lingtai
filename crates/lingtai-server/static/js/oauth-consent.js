// OAuth 同意页（静态工作台）。入口：GET /oauth/authorize 校验通过且已登录
// 后 303 到本页，authorize 参数在查询串里。页面把参数交给
// GET /api/oauth/consent（服务端重跑同一校验序，回展示信息与授权者的
// 超管位），再以表单 POST /oauth/authorize 提交决定——隐藏域回传的仍是
// 这些参数，服务端再次全量校验后才发码。参数失效即出错、不出表单。
//
// client 名经开放注册面写入、resource 由发起方自填，都是不可信文案：
// 本模块只用 DOM API 落文案（textContent），不把文案拼进 HTML 字符串。
import { init } from "./common.js";
import { api } from "./api.js";
import { t } from "./i18n.js";

// 回传给 POST /oauth/authorize 的参数键（白名单：其余查询参数一律丢弃；
// decision 只由提交按钮携带）。漏一键 = POST 重跑校验必 400。
const PARAM_KEYS = [
  "client_id",
  "redirect_uri",
  "response_type",
  "code_challenge",
  "code_challenge_method",
  "state",
  "resource",
];

// 建元素：属性经 setAttribute、文案经 textContent（不可信文案的唯一落点）。
function el(tag, attrs = {}, text) {
  const node = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) node.setAttribute(k, v);
  if (text !== undefined) node.textContent = text;
  return node;
}

const app = init({ crumb: t("oac.title"), title: t("oac.title"), sub: t("oac.intro") });

// 查询串里白名单键的值（首个值生效——重复键不覆盖）
const params = new URLSearchParams();
const search = new URLSearchParams(location.search);
for (const key of PARAM_KEYS) {
  const v = search.get(key);
  if (v !== null) params.set(key, v);
}

const request = el("p", { class: "oac-request" }); // 「应用 X 请求访问 Y。」
const warn = el("div", { class: "lt-alert", style: "display:none" }); // 超管警示
warn.append(el("span", {}, "⚠"), el("span", {}, t("oac.super.warn")));
const invalid = el("div", { class: "lt-alert", style: "display:none" }); // 参数失效
invalid.append(el("span", {}, "⚠"), el("span", {}, t("oac.err.invalid")));
const detail = el("p", { class: "oac-detail" }); // 服务端错误原文
const status = el("p", { class: "oac-detail" }, t("oac.loading"));

// 表单只在服务端校验通过后才建：参数失效即出错，DOM 里不留可提交的表单。
function buildForm() {
  const f = el("form", { method: "post", action: "/oauth/authorize" });
  for (const [key, value] of params) {
    f.append(el("input", { type: "hidden", name: key, value }));
  }
  f.append(
    el("button", { class: "lt-btn primary", type: "submit", name: "decision", value: "approve" },
      t("oac.approve")),
    el("button", { class: "lt-btn", type: "submit", name: "decision", value: "deny" }, t("oac.deny")),
  );
  return f;
}

const card = el("div", { class: "lt-card-body oac-card" });
card.append(request, el("p", { class: "oac-scope" }, t("oac.scope")), warn, invalid, detail);
const cardBox = el("div", { class: "lt-card" });
cardBox.append(card);
app.body.append(cardBox);

// 出错态：不出表单（服务端拒绝的请求无从同意）。正在跳登录的 401（api() 已分流、
// 页面即将跳走）不再叠一张「请求无效」的横幅；信任态的「无身份」按普通失败落到出错态。
function fail(e) {
  if (e && e.redirecting) return;
  status.remove();
  if (e && e.message) detail.textContent = e.message;
  invalid.style.display = "flex";
}

async function load() {
  if (![...params].length) {
    fail(); // 没带 authorize 参数（直接打开本页）
    return;
  }
  try {
    const info = await api(`/api/oauth/consent?${params}`);
    request.append(
      t("oac.request.before"),
      el("b", {}, info.client_name),
      t("oac.request.middle"),
      el("b", {}, info.resource || t("oac.resource.default")),
      t("oac.request.after"),
    );
    if (info.is_super) warn.style.display = "flex";
    status.remove();
    card.append(buildForm());
  } catch (e) {
    fail(e);
  }
}

// 顶层兜底：load 内部已把取数失败落出错态，这里只接漏出的异常（fail 自身或 DOM 意外）——不让它成为无人接的拒绝
load().catch((e) => console.error("consent load failed", e));
