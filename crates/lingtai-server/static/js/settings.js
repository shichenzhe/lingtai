// 系统设置 · 模型接入（超管）：五个槽位（主模型 / 轻量模型 / 向量 / 重排 /
// 视觉）按页签切换——页签标题带来源标签，本身就是「哪些已配置」的总览；
// 当前页签记进网址（#槽位），可直达、刷新不丢。每个页签一张卡片：服务
// 地址、模型名、访问密钥 + 测试连接 + 保存 / 清除本项设置。配置文件的
// [llm.*] 是基线，这里保存的整项覆盖，清除即回基线；保存写库内加密文档
// 并热刷新运行中的客户端槽位——即时生效；多副本部署下其它进程最迟约
// 30 秒从库里重取。
// 数据面：GET/PUT/DELETE /api/system/settings/llm、POST …/test（探测不落库，
// 恒 200，结果内联）。密钥只在保存请求里明文出现一次，读接口只回「是否
// 已设置」与尾 4 位；留空 = 沿用（已存的，或配置文件里的），「清除」=
// 显式清空。
// 重排槽有接口形态（TEI / Cohere）：TEI 没有模型名概念，该形态下不收模型名。
import { $, api, esc, init, message, confirmAction, busy } from "./common.js";
import { t } from "./i18n.js";

const q = (sel) => document.querySelector(sel);

const SLOTS = ["chat", "chat_small", "embedding", "reranker", "vision"];
const IS_CHAT = (slot) => slot !== "embedding" && slot !== "reranker";
// 槽位名称与说明（静态引用：键集守卫看得见）
const SLOT_NAME = {
  chat: () => t("set.slot.chat"),
  chat_small: () => t("set.slot.chat_small"),
  embedding: () => t("set.slot.embedding"),
  reranker: () => t("set.slot.reranker"),
  vision: () => t("set.slot.vision"),
};
const SLOT_NOTE = {
  chat: () => t("set.note.chat"),
  chat_small: () => t("set.note.chat_small"),
  embedding: (dims) => t("set.note.embedding", { dims }),
  reranker: () => t("set.note.reranker"),
  vision: () => t("set.note.vision"),
};
// 重排接口形态的选项名（静态引用同上）
const FORMAT_NAME = {
  tei: () => t("set.opt.format.tei"),
  cohere: () => t("set.opt.format.cohere"),
};

const tabFromHash = () => {
  const h = location.hash.slice(1);
  return SLOTS.includes(h) ? h : "chat";
};
const state = { view: null, clearing: new Set(), loading: true, tab: tabFromHash(), reembedHint: false };

const app = init({
  active: "/app/settings", area: t("nav.group.admin"), crumb: t("nav.settings"),
  title: t("nav.settings"), sub: t("set.intro"),
});
const { banner } = app;

const slotCfg = (slot) => state.view?.saved?.[slot] ?? state.view?.running?.[slot] ?? {};
const hasOverride = (slot) => state.view?.saved?.[slot] != null;
// 来源标签：库内覆盖 → 配置文件 → 未配置（页签与卡头同源）
const sourceOf = (slot) =>
  hasOverride(slot) ? t("set.source.saved")
  : state.view?.running?.[slot] != null ? t("set.source.file") : t("set.source.none");
// 向量模型的身份 = 服务地址 + 模型名（密钥、查询前缀不影响已存向量）；
// 未配置 → null
const modelOf = (slot) => {
  const cfg = slotCfg(slot);
  return cfg?.model ? `${String(cfg.base_url ?? "").replace(/\/+$/, "")}|${cfg.model}` : null;
};
async function refreshView() {
  state.view = await api("/api/system/settings/llm");
}
// 保存或清除前后，生效的向量模型是否换成了另一个：换过 = 库里已有的向量
// 仍是旧模型算的，要提示重嵌。回落到「没有向量模型」不算（没有模型可用
// 来重嵌）；首次配置也不算（`before` 为空，库里没有旧向量）
const switchedEmbedModel = (before) =>
  before != null && modelOf("embedding") != null && modelOf("embedding") !== before;
