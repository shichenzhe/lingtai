// 登录页（独立布局——无侧栏/无 Layout 注入，未登录态不拉任何 REST 数据）
// 表单零 JS 提交（POST /login 原管道）；JS 只做三件小事：
//   ?err= 失败横幅渲染；?next= 回跳白名单值透传 hidden 域；
//   ?notice=token 提示模式（未配 LDAP 时 /login 303 的落点）
import { t } from "./i18n.js";
import { esc } from "./api.js";

const q = new URLSearchParams(location.search);

const err = q.get("err");
if (err) {
  document.getElementById("err-text").textContent = t("login.failed", { msg: esc(err) });
  document.getElementById("err").style.display = "flex";
}

const next = q.get("next");
if (next && next.startsWith("/") && !next.startsWith("//") && !next.includes("\\")) {
  document.getElementById("next").value = next;
}

// 提示模式：token 鉴权部署没有登录表单——收起表单，渲染登录码获取与
// 使用指引（文案走 i18n，随 lt-lang cookie 取词；#20——`?code=` 一次性
// 登录码换 cookie，`?token=` 本体换发已退役）
if (q.get("notice") === "token") {
  document.getElementById("login-form").style.display = "none";
  document.querySelector(".lt-login").classList.add("lt-notice-mode");
  const code = (s) => `<code>${esc(s)}</code>`;
  const notice = document.getElementById("notice");
  notice.innerHTML = `
    <p>${esc(t("login.notice.intro"))}</p>
    <h2>${esc(t("login.notice.browser.h"))}</h2>
    <p>${t("login.notice.browser.p", { q: code("?code=<login-code>"), example: code("/?code=<login-code>") })}</p>
    <h2>${esc(t("login.notice.api.h"))}</h2>
    <p>${esc(t("login.notice.api.p"))}</p>
    <ul><li>${code(t("login.notice.bearer"))}</li><li>${code(t("login.notice.header"))}</li></ul>`;
  notice.style.display = "block";
}
