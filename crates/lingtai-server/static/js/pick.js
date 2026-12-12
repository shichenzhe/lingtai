// 灵台静态前端 · 可搜索多选（lt-multi）：选项多、要边搜边勾的场景（订阅
// 事件类型 / 批量添加成员）。内联列表形态——模态是 overflow:auto 的
// <dialog>，绝对定位的下拉浮层会被裁掉。
// multiFieldHtml(name) 出标记，wireMulti(el, {options, groups, value}) 绑
// 行为，multiValue(root, name) 读选中值（去重：选中集是 Set）。
// options = [[value, label]]；groups = [[组名, [value…]]] 分组呈现（未入组
// 的排最后）；不在选项内的既有值原样保留为「其它」组（如订阅里手写的
// 自定义事件类型）。「全选 / 清空」只作用于当前搜索命中的选项。
import { esc } from "./api.js";
import { t } from "./i18n.js";

export function multiFieldHtml(name, placeholder = "") {
  return `<div class="lt-multi" data-multi="${esc(name)}">
    <div class="lt-multi-bar">
      <input class="lt-input lt-multi-search" data-search placeholder="${esc(placeholder || t("common.pick.search"))}"
        autocomplete="off" aria-label="${esc(placeholder || t("common.pick.search"))}">
      <button type="button" class="lt-btn link sm" data-act="all">${t("common.pick.all")}</button>
      <button type="button" class="lt-btn link sm" data-act="none">${t("common.pick.none")}</button>
      <span class="text-body-3" data-count></span>
    </div>
    <div class="lt-multi-list" data-list></div>
    <div class="lt-multi-tags" data-tags></div>
  </div>`;
}

export function wireMulti(el, { options = [], groups = [], value = [] } = {}) {
  const label = new Map(options.map(([v, l]) => [v, l]));
  for (const v of value) if (!label.has(v)) label.set(v, v); // 选项外的既有值保留
  const inGroup = new Set(groups.flatMap(([, vals]) => vals));
  const grouped = groups
    .map(([g, vals]) => [g, vals.filter((v) => label.has(v))])
    .filter(([, vals]) => vals.length);
  const loose = [...label.keys()].filter((v) => !inGroup.has(v));
  const st = { sel: new Set(value), label };
  el.__ltMulti = st;

  const search = el.querySelector("[data-search]");
  const list = el.querySelector("[data-list]");
  const tags = el.querySelector("[data-tags]");
  const count = el.querySelector("[data-count]");
  const hit = (v) => {
    const q = search.value.trim().toLowerCase();
    return !q || v.toLowerCase().includes(q) || String(label.get(v) ?? "").toLowerCase().includes(q);
  };
  const shown = () => grouped.flatMap(([, vals]) => vals.filter(hit)).concat(loose.filter(hit));

  const render = () => {
    const row = (v) => `<label class="lt-multi-opt${st.sel.has(v) ? " on" : ""}">
      <input type="checkbox" value="${esc(v)}"${st.sel.has(v) ? " checked" : ""}>
      <span class="lb">${esc(label.get(v) ?? v)}</span>${label.get(v) === v ? "" : `<span class="code">${esc(v)}</span>`}</label>`;
    let html = grouped.map(([g, vals]) => {
      const vs = vals.filter(hit);
      return vs.length ? `<div class="lt-multi-group">${esc(g)}</div>${vs.map(row).join("")}` : "";
    }).join("");
    const looseShown = loose.filter(hit);
    if (looseShown.length) {
      html += (grouped.length ? `<div class="lt-multi-group">${t("common.pick.other")}</div>` : "")
        + looseShown.map(row).join("");
    }
    list.innerHTML = html || `<div class="lt-multi-empty">${t("common.pick.nomatch")}</div>`;
    tags.innerHTML = [...st.sel].map((v) => `<span class="lt-multi-tag" title="${esc(v)}">${esc(label.get(v) ?? v)}
      <button type="button" data-unpick="${esc(v)}" aria-label="${t("common.pick.remove")}">✕</button></span>`).join("");
    count.textContent = t("common.pick.count", { n: st.sel.size, total: label.size });
  };

  el.addEventListener("click", (ev) => {
    const un = ev.target.closest("[data-unpick]");
    if (un) { st.sel.delete(un.dataset.unpick); render(); return; }
    const act = ev.target.closest("[data-act]");
    if (act) {
      if (act.dataset.act === "all") shown().forEach((v) => st.sel.add(v));
      else shown().forEach((v) => st.sel.delete(v));
      render();
    }
  });
  list.addEventListener("change", (ev) => {
    const cb = ev.target.closest('input[type="checkbox"]');
    if (!cb) return;
    if (cb.checked) st.sel.add(cb.value); else st.sel.delete(cb.value);
    render();
  });
  search.addEventListener("input", render);
  render();
}

/** 读某个多选的选中值（root 内查 data-multi）。 */
export function multiValue(root, name) {
  const st = root.querySelector(`[data-multi="${CSS.escape(name)}"]`)?.__ltMulti;
  return st ? [...st.sel] : [];
}
