// 系统观测（超管门）：能力开关卡（GET /api/system/config 白名单脱敏视图——
// 分组小表，各行显示本地化名称、标识符进悬停提示）+ 备份快照卡
// （GET /api/system/backup 清单 + 保留上限 + 最近成功）。模型接入的修改
// 在「系统设置」页，本页只读。非超管 403 走 guard 横幅既有形态。
import { $, api, esc, init, relAt, loadScopeNames, loadView, scopeHtml, refetchOnReturn } from "./common.js";
import { t } from "./i18n.js";

const state = { loading: false, cfg: null, backup: null, loadError: null };

const app = init({
  active: "/app/system", area: t("nav.group.admin"), crumb: t("nav.system"),
  title: t("system.title"),
});
const { load } = app;

// 布尔点标（green/default 两态——能力与 secrets 各一套词）
const onOff = (b) => b
  ? `<span class="lt-tag green">${t("system.on")}</span>`
  : `<span class="lt-tag default">${t("system.off")}</span>`;
const secretTag = (b) => b
  ? `<span class="lt-tag green">${t("system.secret.on")}</span>`
  : `<span class="lt-tag default">${t("system.secret.off")}</span>`;

// 字节人类可读（B 起，KiB 以上一位小数）
const fmtBytes = (n) => {
  const v = Number(n);
  if (!Number.isFinite(v) || v < 0) return "—";
  const units = ["B", "KiB", "MiB", "GiB", "TiB"];
  let i = 0;
  let x = v;
  while (x >= 1024 && i < units.length - 1) { x /= 1024; i += 1; }
  return `${i === 0 ? x : x.toFixed(1)} ${units[i]}`;
};

// 命名行 / 命名值：界面只出现本地化名称，线值进悬停提示
const namedRow = (code, label, value) =>
  `<tr><td class="strong" title="${esc(code)}">${label}</td><td>${value}</td></tr>`;
const named = (code, label) => `<span title="${esc(code ?? "")}">${esc(label)}</span>`;
// 名称表命中取名称，未收录的线值原样显示
const nameOr = (table, key) => table[key]?.() ?? key ?? "—";

const row = (label, value) =>
  `<tr><td class="strong">${label}</td><td>${value}</td></tr>`;

// 分组小节：小标题 + 两列小表（无框形态）+ 可选脚注
const group = (title, rows, note) => `
<div><div class="text-body-3" style="margin-bottom:6px">${title}</div>
  <table class="lt-table"><tbody>${rows}</tbody></table>
  ${note ? `<div class="text-body-3" style="margin-top:6px">${note}</div>` : ""}</div>`;

// 能力开关键序（capability 组 + metrics 位）与密钥八位键序（值永不下发，
// 仅「已配置」位）——名称走字典静态键
const CAP_KEYS = [
  ["llm_chat", () => t("system.cap.llm_chat")],
  ["llm_chat_small", () => t("system.cap.llm_chat_small")],
  ["llm_embedding", () => t("system.cap.llm_embedding")],
  ["llm_reranker", () => t("system.cap.llm_reranker")],
  ["llm_vision", () => t("system.cap.llm_vision")],
  ["metrics_enabled", () => t("system.cap.metrics_enabled")],
];
const SECRET_KEYS = [
  ["llm_chat_api_key", () => t("system.sec.llm_chat_api_key")],
  ["llm_embedding_api_key", () => t("system.sec.llm_embedding_api_key")],
  ["llm_reranker_api_key", () => t("system.sec.llm_reranker_api_key")],
  ["llm_vision_api_key", () => t("system.sec.llm_vision_api_key")],
  ["ldap_service_password", () => t("system.sec.ldap_service_password")],
  ["postgres_dsn", () => t("system.sec.postgres_dsn")],
  ["oauth_signing_key", () => t("system.sec.oauth_signing_key")],
  ["auth_token", () => t("system.sec.auth_token")],
];
const AUTH_MODE = {
  off: () => t("system.authmode.off"),
  token: () => t("system.authmode.token"),
  ldap: () => t("system.authmode.ldap"),
  oauth: () => t("system.authmode.oauth"),
};
const BACKUP_STRATEGY = {
  snapshot: () => t("system.backup.snapshot"),
};

