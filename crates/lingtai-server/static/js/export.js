// 数据导出页（超管）：库级 Markdown 导出。范围用可搜索勾选（可见范围 +
// 在册团队 / 项目，显示友好名称），不再手敲线值。表单语义经 fetch 走
// GET /api/export——附件流落 blob 触发浏览器下载；非 2xx 留在本页出横幅
// （不把 JSON 错误体顶到地址栏）。表单关原生校验：越界提示统一走页内
// 双语横幅，不落浏览器 UI 语言的系统气泡。
import { $, init, message, busy, loadScopeNames, scopeChoices, scopeOptions, multiFieldHtml, wireMulti, multiValue, rememberProjects, rememberTeams } from "./common.js";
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
    <div class="lt-field grow-2"><label>${t("exp.f.scopes")}</label>${multiFieldHtml("scope", t("exp.ph.scopes"))}</div>
    <div class="lt-field"><label>${t("exp.max")}</label>
      <input class="lt-input" name="max_chars" type="number" min="0" step="1" value="${DEFAULT_MAX_CHARS}"></div>
    <div class="lt-field grow-2"><label>${t("exp.fmt")}</label>
      <label style="display:flex;gap:8px;align-items:center;height:32px">
        <input type="radio" name="archive" value="" checked> ${t("exp.fmt.md")}</label>
      <label style="display:flex;gap:8px;align-items:center;height:32px">
        <input type="radio" name="archive" value="zip"> ${t("exp.fmt.zip")}</label>
      <div class="lt-field-hint">${t("exp.fmt.zip.hint")}</div></div>
    <div class="lt-field grow-2"><label>&nbsp;</label>
      <label style="display:flex;gap:8px;align-items:center;height:32px">
        <input type="checkbox" name="with_transcripts" value="1"> ${t("exp.t0")}</label>
      <div class="lt-field-hint">${t("exp.t0.hint")}</div></div>
    <div class="lt-field"><button class="lt-btn primary" type="submit">${t("exp.submit")}</button></div>
  </form>
</div>`;

// 候选范围 = 有数据的可见范围 ∪ 在册团队 / 项目；不勾 = 导出全部
// 顶层兜底：范围清单是锦上添花的装配，漏出的异常（选项装配 / DOM 意外）进横幅，不让它成为无人接的拒绝
(async () => {
  const [teams, projects] = await app.adminLists();
  rememberTeams(teams);
  rememberProjects(projects);
  await loadScopeNames();
  wireMulti($("export-form").querySelector('[data-multi="scope"]'), { options: scopeOptions(scopeChoices()) });
})().catch((e) => banner(e?.message ?? String(e)));

$("export-form").onsubmit = async (ev) => {
  ev.preventDefault();
  const f = new FormData(ev.target);
  const maxChars = String(f.get("max_chars") ?? "").trim();
  if (!/^\d+$/.test(maxChars)) {
    banner(t("exp.max.invalid"));
    return;
  }
  const scopes = multiValue(ev.target, "scope");
  const qs = new URLSearchParams({ max_chars: maxChars });
  if (scopes.length) qs.set("scope", scopes.join(","));
  if (f.get("with_transcripts")) qs.set("with_transcripts", "1");
  const archive = String(f.get("archive") ?? "");
  if (archive) qs.set("archive", archive);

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
