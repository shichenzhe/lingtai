// 灵台静态前端 · 事件类型与操作者的人读名称（审计页标题 / 订阅事件类型
// 多选共用）。单源 = GET /api/events/kinds（服务端静态目录，zh/en 双语；
// 域 = 线值首段）。界面上一律显示本地化名称，线值只进悬停提示；目录里
// 没有的线值（清单外的自定义类型）原样显示。
import { api, esc } from "./api.js";
import { t, lang } from "./i18n.js";
import { userLabel } from "./scope.js";

const state = { byKind: new Map(), domains: [], loaded: null };

/** 取一次目录（页面生存期内只请求一次；失败静默——名称回落线值）。 */
export async function loadKindCatalog() {
  state.loaded ??= api("/api/events/kinds")
    .then((j) => {
      state.domains = j?.domains ?? [];
      state.byKind = new Map((j?.kinds ?? []).map((k) => [k.kind, k]));
    })
    .catch(() => {});
  await state.loaded;
}

const text = (row) => row?.[lang()] ?? row?.zh ?? "";

/** 事件线值 → 本地化名称；域通配 `dom.*` → 「全部{域}事件」。 */
export function kindTitle(kind) {
  const k = String(kind ?? "");
  const wild = /^([a-z][a-z_]*)\.\*$/.exec(k); // 域 id 可含下划线（scope_meta）
  if (wild) {
    const dom = state.domains.find((d) => d.id === wild[1]);
    return dom ? t("kind.wild", { domain: text(dom) }) : k;
  }
  return text(state.byKind.get(k)) || k;
}

export const kindHtml = (kind, cls = "blue") =>
  `<span class="lt-tag ${cls} no-dot" data-kind="${esc(kind)}" title="${esc(kind)}">${esc(kindTitle(kind))}</span>`;

/** 订阅 / 筛选的多选候选：各域一组，组首是域通配，其后是该域的精确类型。 */
export function kindPicker() {
  const options = [];
  const groups = state.domains.map((d) => {
    const wild = `${d.id}.*`;
    options.push([wild, kindTitle(wild)]);
    const kinds = [...state.byKind.values()]
      .filter((k) => k.domain === d.id)
      .map((k) => {
        options.push([k.kind, text(k)]);
        return k.kind;
      });
    return [text(d), [wild, ...kinds]];
  });
  return { options, groups };
}

/** 精确类型的下拉项（按域 optgroup）：[{ domain, label, kinds: [[线值, 名称]] }] */
export const kindGroups = () => state.domains.map((d) => ({
  domain: d.id,
  label: text(d),
  kinds: [...state.byKind.values()].filter((k) => k.domain === d.id).map((k) => [k.kind, text(k)]),
})).filter((g) => g.kinds.length);

export const domainLabel = (id) => text(state.domains.find((d) => d.id === id)) || id;

// 系统操作者线值 → 名称（与各落库点的 actor 字面量逐一对应）；
// human:<user> 走用户姓名，human:anonymous / anonymous = 未认证请求
const SYSTEM_ACTORS = {
  dream: () => t("actor.dream"),
  monitor: () => t("actor.monitor"),
  retention: () => t("actor.retention"),
  webhook: () => t("actor.webhook"),
  ingest: () => t("actor.ingest"),
  capture: () => t("actor.capture"),
  prospective: () => t("actor.prospective"),
  anonymous: () => t("actor.anonymous"),
};

/** 操作者线值 → 人读名称（未识别的线值原样返回）。 */
export function actorTitle(actor) {
  const a = String(actor ?? "");
  const [head, ...rest] = a.split(":");
  if (rest.length === 1 && head === "human") {
    const user = rest[0];
    if (!user || user === "anonymous") return t("actor.anonymous");
    return t("actor.human", { user: userLabel(user) });
  }
  if (rest.length === 0) return SYSTEM_ACTORS[head]?.() ?? a;
  return a;
}
