// 全局命令面板（M112/R7-H）：任意页面 Cmd/Ctrl+K 唤起——页面路由模糊
// 匹配 + /api/search 前 5 条记忆直达（300ms 防抖）；↑↓ Enter Esc 键盘流。
// 零依赖。浮层 = <dialog>（showModal 焦点托管：Esc 原生关闭、关闭后焦点
// 还原调用处——「不残留焦点」验收由原生语义承担）；MENU 自 common.js
// import（页面清单单一事实源；循环依赖安全——仅函数体内消费）。
import { api, esc } from "./api.js";
import { t } from "./i18n.js";
import { MENU, placeMessageHost } from "./common.js";

const SEARCH_DEBOUNCE_MS = 300;
const SEARCH_LIMIT = 5;

// 页面项（Sider 同源清单去掉 group 行）：{href, label}
function pageItems() {
  return MENU.filter((m) => m[0] !== "group").map(([href, , label]) => ({ href, label }));
}
// 子串模糊匹配（大小写不敏感）：标题或路径任一命中
function matchPages(q) {
  const s = q.toLowerCase();
  return pageItems().filter((p) =>
    p.label.toLowerCase().includes(s) || p.href.toLowerCase().includes(s));
}

export function installPalette() {
  if (document.getElementById("lt-palette")) return; // 幂等（防御）
  const dlg = document.createElement("dialog");
  dlg.id = "lt-palette";
  dlg.className = "lt-modal lt-palette";
  dlg.innerHTML = `
    <input id="lt-palette-input" type="text" autocomplete="off"
      placeholder="${t("palette.placeholder")}">
    <div class="lt-palette-list" id="lt-palette-list"></div>
    <div class="lt-palette-hint">${t("palette.hint")}</div>`;
  document.body.appendChild(dlg);
  const input = dlg.querySelector("#lt-palette-input");
  const list = dlg.querySelector("#lt-palette-list");

  let items = [];      // 当前渲染项 [{kind:"page"|"mem", ...}]
  let active = 0;      // 键盘游标
  let debounce = 0;    // 防抖句柄
  let seq = 0;         // 竞态序号：慢响应晚到不覆盖新结果

  const open = () => {
    input.value = "";
    active = 0;
    renderPages("");
    dlg.showModal(); // 焦点自动入浮层；close 后浏览器还原焦点
    placeMessageHost(dlg); // 已有提示条的宿主挪进浮层（与 openModal 同款：挂在 body 下会被遮罩压暗）
    input.focus();
  };

  // 渲染：q 空 = 仅页面清单；非空 = 页面匹配 + 记忆搜索结果
  function renderPages(q) {
    const pages = q ? matchPages(q) : pageItems();
    items = pages.map((p) => ({ kind: "page", ...p }));
    let html = groupHtml(t("palette.group.pages"), pages.length ? pages.map((p, i) => rowHtml(i, p.label, p.href, "page")) : []);
    if (q) html += `<div class="lt-palette-group" id="lt-palette-mems"></div>`;
    list.innerHTML = html + (items.length ? "" : `<div class="lt-empty">${t("palette.empty")}</div>`);
    bindRows();
  }

  function renderMems(hits, seqNow) {
    if (seqNow !== seq) return; // 慢响应竞态门
    const box = document.getElementById("lt-palette-mems");
    if (!box) return;
    const mems = (hits ?? []).slice(0, SEARCH_LIMIT);
    // 记忆项接在页面项之后（游标连续）
    items = items.filter((it) => it.kind === "page")
      .concat(mems.map((m) => ({ kind: "mem", id: m.id, label: m.title ?? m.id, body: m.body ?? "" })));
    const rows = mems.length ? mems.map((m, i) => {
      const idx = items.findIndex((it) => it.kind === "mem" && it.id === m.id);
      const first = String(m.body ?? "").split("\n")[0].slice(0, 80);
      return rowHtml(idx, m.title || m.id, first, "mem");
    }) : [];
    box.innerHTML = mems.length
      ? `<div class="lt-palette-group">${esc(t("palette.group.memories"))}</div>${rows.join("")}`
      : `<div class="lt-palette-group">${esc(t("palette.group.memories"))}</div><div class="lt-palette-nomem">${esc(t("palette.empty"))}</div>`;
    bindRows();
    paint();
  }

  const rowHtml = (idx, label, sub, kind) =>
    `<div class="lt-palette-row" data-i="${idx}" data-kind="${kind}">
      <span class="lt-palette-label">${esc(label)}</span>
      <span class="lt-palette-sub">${esc(sub)}</span>
    </div>`;

  const groupHtml = (title, rows) =>
    `<div class="lt-palette-group">${esc(title)}</div>${rows.join("") || `<div class="lt-palette-nomem">${esc(t("palette.empty"))}</div>`}`;

  function bindRows() {
    for (const row of list.querySelectorAll(".lt-palette-row")) {
      row.onclick = () => go(Number(row.dataset.i));
      row.onmousemove = () => { active = Number(row.dataset.i); paint(); };
    }
  }

  const paint = () => {
    for (const row of list.querySelectorAll(".lt-palette-row"))
      row.classList.toggle("active", Number(row.dataset.i) === active);
  };

  function go(i) {
    const it = items[i];
    if (!it) return;
    dlg.close();
    location.href = it.kind === "mem"
      ? `/app/memories/detail?id=${encodeURIComponent(it.id)}`
      : it.href;
  }

  function onInput() {
    const q = input.value.trim();
    clearTimeout(debounce);
    if (!q) { renderPages(""); return; }
    renderPages(q); // 页面匹配即时
    const box = document.getElementById("lt-palette-mems");
    if (box) box.innerHTML = `<div class="lt-palette-group">${esc(t("palette.group.memories"))}</div><div class="lt-palette-nomem">${esc(t("palette.searching"))}</div>`;
    const seqNow = ++seq;
    debounce = setTimeout(async () => {
      try {
        const d = await api(`/api/search?q=${encodeURIComponent(q)}&limit=${SEARCH_LIMIT}`);
        renderMems(d.hits ?? [], seqNow);
      } catch { renderMems([], seqNow); } // 静默降级（面板不弹错误横幅）
    }, SEARCH_DEBOUNCE_MS);
  }

  input.addEventListener("input", onInput);
  input.addEventListener("keydown", (e) => {
    if (e.key === "ArrowDown") { e.preventDefault(); active = Math.min(active + 1, items.length - 1); paint(); }
    else if (e.key === "ArrowUp") { e.preventDefault(); active = Math.max(active - 1, 0); paint(); }
    else if (e.key === "Enter") { e.preventDefault(); go(active); }
    // Esc 不拦——dialog cancel 原生关闭并还原焦点
  });

  // 全局快捷键：Cmd/Ctrl+K toggle（输入法/文本域内同样生效——业界默认）
  document.addEventListener("keydown", (e) => {
    if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k") {
      e.preventDefault();
      dlg.open ? dlg.close() : open();
    }
  });
}
