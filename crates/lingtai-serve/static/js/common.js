// 灵台静态前端 · 页面公共层（AntD 交互原语 + 主题 + Layout 注入）
// 每页 html 只写 <main> 结构与页面 js；Sider/Header 由 init() 注入。
import { api, esc } from "./api.js";

const $ = (id) => document.getElementById(id);

/* ---------- 主题三态（跟随系统/浅/深，localStorage 记忆） ---------- */

const THEME_KEY = "lt-theme";
const prefMq = matchMedia("(prefers-color-scheme: dark)");

export function applyTheme(mode) {
  const dark = mode === "dark" || (mode === "auto" && prefMq.matches);
  document.documentElement.dataset.bsTheme = dark ? "dark" : "light";
  const btn = $("btn-theme");
  if (btn) {
    btn.textContent = mode === "auto" ? "◑ 跟随系统" : mode === "light" ? "☀ 浅色" : "🌙 深色";
  }
}

function cycleTheme() {
  let mode = localStorage.getItem(THEME_KEY) ?? "auto";
  mode = mode === "auto" ? "light" : mode === "light" ? "dark" : "auto";
  localStorage.setItem(THEME_KEY, mode);
  applyTheme(mode);
}

/* ---------- AntD 交互原语 ---------- */

export function message(msg, ok = true) {
  let host = $("lt-message");
  if (!host) {
    host = document.createElement("div");
    host.id = "lt-message";
    host.className = "lt-message";
    document.body.appendChild(host);
  }
  const el = document.createElement("div");
  el.className = `item ${ok ? "ok" : "err"}`;
  el.innerHTML = `<span class="dot"></span><span>${esc(msg)}</span>`;
  host.appendChild(el);
  setTimeout(() => { el.style.opacity = "0"; el.style.transition = "opacity .3s"; }, 2400);
  setTimeout(() => el.remove(), 2800);
}

export function confirmAction({ title, body, danger = false, okText = "确 定" }) {
  return new Promise((resolve) => {
    let dlg = $("lt-confirm");
    if (!dlg) {
      dlg = document.createElement("dialog");
      dlg.id = "lt-confirm";
      dlg.className = "lt-modal";
      dlg.innerHTML = `
        <div class="lt-modal-head"><span class="icon" data-icon>!</span><span data-title></span></div>
        <div class="lt-modal-body" data-body></div>
        <div class="lt-modal-foot">
          <button class="lt-btn" data-cancel>取 消</button>
          <button class="lt-btn primary" data-ok>确 定</button>
        </div>`;
      document.body.appendChild(dlg);
    }
    dlg.querySelector("[data-title]").textContent = title;
    dlg.querySelector("[data-body]").textContent = body;
    const icon = dlg.querySelector("[data-icon]");
    icon.className = `icon${danger ? " danger" : ""}`;
    const okBtn = dlg.querySelector("[data-ok]");
    okBtn.textContent = okText;
    okBtn.className = `lt-btn ${danger ? "danger" : "primary"}`;
    const onClose = () => { dlg.removeEventListener("close", onClose); resolve(dlg.returnValue === "ok"); };
    okBtn.onclick = () => { dlg.returnValue = "ok"; dlg.close(); };
    dlg.querySelector("[data-cancel]").onclick = () => { dlg.returnValue = ""; dlg.close(); };
    dlg.addEventListener("close", onClose);
    dlg.showModal();
  });
}

export function busy(btn) {
  const prev = btn.innerHTML;
  btn.disabled = true;
  btn.innerHTML = `<span class="spin"></span>执行中`;
  return () => { btn.disabled = false; btn.innerHTML = prev; };
}

/* 密钥一次可见模态（用户 token / webhook secret 共用）：明文仅此一次展示 */
export function showSecret(title, secret) {
  let dlg = $("lt-secret");
  if (!dlg) {
    dlg = document.createElement("dialog");
    dlg.id = "lt-secret";
    dlg.className = "lt-modal";
    dlg.innerHTML = `
      <div class="lt-modal-head"><span class="icon">🔑</span><span data-title></span></div>
      <div class="lt-modal-body">
        <p class="text-body-3" style="margin:0 0 10px">明文仅此一次可见（服务端只存 hash 或此后只回尾 4 位）；请立即复制保存：</p>
        <div style="display:flex;gap:8px;align-items:center">
          <code data-secret style="flex:1; word-break:break-all; padding:8px 10px;
            background:var(--ant-bg-spotlight); border-radius:6px"></code>
          <button class="lt-btn sm" id="secret-copy">复制</button>
        </div>
      </div>
      <div class="lt-modal-foot"><button class="lt-btn primary" id="secret-close">我已保存</button></div>`;
    document.body.appendChild(dlg);
    $("secret-copy").onclick = async () => {
      try { await navigator.clipboard.writeText(dlg.querySelector("[data-secret]").textContent); message("已复制到剪贴板"); }
      catch { message("复制失败，请手动选择复制", false); }
    };
    $("secret-close").onclick = () => dlg.close();
  }
  dlg.querySelector("[data-title]").textContent = title;
  dlg.querySelector("[data-secret]").textContent = secret;
  dlg.showModal();
}

export function alertHost() {
  const el = $("lt-alert");
  el.style.display = "flex";
  return (msg) => { el.querySelector("[data-text]").textContent = msg; el.style.display = "flex"; };
}

