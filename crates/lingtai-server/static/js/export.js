// 数据导出页（超管）：库级 Markdown 导出。表单语义经 fetch 走
// GET /api/export——附件流落 blob 触发浏览器下载；非 2xx 留在本页出横幅
// （不把 JSON 错误体顶到地址栏）。表单关原生校验：越界提示统一走页内
// 双语横幅，不落浏览器 UI 语言的系统气泡。
import { $, init, message, busy } from "./common.js";
import { apiRaw } from "./api.js";
import { t } from "./i18n.js";

// 与服务端缺省同值（lingtai_store::export::DEFAULT_TRANSCRIPT_MAX_CHARS）
const DEFAULT_MAX_CHARS = 24000;

const app = init({
  active: "/app/export", area: t("nav.group.admin"), crumb: t("nav.export"),
  title: t("exp.title"), sub: t("exp.intro"),
});
const { guard, banner } = app;

$("page-body").innerHTML = `
<div class="lt-card">
  <form id="export-form" class="lt-card-body lt-form" style="max-width:760px" novalidate>
    <div class="lt-field grow-2"><label>${t("exp.scope")}</label>
      <input class="lt-input" name="scope" placeholder="${t("exp.ph.scope")}" autocomplete="off"></div>
    <div class="lt-field"><label>${t("exp.max")}</label>
      <input class="lt-input" name="max_chars" type="number" min="0" step="1" value="${DEFAULT_MAX_CHARS}"></div>
    <div class="lt-field grow-2"><label>&nbsp;</label>
      <label style="display:flex;gap:8px;align-items:center;height:32px">
        <input type="checkbox" name="with_transcripts" value="1"> ${t("exp.t0")}</label></div>
    <div class="lt-field"><button class="lt-btn primary" type="submit">${t("exp.submit")}</button></div>
  </form>
</div>`;

$("export-form").onsubmit = async (ev) => {
  ev.preventDefault();
  const f = new FormData(ev.target);
  const maxChars = String(f.get("max_chars") ?? "").trim();
  if (!/^\d+$/.test(maxChars)) {
    banner(t("exp.max.invalid"));
    return;
  }
  const scope = String(f.get("scope") ?? "").trim();
  const qs = new URLSearchParams({ max_chars: maxChars });
  if (scope) qs.set("scope", scope);
  if (f.get("with_transcripts")) qs.set("with_transcripts", "1");

  const btn = ev.target.querySelector('button[type="submit"]');
  const restore = busy(btn);
  await guard(async () => {
    const resp = await apiRaw(`/api/export?${qs}`);
    const blob = await resp.blob();
    const cd = resp.headers.get("content-disposition") ?? "";
    const name = cd.match(/filename="([^"]+)"/)?.[1] ?? "lingtai-export.md";
    const url = URL.createObjectURL(blob);
    const a = Object.assign(document.createElement("a"), { href: url, download: name });
    document.body.appendChild(a);
    a.click();
    a.remove();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
    message(t("exp.done"));
  });
  restore();
};
