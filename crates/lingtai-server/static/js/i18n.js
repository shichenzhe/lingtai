// 灵台静态前端 · i18n（中英双语）
// 语言链：cookie lt-lang → navigator.language → zh；键集守卫见 static_ui.rs
// 排版约定：每键独占一行（tests/static_ui.rs 键集守卫按行提取首个引号对，
// 同行多键会逃过 zh/en 漂移检测）。字典按首段前缀分域拆成 i18n-<域>.js
// 片段（每片段导出 { zh, en } 两表、同样每键独占一行），本入口按文件名序
// 合并成 dicts——重复键没有运行时防护（Object.assign 静默后者覆盖前者），
// 由键集守卫的「片段内 / 跨片段无重复」钉住；新增键进对应片段，不写本文件。
import { dict as adminDict } from "./i18n-admin.js";
import { dict as commonDict } from "./i18n-common.js";
import { dict as loginDict } from "./i18n-login.js";
import { dict as memoriesDict } from "./i18n-memories.js";
import { dict as navDict } from "./i18n-nav.js";
import { dict as reviewDict } from "./i18n-review.js";
import { dict as teamsDict } from "./i18n-teams.js";

const COOKIE = "lt-lang";

const dicts = {
  zh: Object.assign({}, adminDict.zh, commonDict.zh, loginDict.zh, memoriesDict.zh, navDict.zh, reviewDict.zh, teamsDict.zh),
  en: Object.assign({}, adminDict.en, commonDict.en, loginDict.en, memoriesDict.en, navDict.en, reviewDict.en, teamsDict.en),
};


export function lang() {
  const m = document.cookie.match(/(?:^|;\s*)lt-lang=(zh|en)(?:;|$)/);
  if (m) return m[1];
  return (navigator.language || "zh").toLowerCase().startsWith("zh") ? "zh" : "en";
}

// vars 插值不做转义——字典模板是可信常量可直插；动态 vars 一律由调用方过 esc()
export function t(key, vars = {}) {
  const tpl = dicts[lang()][key] ?? dicts.zh[key] ?? key;
  return tpl.replace(/\{(\w+)\}/g, (_, k) => vars[k] ?? `{${k}}`);
}

export function setLang(l) {
  document.cookie = `${COOKIE}=${l}; path=/; max-age=31536000; samesite=lax`;
  location.reload();
}

export function initI18n() {
  document.documentElement.lang = lang();
  // document.title 不在此设——壳页 title 由服务端替换负责（Task 4），JS 不重复
}