function configCard() {
  const c = state.cfg;
  if (!c) return "";
  const cap = c.capability ?? {};
  const auth = c.auth ?? {};
  const secrets = auth.secrets ?? {};
  const rt = c.runtime ?? {};
  const gov = c.governance ?? {};
  const bk = c.backup ?? {};
  const ing = c.ingest ?? {};
  const gateList = gov.require_approval ?? [];
  const gate = gateList.length
    ? gateList.map((s) => scopeHtml(s)).join(" ")
    : `<span class="text-body-3">${t("system.gov.none")}</span>`;
  return `
<div class="lt-card" style="margin-bottom:16px">
  <div class="lt-card-head"><span>${t("system.capability")}</span>
    <span class="extra text-body-3">${t("system.capability.note")}</span></div>
  <div class="lt-card-body" style="display:grid;grid-template-columns:repeat(auto-fit,minmax(300px,1fr));gap:16px">
    ${group(t("system.grp.capability"),
      CAP_KEYS.map(([k, name]) => namedRow(k, name(), onOff(cap[k]))).join(""))}
    ${group(t("system.grp.auth"),
      row(t("system.auth.mode"), named(auth.mode, nameOr(AUTH_MODE, auth.mode))))}
    ${group(t("system.secrets"),
      SECRET_KEYS.map(([k, name]) => namedRow(k, name(), secretTag(secrets[k]))).join(""))}
    ${group(t("system.grp.runtime"),
      row(t("system.runtime.rate_limit"), rt.rate_limit_per_min ?? 0)
      + row(t("system.runtime.retention"), rt.transcript_retention_days ?? 0))}
    ${group(t("system.grp.governance"),
      row(t("system.gov.require_approval"), gate)
      + row(t("system.gov.min_confidence"), gov.auto_approve_min_confidence ?? "—"))}
    ${group(t("system.grp.backup"),
      row(t("system.backup.strategy"), named(bk.strategy, nameOr(BACKUP_STRATEGY, bk.strategy)))
      + row(t("system.backup.interval"), bk.interval_secs ?? 0)
      + row(t("system.backup.keep.label"), bk.keep ?? 0))}
    ${group(t("system.grp.ingest"),
      row(t("system.ingest.roots_agents"), ing.roots_agents ?? 0)
      + row(t("system.ingest.roots_total"), ing.roots_total ?? 0),
      t("system.ingest.note"))}
  </div>
</div>`;
}

function backupCard() {
  const b = state.backup;
  if (!b) return "";
  const snaps = b.snapshots ?? [];
  const table = snaps.length
    ? `<div class="lt-tablewrap"><table class="lt-table">
      <thead><tr><th>${t("system.backup.h.name")}</th><th>${t("system.backup.h.size")}</th>
        <th>${t("stat.h.at")}</th></tr></thead>
      <tbody>${snaps.map((s) => `
        <tr><td><code>${esc(s.name)}</code></td>
          <td class="text-body-3">${fmtBytes(s.size_bytes)}</td>
          <td style="white-space:nowrap">${relAt(s.modified)}</td></tr>`).join("")}
      </tbody></table></div>`
    : `<div class="lt-empty">${t("system.backup.empty")}</div>`;
  return `
<div class="lt-card">
  <div class="lt-card-head"><span>${t("system.backup")}</span>
    <span class="extra text-body-3">${t("system.backup.keep", { n: esc(b.keep ?? 0) })}
      · ${t("system.backup.latest")}: ${b.latest_success ? relAt(b.latest_success) : "—"}</span></div>
  <div class="lt-card-body p0">${table}</div>
</div>`;
}

function render() {
  const pending = loadView(state, `<div class="lt-card lt-spinmask"><div class="lt-card-body">
        <div class="skeleton" style="width:60%"></div>
        <div class="skeleton" style="width:92%"></div>
      </div><span class="lt-spin"></span></div>`);
  if (pending) { $("page-body").innerHTML = pending; return; }
  $("page-body").innerHTML = `${configCard()}${backupCard()}`;
}

async function reload() {
  await load(state, render, async (signal) => {
    // 三请求失败高度相关——all 任一失败统一横幅；范围名称失败不拖垮主面
    const [cfg, backup] = await Promise.all([
      api("/api/system/config", { signal }),
      api("/api/system/backup", { signal }),
      loadScopeNames(),
    ]);
    return { cfg, backup };
  });
}

app.actions.innerHTML = `<a class="lt-btn" href="/app/settings">${t("system.btn.settings")}</a>`;

reload();
refetchOnReturn(reload); // 回到本页（bfcache 恢复 / 切回标签页 / 网络恢复）时重验：走后台——没成功加载过的页面照首载分支重跑，见 common.js