async function reload() {
  state.loading = true;
  render();
  try {
    await refreshView();
  } catch (e) {
    banner(e.message);
  }
  state.loading = false;
  render();
}

function fieldError(name, text) {
  const el = q(`#settings [data-field="${name}"] .lt-field-error`);
  if (!el) return;
  el.textContent = text ?? "";
  el.style.display = text ? "" : "none";
}

// 写请求失败：带本槽字段的校验错落字段下，其余走页头横幅
function showSaveError(slot, e) {
  if (e.field && String(e.field).startsWith(`${slot}.`)) {
    fieldError(e.field, e.body?.error ?? e.message);
  } else {
    banner(e.message);
  }
}

// 表单值 → 该槽配置：必填校验（地址须 http(s)、模型名非空）落字段下；
// 密钥留空不带键（= 沿用），「清除」态带空串（= 清空）
function readForm(card) {
  const slot = card.dataset.slot;
  const f = new FormData(card.querySelector("form"));
  const cfg = { base_url: String(f.get("base_url") ?? "").trim() };
  if (!/^https?:\/\/\S+$/i.test(cfg.base_url)) {
    fieldError(`${slot}.base_url`, t("set.err.url"));
    return null;
  }
  if (slot === "reranker") cfg.format = f.get("format") === "cohere" ? "cohere" : "tei";
  // 重排的 TEI 形态没有模型名概念：不收也不发
  if (slot !== "reranker" || cfg.format === "cohere") {
    cfg.model = String(f.get("model") ?? "").trim();
    if (!cfg.model) {
      fieldError(`${slot}.model`, t("set.err.model"));
      return null;
    }
  }
  const key = String(f.get("api_key") ?? "").trim();
  if (state.clearing.has(slot)) cfg.api_key = "";
  else if (key) cfg.api_key = key;
  const thinking = String(f.get("enable_thinking") ?? "");
  if (IS_CHAT(slot) && thinking) cfg.enable_thinking = thinking === "true";
  const prefix = String(f.get("query_prefix") ?? "").trim();
  if (slot === "embedding" && prefix) cfg.query_prefix = prefix;
  return cfg;
}

// 密钥提示：清除态 / 已存（尾号 + 清除入口；配置文件里的密钥另起一句）/
// 未保存
function keyHintHtml(slot) {
  const cfg = slotCfg(slot);
  const link = (op, label) => ` <button type="button" class="lt-btn link sm" data-op="${op}">${esc(label)}</button>`;
  if (state.clearing.has(slot)) return esc(t("set.key.clearing")) + link("unclearkey", t("set.op.unclearkey"));
  if (cfg.api_key_set) {
    const text = hasOverride(slot)
      ? t("set.key.set", { hint: cfg.api_key_hint ?? "" })
      : t("set.key.baseline", { hint: cfg.api_key_hint ?? "" });
    return esc(text) + link("clearkey", t("set.op.clearkey"));
  }
  return esc(t("set.key.none"));
}

