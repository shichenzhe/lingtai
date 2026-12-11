// 系统设置 · 模型接入（超管）：五个槽位（主模型 / 轻量模型 / 向量 / 重排 /
// 视觉）各一张卡片——服务地址、模型名、访问密钥 + 测试连接 + 保存 /
// 清除本项设置。配置文件的 [llm.*] 是基线，这里保存的整项覆盖，清除即回
// 基线；保存写库内加密文档并热刷新运行中的客户端槽位——即时生效
//（页头仅在热刷新面未装配的罕见形态提示待重启）。
// 数据面：GET/PUT/DELETE /api/system/settings/llm、POST …/test（探测不落库，
// 恒 200，结果内联）。密钥只在保存请求里明文出现一次，读接口只回「是否
// 已设置」与尾 4 位；留空 = 沿用，「清除」= 显式清空。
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

const state = { view: null, clearing: new Set(), loading: true };

const app = init({
  active: "/app/settings", area: t("nav.group.admin"), crumb: t("nav.settings"),
  title: t("nav.settings"), sub: t("set.intro"),
});
const { banner } = app;

const slotCfg = (slot) => state.view?.saved?.[slot] ?? state.view?.running?.[slot] ?? {};
const hasOverride = (slot) => state.view?.saved?.[slot] != null;
// 库内文档与本次进程生效值不一致 = 该槽有改动待生效（热加载后
// 恒一致——仅热刷新面未装配的罕见形态可见）
const isPending = (slot) => JSON.stringify(state.view?.saved?.[slot] ?? null)
  !== JSON.stringify(state.view?.running?.[slot] ?? null);

async function reload() {
  state.loading = true;
  render();
  try {
    state.view = await api("/api/system/settings/llm");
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
  const cfg = { base_url: String(f.get("base_url") ?? "").trim(), model: String(f.get("model") ?? "").trim() };
  if (!/^https?:\/\/\S+$/i.test(cfg.base_url)) {
    fieldError(`${slot}.base_url`, t("set.err.url"));
    return null;
  }
  if (!cfg.model) {
    fieldError(`${slot}.model`, t("set.err.model"));
    return null;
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

// 密钥提示：清除态 / 已保存（尾号 + 清除入口）/ 未保存
function keyHintHtml(slot) {
  const cfg = slotCfg(slot);
  const link = (op, label) => ` <button type="button" class="lt-btn link sm" data-op="${op}">${esc(label)}</button>`;
  if (state.clearing.has(slot)) return esc(t("set.key.clearing")) + link("unclearkey", t("set.op.unclearkey"));
  if (cfg.api_key_set) return esc(t("set.key.set", { hint: cfg.api_key_hint ?? "" })) + link("clearkey", t("set.op.clearkey"));
  return esc(t("set.key.none"));
}

function cardHtml(slot) {
  const cfg = slotCfg(slot);
  const pending = isPending(slot);
  const source = hasOverride(slot) ? t("set.source.saved")
    : state.view?.running?.[slot] != null ? t("set.source.file") : t("set.source.none");
  const readonly = !state.view?.secrets_ready;
  const dis = readonly ? " disabled" : "";
  const clearable = hasOverride(slot) && !readonly;
  const keyHint = keyHintHtml(slot);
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
  const err = '<div class="lt-field-error" style="display:none" aria-live="polite"></div>';
  return `
<div class="lt-card set-card" data-slot="${slot}">
  <div class="lt-card-head"><span>${esc(SLOT_NAME[slot]())}</span>
    <span class="extra">
      <span class="lt-tag default no-dot" data-source>${esc(source)}</span>
      <span class="lt-tag gold no-dot" data-pending${pending ? "" : " hidden"}>${t("set.pending")}</span>
    </span></div>
  <div class="lt-card-body">
    <div class="set-note" data-note>${esc(SLOT_NOTE[slot](state.view?.vector_dims ?? ""))}</div>
    <form class="set-form" novalidate>
      <div class="lt-field" data-field="${slot}.base_url"><label>${t("set.f.base_url")}</label>
        <input class="lt-input" name="base_url" value="${esc(cfg.base_url ?? "")}" placeholder="${t("set.ph.base_url")}" autocomplete="off"${dis}>${err}</div>
      <div class="lt-field" data-field="${slot}.model"><label>${t("set.f.model")}</label>
        <input class="lt-input" name="model" value="${esc(cfg.model ?? "")}" placeholder="${t("set.ph.model")}" autocomplete="off"${dis}>${err}</div>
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

function bannersHtml() {
  const v = state.view ?? {};
  const keyNote = v.key_source === "file" ? t("set.key.file", { path: v.key_path ?? "" })
    : v.key_source === "config" ? t("set.key.config") : t("set.key.unavailable");
  return `<div class="lt-notes">
  ${v.secrets_ready ? "" : `<div class="lt-note error" data-nokey>${esc(t("set.nokey"))}</div>`}
  ${v.unreadable ? `<div class="lt-note warn" data-unreadable>${esc(t("set.unreadable"))}</div>` : ""}
  ${v.restart_required ? `<div class="lt-note warn" data-restart>${esc(t("set.restart"))}</div>` : ""}
  <div class="lt-note">${esc(keyNote)}</div>
</div>`;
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
  $("page-body").innerHTML = `<div id="settings">
  ${bannersHtml()}
  <div class="set-grid">${SLOTS.map(cardHtml).join("")}</div>
</div>`;
  wireClearErrors("#settings");
}

// 只重画一张卡片与提示条：其它卡片里未保存的输入不受影响
function renderCard(slot) {
  q(`#settings [data-slot="${slot}"]`).outerHTML = cardHtml(slot);
  q("#settings .lt-notes").outerHTML = bannersHtml();
  wireClearErrors(`#settings [data-slot="${slot}"]`);
}

async function saveSlot(card) {
  const slot = card.dataset.slot;
  const cfg = readForm(card);
  if (!cfg) return;
  const restore = busy(card.querySelector('button[type="submit"]'));
  try {
    const r = await api("/api/system/settings/llm", { method: "PUT", body: JSON.stringify({ [slot]: cfg }) });
    state.view.saved = r.saved;
    state.view.restart_required = r.restart_required;
    state.clearing.delete(slot);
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
  try {
    const r = await api("/api/system/settings/llm", { method: "PUT", body: JSON.stringify({ [slot]: null }) });
    state.view.saved = r.saved;
    state.view.restart_required = r.restart_required;
    state.clearing.delete(slot);
    renderCard(slot);
    message(t("set.done.cleared"));
  } catch (e) {
    showSaveError(slot, e);
  }
  restore();
}

$("page-body").addEventListener("click", async (ev) => {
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

$("page-body").addEventListener("submit", async (ev) => {
  const form = ev.target.closest("form.set-form");
  if (!form) return;
  ev.preventDefault();
  await saveSlot(form.closest("[data-slot]"));
});

reload();
