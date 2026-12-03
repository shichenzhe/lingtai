// 登录页（独立布局——无侧栏/无 Layout 注入，未登录态不拉任何 REST 数据）
// 表单零 JS 提交（POST /login 原管道）；JS 只做两件小事：
//   ?err= 失败横幅渲染；?next= 回跳白名单值透传 hidden 域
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