/* ---------- Layout 注入（Sider + Header） ---------- */

const MENU = [
  ["group", "工作台"],
  ["/app/search", "search", "搜索"],
  ["/app/memories", "db", "记忆"],
  ["/app/transcripts", "chat", "会话"],
  ["/app/review", "review", "审核队列"],
  ["/app/handoffs", "doc", "交接单"],
  ["/app/stats", "chart", "统计"],
  ["group", "管理"],
  ["/app/acl", "shield", "ACL 治理"],
  ["/app/users", "user", "用户"],
  ["/app/teams", "team", "团队·项目"],
  ["/app/webhooks", "hook", "Webhooks"],
];

const ICONS = {
  search: '<circle cx="10.5" cy="10.5" r="6.5"/><path d="M15.5 15.5 21 21"/>',
  db: '<ellipse cx="12" cy="5.5" rx="8" ry="3"/><path d="M4 5.5v6c0 1.66 3.58 3 8 3s8-1.34 8-3v-6"/><path d="M4 11.5v6c0 1.66 3.58 3 8 3s8-1.34 8-3v-6"/>',
  chat: '<path d="M21 12a8 8 0 0 1-8 8H4l2.5-2.5A8 8 0 1 1 21 12z"/>',
  review: '<path d="M4 6h16M4 12l2 2 3-4M4 19h16M13 15l2 2 3-4"/>',
  doc: '<path d="M6 3h9l4 4v14H6z"/><path d="M14 3v5h5"/><path d="M9 13h7M9 17h5"/>',
  chart: '<path d="M4 20V10M10 20V4M16 20v-7M21 20H3"/>',
  shield: '<path d="M12 3l8 3v6c0 4.4-3.4 7.6-8 9-4.6-1.4-8-4.6-8-9V6z"/>',
  user: '<circle cx="12" cy="8" r="4"/><path d="M4 21c0-4 3.6-6 8-6s8 2 8 6"/>',
  team: '<circle cx="9" cy="8" r="3.5"/><path d="M2.5 20c0-3.4 2.9-5 6.5-5s6.5 1.6 6.5 5"/><circle cx="17" cy="9" r="2.5"/><path d="M15.5 15.2c2.9.3 6 1.5 6 4.8"/>',
  hook: '<path d="M18 16.98h-5.99c-1.66 0-3.01-1.34-3.01-3s1.34-3 3-3h.01"/><path d="M16 8l4-4M20 8l-4-4"/>',
};

export function init(opts = {}) {
  const active = opts.active ?? "";
  const area = opts.area ?? "工作台";
  const sider = document.createElement("aside");
  sider.className = "lt-sider";
  sider.innerHTML = `<div class="lt-brand">灵台</div><nav class="lt-menu">${
    MENU.map((m) => m[0] === "group"
      ? `<div class="lt-menu-group">${esc(m[1])}</div>`
      : `<a href="${m[0]}"${m[0] === active ? ' class="active"' : ""}>${
          m[1] ? `<svg viewBox="0 0 24 24" class="mi">${ICONS[m[1]] ?? ""}</svg>` : ""
        }${esc(m[2])}</a>`).join("")
  }</nav>`;
  const main = document.createElement("div");
  main.className = "lt-main";
  main.innerHTML = `
    <header class="lt-header">
      <span class="lt-title">${esc(area)}</span>
      <span class="spacer"></span>
      <button class="lt-btn sm" id="btn-theme" title="切换主题（跟随系统/浅色/深色）"></button>
    </header>
    <div class="lt-content">
      <nav class="lt-crumb"><span>${esc(area)}</span><span class="sep">/</span><b>${esc(opts.crumb ?? "")}</b></nav>
      <div class="lt-pagehead">
        <div><h1>${esc(opts.title ?? "")}</h1>${opts.sub ? `<p class="sub">${esc(opts.sub)}</p>` : ""}</div>
        <div class="actions" id="page-actions"></div>
      </div>
      <div class="lt-alert" id="lt-alert" style="display:none">
        <span>⚠</span><span data-text></span>
        <button class="x" id="lt-alert-close" aria-label="关闭">✕</button>
      </div>
      <div id="page-body"></div>
    </div>`;
  const layout = document.createElement("div");
  layout.className = "lt-layout";
  layout.append(sider, main);
  document.body.prepend(layout);

  $("btn-theme").onclick = cycleTheme;
  $("lt-alert-close").onclick = () => { $("lt-alert").style.display = "none"; };
  applyTheme(localStorage.getItem(THEME_KEY) ?? "auto");
  prefMq.addEventListener("change", () => {
    const m = localStorage.getItem(THEME_KEY) ?? "auto";
    if (m === "auto") applyTheme("auto");
  });

  // 错误横幅助手
  const banner = (msg) => {
    const el = $("lt-alert");
    el.querySelector("[data-text]").textContent = msg;
    el.style.display = "flex";
  };
  const guard = async (fn, okMsg) => {
    try {
      $("lt-alert").style.display = "none";
      await fn();
      if (okMsg) message(okMsg);
    } catch (e) {
      banner(e.message);
    }
  };
  return { banner, guard, actions: $("page-actions"), body: $("page-body") };
}

export { $, api, esc };
