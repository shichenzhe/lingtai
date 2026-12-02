// 灵台静态前端 · i18n（M97 中英双语）
// 语言链：cookie lt-lang → navigator.language → zh；键集守卫见 static_ui.rs
// 排版约定：每键独占一行（tests/static_ui.rs 键集守卫按行提取首个引号对，
// 同行多键会逃过 zh/en 漂移检测）。
const COOKIE = "lt-lang";

const dicts = {
  zh: {
    "nav.group.work": "工作台",
    "nav.group.admin": "管理",
    "nav.search": "搜索",
    "nav.memories": "记忆",
    "nav.transcripts": "会话",
    "nav.review": "审核队列",
    "nav.handoffs": "交接单",
    "nav.stats": "统计",
    "nav.acl": "ACL 治理",
    "nav.users": "用户",
    "nav.teams": "团队·项目",
    "nav.webhooks": "Webhooks",
    "nav.brand": "灵台",
    "common.ok": "确 定",
    "common.save": "保 存",
    "common.cancel": "取 消",
    "common.delete": "删 除",
    "common.close": "关闭",
    "common.theme.auto": "◑ 跟随系统",
    "common.theme.light": "☀ 浅色",
    "common.theme.dark": "🌙 深色",
    "common.lang.toggle": "EN", // zh 界面显示切换目标
    "common.lang.title": "切换语言",
    "common.area.default": "工作台",
  },
  en: {
    "nav.group.work": "Workbench",
    "nav.group.admin": "Administration",
    "nav.search": "Search",
    "nav.memories": "Memories",
    "nav.transcripts": "Transcripts",
    "nav.review": "Review Queue",
    "nav.handoffs": "Handoffs",
    "nav.stats": "Stats",
    "nav.acl": "ACL Governance",
    "nav.users": "Users",
    "nav.teams": "Teams & Projects",
    "nav.webhooks": "Webhooks",
    "nav.brand": "LingTai",
    "common.ok": "OK",
    "common.save": "Save",
    "common.cancel": "Cancel",
    "common.delete": "Delete",
    "common.close": "Close",
    "common.theme.auto": "◑ System",
    "common.theme.light": "☀ Light",
    "common.theme.dark": "🌙 Dark",
    "common.lang.toggle": "中", // en 界面显示切换目标
    "common.lang.title": "Switch language",
    "common.area.default": "Workbench",
  },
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