function cardHtml(slot) {
  const cfg = slotCfg(slot);
  const source = sourceOf(slot);
  const readonly = !state.view?.secrets_ready;
  const dis = readonly ? " disabled" : "";
  const clearable = hasOverride(slot) && !readonly;
  const keyHint = keyHintHtml(slot);
  const err = '<div class="lt-field-error" style="display:none" aria-live="polite"></div>';
  // 重排：接口形态下拉；TEI 形态下模型名收起（没有这个概念）
  const cohere = slot === "reranker" && cfg.format === "cohere";
  const format = slot === "reranker"
    ? `<div class="lt-field" data-field="reranker.format"><label>${t("set.f.format")}</label>
        <select class="lt-select" name="format"${dis}>
          <option value="tei"${cohere ? "" : " selected"}>${FORMAT_NAME.tei()}</option>
          <option value="cohere"${cohere ? " selected" : ""}>${FORMAT_NAME.cohere()}</option>
        </select><div class="lt-field-hint">${t("set.hint.format")}</div></div>`
    : "";
  const model = `<div class="lt-field" data-field="${slot}.model"${slot === "reranker" && !cohere ? " hidden" : ""}><label>${t("set.f.model")}</label>
        <input class="lt-input" name="model" value="${esc(cfg.model ?? "")}" placeholder="${t("set.ph.model")}" autocomplete="off"${dis}>${err}</div>`;
  const thinking = IS_CHAT(slot)
    ? `<div class="lt-field"><label>${t("set.f.thinking")}</label>
        <select class="lt-select" name="enable_thinking"${dis}>
          <option value=""${cfg.enable_thinking == null ? " selected" : ""}>${t("set.opt.thinking.default")}</option>
          <option value="true"${cfg.enable_thinking === true ? " selected" : ""}>${t("set.opt.thinking.on")}</option>
          <option value="false"${cfg.enable_thinking === false ? " selected" : ""}>${t("set.opt.thinking.off")}</option>
        </select><div class="lt-field-hint">${t("set.hint.thinking")}</div></div>`
    : "";
  const prefix = slot === "embedding"
    ? `<div class="lt-field"><label>${t("set.f.query_prefix")}</label>
        <input class="lt-input" name="query_prefix" value="${esc(cfg.query_prefix ?? "")}" autocomplete="off"${dis}>
        <div class="lt-field-hint">${t("set.hint.query_prefix")}</div></div>`
    : "";
  return `
<div class="lt-card set-card" data-slot="${slot}">
  <div class="lt-card-head"><span>${esc(SLOT_NAME[slot]())}</span>
    <span class="extra">
      <span class="lt-tag default no-dot" data-source>${esc(source)}</span>
    </span></div>
  <div class="lt-card-body">
    <div class="set-note" data-note>${esc(SLOT_NOTE[slot](state.view?.vector_dims ?? ""))}</div>
${reembedHintHtml(slot)}
    <form class="set-form" novalidate>
      <div class="lt-field" data-field="${slot}.base_url"><label>${t("set.f.base_url")}</label>
        <input class="lt-input" name="base_url" value="${esc(cfg.base_url ?? "")}" placeholder="${t("set.ph.base_url")}" autocomplete="off"${dis}>${err}</div>
      ${format}${model}
      <div class="lt-field" data-field="${slot}.api_key"><label>${t("set.f.api_key")}</label>
        <input class="lt-input" type="password" name="api_key" value="" autocomplete="new-password"${dis}>
        <div class="lt-field-hint" data-keyhint>${keyHint}</div></div>
      ${thinking}${prefix}
      <div class="set-actions">
        <button class="lt-btn" type="button" data-op="test"${dis}>${t("set.op.test")}</button>
        <button class="lt-btn primary" type="submit"${dis}>${t("common.save")}</button>
        <button class="lt-btn link" type="button" data-op="clear"${clearable ? "" : " hidden"}>${t("set.op.clear")}</button>
      </div>
      <div class="set-result" data-result aria-live="polite"></div>
    </form>
  </div>
</div>`;
}

// 更换向量模型后的提示：库里已有的向量仍是旧模型算的，缺行回填不重算它们
// ——给出强制重嵌的命令（保存时模型身份变了才出，见 saveSlot）
function reembedHintHtml(slot) {
  if (slot !== "embedding" || !state.reembedHint) return "";
  return `<div class="lt-note warn set-reembed" data-reembed-hint aria-live="polite">${esc(t("set.reembed.hint"))} <code>${esc(t("set.reembed.cmd"))}</code></div>`;
}

