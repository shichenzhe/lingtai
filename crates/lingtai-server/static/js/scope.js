// 灵台静态前端 · 范围标签（scope 线值 → 人读名称）
// 范围线值形如 personal:alice / team:eng / project:app，界面一律显示
// 「个人：张三」「团队：工程组」这样的人读标签；线值只进悬停提示与详情页
// 的 code 位。名称来源三路，先到先得、同键后写覆盖：
//   - /api/scope-facets 的 meta（服务端按调用者可见范围解析，页面载入取一次）
//   - 页面自报的实体清单（rememberTeams / rememberProjects / rememberUsers）
//   - 兜底：个人范围回落用户名、内置 default 身份回落「默认账号」，
//     团队 / 项目回落代码段
import { api, esc } from "./api.js";
import { t } from "./i18n.js";

const names = new Map(); // scope 线值 → 显示名
let inflight = null;

export const rememberScopeNames = (meta) => {
  for (const [scope, v] of Object.entries(meta ?? {})) {
    const name = typeof v === "string" ? v : v?.name;
    if (scope && name) names.set(scope, name);
  }
};

/** 用户清单 → 个人范围名称（姓名优先，未设姓名回落用户名）。 */
export const rememberUsers = (rows) => {
  for (const u of rows ?? []) {
    if (u?.username) names.set(`personal:${u.username}`, u.display_name?.trim() || u.username);
  }
};

/** 团队清单（/api/teams 行：team 为 team:<code>、name 可缺）。 */
export const rememberTeams = (rows) => {
  for (const r of rows ?? []) {
    const scope = r?.team?.includes(":") ? r.team : r?.team ? `team:${r.team}` : null;
    if (scope && r.name?.trim()) names.set(scope, r.name.trim());
  }
};

/** 项目清单（/api/projects 行：project 为裸 slug、name 可缺）。 */
export const rememberProjects = (rows) => {
  for (const r of rows ?? []) {
    if (!r?.project) continue;
    const scope = r.project.includes(":") ? r.project : `project:${r.project}`;
    if (r.name?.trim()) names.set(scope, r.name.trim());
  }
};

const facets = []; // 最近一次取到的可见范围清单（建议清单的数据源）

/** 取一次范围名称表（页面生存期内只请求一次；失败静默——标签回落线值）。 */
export async function loadScopeNames() {
  inflight ??= api("/api/scope-facets")
    .then((j) => {
      if (Array.isArray(j?.scopes)) facets.splice(0, facets.length, ...j.scopes);
      rememberScopeNames(j?.meta);
    })
    .catch(() => {});
  await inflight;
}

const KIND = {
  personal: () => t("scope.kind.personal"),
  team: () => t("scope.kind.team"),
  project: () => t("scope.kind.project"),
};

/** 拆线值：{ kind, kindLabel, name, wild }；不合形态的原样当名称。 */
export function scopeParts(raw) {
  const scope = String(raw ?? "");
  const m = /^([a-z]+):(.*)$/.exec(scope);
  if (!m || !KIND[m[1]]) return { kind: null, kindLabel: "", name: scope, wild: false };
  const [, kind, rest] = m;
  const wild = rest === "*";
  const known = names.get(scope);
  const name = known
    ?? (kind === "personal" && rest === "default" ? t("scope.default.owner") : rest);
  return { kind, kindLabel: KIND[kind](), name, wild };
}

/** 线值 → 单行人读标签（下拉项 / 悬浮提示用；不含标记）。 */
export function scopeLabel(raw) {
  const p = scopeParts(raw);
  if (!p.kind) return p.name;
  return p.wild ? t("scope.wild", { kind: p.kindLabel }) : t("scope.label", { kind: p.kindLabel, name: p.name });
}

/** 线值 → 标签标记（类型色块 + 名称，线值在 title）；code=true 另附线值。 */
export function scopeHtml(raw, { code = false } = {}) {
  const scope = String(raw ?? "");
  if (!scope) return "—";
  const p = scopeParts(scope);
  const body = p.kind
    ? `<span class="k">${esc(p.kindLabel)}</span><span class="n">${esc(p.name)}</span>`
    : `<span class="n">${esc(p.name)}</span>`;
  const cls = p.kind ? ` k-${p.kind}` : "";
  return `<span class="lt-scope${cls}" title="${esc(scope)}">${body}</span>${code ? ` <code>${esc(scope)}</code>` : ""}`;
}

/** 用户名 → 人读姓名（未登记回落用户名）：所有者 / 成员 / 授权对象列用。 */
export function userLabel(username) {
  return names.get(`personal:${username}`) ?? String(username ?? "");
}

/** 用户名 → 姓名标记：姓名未登记只出用户名；线值留 data-user（已知姓名
 * 时另进悬停提示）供追溯。所有者 / 收发人列用它，不直出用户名。 */
export function userHtml(username) {
  const u = String(username ?? "");
  if (!u) return "—";
  const label = userLabel(u);
  return label === u
    ? `<span data-user="${esc(u)}">${esc(u)}</span>`
    : `<span data-user="${esc(u)}" title="${esc(u)}">${esc(label)}</span>`;
}

/** 下拉 / 建议清单的选项：[[线值, 人读标签]]。 */
export const scopeOptions = (scopes) => (scopes ?? []).map((s) => [s, scopeLabel(s)]);

/** 可选范围全集：有数据的可见范围 ∪ 在册（有名称）的团队 / 项目 / 用户。 */
export const scopeChoices = () => [...new Set([...facets, ...names.keys()])];

/** 自由输入范围框旁挂的 <datalist>（数据源 = 可选范围全集）。 */
export function scopeDatalistHtml(id) {
  const scopes = scopeChoices();
  return `<datalist id="${esc(id)}">${scopes.map((s) => {
    const label = scopeLabel(s);
    return `<option value="${esc(s)}">${label === s ? "" : esc(label)}</option>`;
  }).join("")}</datalist>`;
}