function bannersHtml() {
  const v = state.view ?? {};
  const keyNote = v.key_source === "file" ? t("set.key.file", { path: v.key_path ?? "" })
    : v.key_source === "config" ? t("set.key.config") : t("set.key.unavailable");
  return `<div class="lt-notes">
  ${v.secrets_ready ? "" : `<div class="lt-note error" data-nokey>${esc(t("set.nokey"))}</div>`}
  ${v.unreadable ? `<div class="lt-note warn" data-unreadable>${esc(t("set.unreadable"))}</div>` : ""}
  <div class="lt-note">${esc(keyNote)}</div>
</div>`;
}

// 页签条：标题 + 来源标签（哪些已配置、来自哪里一眼看完）
function tabsHtml() {
  const on = (slot) => slot === state.tab;
  return `<div class="lt-tabs set-tabs" role="tablist">${SLOTS.map((slot) =>
    `<button type="button" role="tab" data-tab="${slot}" aria-selected="${on(slot)}" class="${on(slot) ? "active" : ""}">${esc(SLOT_NAME[slot]())}<span class="lt-tag default no-dot">${esc(sourceOf(slot))}</span></button>`,
  ).join("")}</div>`;
}

// 显示态与页签高亮同步（切页签、保存后重画页签条都走这里）
function syncTabs() {
  for (const b of document.querySelectorAll("#settings [data-tab]")) {
    const on = b.dataset.tab === state.tab;
    b.classList.toggle("active", on);
    b.setAttribute("aria-selected", String(on));
  }
  for (const p of document.querySelectorAll("#settings [data-panel]")) {
    p.hidden = p.dataset.panel !== state.tab;
  }
}

// 切页签只换显示（不重画）：别的页签里没保存的输入原样保留；网址记下
// 当前页签（替换而不新增历史条目——后退仍回到上一页）
function switchTab(slot) {
  state.tab = slot;
  history.replaceState(null, "", `#${slot}`);
  syncTabs();
}

// 出错后一旦输入即清该字段的错
function wireClearErrors(scope) {
  for (const inp of document.querySelectorAll(`${scope} input, ${scope} select`)) {
    inp.addEventListener("input", () => fieldError(inp.closest("[data-field]").dataset.field, ""));
  }
}

function render() {
  if (state.loading) {
    $("page-body").innerHTML = `<div class="lt-card lt-spinmask"><div class="lt-card-body">
        <div class="skeleton" style="width:60%"></div><div class="skeleton" style="width:92%"></div>
      </div><span class="lt-spin"></span></div>`;
    return;
  }
  // 五张卡片都在页面里，只显示当前页签的那张
  $("page-body").innerHTML = `<div id="settings">
  ${bannersHtml()}
  ${tabsHtml()}
  ${SLOTS.map((slot) => `<div class="set-panel" data-panel="${slot}"${slot === state.tab ? "" : " hidden"}>${cardHtml(slot)}</div>`).join("")}
</div>`;
  wireClearErrors("#settings");
}

// 只重画一张卡片、页签条与提示条：其它卡片里未保存的输入不受影响
function renderCard(slot) {
  q(`#settings [data-slot="${slot}"]`).outerHTML = cardHtml(slot);
  q("#settings .lt-tabs").outerHTML = tabsHtml();
  q("#settings .lt-notes").outerHTML = bannersHtml();
  syncTabs();
  wireClearErrors(`#settings [data-slot="${slot}"]`);
}

async function saveSlot(card) {
  const slot = card.dataset.slot;
  const cfg = readForm(card);
  if (!cfg) return;
  const restore = busy(card.querySelector('button[type="submit"]'));
  const prevModel = slot === "embedding" ? modelOf(slot) : null;
  try {
    await api("/api/system/settings/llm", { method: "PUT", body: JSON.stringify({ [slot]: cfg }) });
    state.clearing.delete(slot);
    await refreshView(); // 运行态已随热刷新变了：读回再重画
    // 换了向量模型才提示重嵌；首次配置时库里没有旧向量，不提示
    if (slot === "embedding" && switchedEmbedModel(prevModel)) state.reembedHint = true;
    renderCard(slot);
    message(t("set.done.saved"));
  } catch (e) {
    showSaveError(slot, e);
  }
  restore();
}

// 探测：用表单里的当前值（未保存也可测）；未输入新密钥则不带键，服务端
// 沿用已存密钥。结果内联在卡片底部
async function testSlot(card) {
  const slot = card.dataset.slot;
  const out = card.querySelector("[data-result]");
  const cfg = readForm(card);
  if (!cfg) return;
  const restore = busy(card.querySelector('[data-op="test"]'));
  out.className = "set-result";
  out.textContent = "…";
  try {
    const r = await api("/api/system/settings/llm/test", {
      method: "POST", body: JSON.stringify({ slot, config: cfg }),
    });
    out.classList.toggle("ok", !!r.ok);
    out.textContent = r.ok ? t("set.test.ok", { ms: r.latency_ms }) : t("set.test.fail", { detail: r.detail });
  } catch (e) {
    showSaveError(slot, e);
    out.textContent = "";
  }
  restore();
}

async function clearSlot(card) {
  const slot = card.dataset.slot;
  const ok = await confirmAction({ title: t("set.clear.title"), body: t("set.clear.body"), okText: t("set.op.clear") });
  if (!ok) return;
  const restore = busy(card.querySelector('[data-op="clear"]'));
  const prevModel = slot === "embedding" ? modelOf(slot) : null;
  try {
    await api("/api/system/settings/llm", { method: "PUT", body: JSON.stringify({ [slot]: null }) });
    state.clearing.delete(slot);
    await refreshView();
    // 清除后回落到配置文件里的另一个向量模型：同样是换了模型，提示保留；
    // 回落到没有向量模型则收起
    if (slot === "embedding") state.reembedHint = switchedEmbedModel(prevModel);
    renderCard(slot);
    message(t("set.done.cleared"));
  } catch (e) {
    showSaveError(slot, e);
  }
  restore();
}

$("page-body").addEventListener("click", async (ev) => {
  const tab = ev.target.closest("#settings [data-tab]");
  if (tab) {
    switchTab(tab.dataset.tab);
    return;
  }
  const b = ev.target.closest("[data-op]");
  if (!b) return;
  const card = b.closest("[data-slot]");
  if (!card) return;
  const slot = card.dataset.slot;
  // 密钥「清除 / 撤销」只换提示条——卡片里其它未保存的输入原样保留
  if (b.dataset.op === "clearkey" || b.dataset.op === "unclearkey") {
    if (b.dataset.op === "clearkey") state.clearing.add(slot);
    else state.clearing.delete(slot);
    card.querySelector("[data-keyhint]").innerHTML = keyHintHtml(slot);
  } else if (b.dataset.op === "test") {
    await testSlot(card);
  } else if (b.dataset.op === "clear") {
    await clearSlot(card);
  }
});

// 重排切接口形态：只换模型名的显示，卡片里其它输入不动
$("page-body").addEventListener("change", (ev) => {
  if (!ev.target.matches('#settings select[name="format"]')) return;
  const card = ev.target.closest("[data-slot]");
  const model = card.querySelector('[data-field="reranker.model"]');
  model.hidden = ev.target.value !== "cohere";
  fieldError("reranker.model", "");
});

$("page-body").addEventListener("submit", async (ev) => {
  const form = ev.target.closest("form.set-form");
  if (!form) return;
  ev.preventDefault();
  await saveSlot(form.closest("[data-slot]"));
});

// 手改网址锚点（或从别处带着锚点回到本页）同样切页签
window.addEventListener("hashchange", () => switchTab(tabFromHash()));
// 进页面即把当前页签记进网址：地址栏复制出去就能直达
history.replaceState(null, "", `#${state.tab}`);
// 顶层兜底：取数失败已由 reload 内部落横幅，这里只接漏出的意外（渲染 / DOM），不让它成为无人接的拒绝
reload().catch((e) => banner(e?.message ?? String(e)));
