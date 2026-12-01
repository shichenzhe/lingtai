// 记忆详情页（独立路由 /app/memories/detail?id=）：全文 + 版本链 + 编辑 + 状态操作
// 数据面：GET /api/memories/{id}；GET /api/memories/{id}/versions；
//        PATCH /api/memories/{id}（type/title/body/tags/confidence/expires_at）；
//        POST /api/memories/{id}/status；POST /api/memories/{id}/rollback/{version_no}
import { $, api, esc, init, message, confirmAction, busy, modalForm } from "./common.js";

const id = new URLSearchParams(location.search).get("id") ?? "";
const state = { m: null, vers: [], loading: true };

const app = init({
  active: "/app/memories", area: "工作台", crumb: "记忆详情",
  title: "记忆详情",
  sub: id ? "" : "缺少 id 参数",
});
const { guard } = app;

const TYPE_NAME = { episodic: "情景 episodic", semantic: "语义 semantic", procedural: "程序性 procedural", feedback: "反馈 feedback", user: "画像 user" };
const TYPE_TAG = {
  episodic: `<span class="lt-tag blue">情景</span>`,
  semantic: `<span class="lt-tag green">语义</span>`,
  procedural: `<span class="lt-tag purple">程序性</span>`,
  feedback: `<span class="lt-tag gold">反馈</span>`,
  user: `<span class="lt-tag default">画像</span>`,
};
const STATUS_TAG = {
  active: `<span class="lt-tag green">启用</span>`,
  pending: `<span class="lt-tag gold">待审</span>`,
  conflict: `<span class="lt-tag red">矛盾</span>`,
  archived: `<span class="lt-tag default">禁用</span>`,
};
const fmtAt = (s) => (s ? String(s).slice(0, 19).replace("T", " ") : "—");

async function reload() {
  if (!id) return;
  state.loading = true;
  render();
  await guard(async () => {
    [state.m, state.vers] = await Promise.all([
      api(`/api/memories/${encodeURIComponent(id)}`),
      api(`/api/memories/${encodeURIComponent(id)}/versions`).catch(() => []),
    ]);
    state.loading = false;
    render();
  });
  if (state.loading) state.loading = false;
}

function render() {
  if (state.loading) {
    $("page-body").innerHTML = `<div class="lt-card lt-spinmask"><div class="lt-card-body">
      <div class="skeleton" style="width:50%"></div><div class="skeleton" style="width:90%"></div>
    </div><span class="lt-spin"></span></div>`;
    return;
  }
  if (!state.m) { $("page-body").innerHTML = `<div class="lt-empty">未找到该记忆</div>`; return; }
  const m = state.m;
  const vers = [...state.vers].sort((a, b) => b.version_no - a.version_no);
  $("page-body").innerHTML = `
<div class="lt-card" style="margin-bottom:16px">
  <div class="lt-card-head"><span>${esc(m.title?.trim() || "（无题）")}</span>
    <span class="extra">${TYPE_TAG[m.type] ?? esc(m.type)} ${STATUS_TAG[m.status] ?? esc(m.status)}</span></div>
  <div class="lt-card-body">
    <div class="mem-detail">
      <div class="kv"><span class="k">行号</span><span class="v"><code>${esc(m.id)}</code></span></div>
      <div class="kv"><span class="k">范围</span><span class="v"><code>${esc(m.scope)}</code></span></div>
      <div class="kv"><span class="k">置信度</span><span class="v">${(m.confidence ?? 0).toFixed(2)}</span></div>
      <div class="kv"><span class="k">创建 / 修改</span><span class="v">${esc(fmtAt(m.created_at))} · ${esc(fmtAt(m.modified_at))}</span></div>
      ${m.expires_at ? `<div class="kv"><span class="k">TTL</span><span class="v">${esc(fmtAt(m.expires_at))}</span></div>` : ""}
      ${(m.tags ?? []).length ? `<div class="kv"><span class="k">标签</span><span class="v">${m.tags.map((t) => `<span class="lt-tag default no-dot">${esc(t)}</span>`).join(" ")}</span></div>` : ""}
      ${(m.sources ?? []).length ? `<div class="kv"><span class="k">溯源指针</span><span class="v">${(m.sources ?? []).map((s) => `<code>${esc(s)}</code>`).join(" ")}</span></div>` : ""}
      <div class="kv"><span class="k">正文</span><pre class="lt-pre">${esc(m.body)}</pre></div>
      <div class="actions-row">
        <button class="lt-btn primary sm" id="btn-edit">✎ 编辑</button>
        ${m.status === "pending" ? `<button class="lt-btn primary sm" id="btn-approve">批准启用</button>` : ""}
        ${m.status === "active" ? `<button class="lt-btn danger sm" id="btn-archive">禁用</button>` : ""}
        ${m.status === "archived" ? `<button class="lt-btn primary sm" id="btn-enable">启用</button>` : ""}
        <button class="lt-btn sm" id="btn-back">← 返回列表</button>
      </div>
    </div>
  </div>
</div>
<div class="lt-card">
  <div class="lt-card-head"><span>版本链（${state.vers.length} 版，新在前）</span></div>
  <div class="lt-card-body p0">${vers.length
    ? `<div class="lt-tablewrap"><table class="lt-table">
      <thead><tr><th>版本</th><th>时间</th><th>操作者</th><th>原因</th><th style="text-align:right">操作</th></tr></thead>
      <tbody>${vers.map((v) => `
        <tr>
          <td><code>v${v.version_no}</code></td>
          <td class="text-body-3" style="white-space:nowrap">${esc(fmtAt(v.at))}</td>
          <td class="text-body-3">${esc(v.actor)}</td>
          <td class="text-body-3">${esc(v.reason ?? "—")}</td>
          <td style="text-align:right"><button class="lt-btn sm danger-ghost" data-rb="${v.version_no}">回滚到此版</button></td>
        </tr>`).join("")}
      </tbody></table></div>`
    : `<div class="lt-empty">无版本记录</div>`}
  </div>
</div>`;

  $("btn-edit").onclick = openEdit;
  const ap = $("btn-approve"); if (ap) ap.onclick = () => setStatus("active");
  const ar = $("btn-archive"); if (ar) ar.onclick = () => setStatus("archived");
  const en = $("btn-enable"); if (en) en.onclick = () => setStatus("active");
  $("btn-back").onclick = () => { location.href = "/app/memories"; };
  for (const b of document.querySelectorAll("[data-rb]")) {
    b.onclick = async () => {
      if (!(await confirmAction({
        title: "回滚确认",
        body: `回滚到 v${b.dataset.rb}？当前内容将作为新版本入链（可再回滚）。`,
        danger: true, okText: "回 滚",
      }))) return;
      const restore = busy(b);
      await guard(async () => {
        await api(`/api/memories/${encodeURIComponent(id)}/rollback/${b.dataset.rb}`, { method: "POST" });
        message(`已回滚到 v${b.dataset.rb}`);
        await reload();
      });
      restore();
    };
  }
}

function openEdit() {
  const m = state.m;
  modalForm({
    title: "编辑记忆", icon: "✎", okText: "保 存",
    fields: [
      { name: "title", label: "标题", value: m.title ?? "", placeholder: "可空（正文首行代题）" },
      { name: "type", label: "类型", type: "select", value: m.type,
        options: Object.entries(TYPE_NAME).map(([v, l]) => [v, l]) },
      { name: "confidence", label: "置信度（0–1）", value: String(m.confidence ?? 0.5) },
      { name: "expires_at", label: "TTL（RFC3339，可空）", value: m.expires_at ?? "", placeholder: "留空 = 保留现值" },
      { name: "tags", label: "标签（逗号分隔）", value: (m.tags ?? []).join(","), span: 2 },
      { name: "body", label: "正文", type: "textarea", value: m.body, required: true, rows: 8, span: 2 },
    ],
    onSubmit: async (v, h) => {
      try {
        await api(`/api/memories/${encodeURIComponent(id)}`, {
          method: "PATCH",
          body: JSON.stringify({
            title: v.title.trim() || null,
            type: v.type,
            confidence: Number(v.confidence) || 0,
            expires_at: v.expires_at.trim() || undefined,
            tags: v.tags.split(",").map((s) => s.trim()).filter(Boolean),
            body: v.body,
          }),
        });
        message("记忆已保存");
        h.close();
        await reload();
      } catch (e) { h.setError(e.message); }
    },
  });
}

async function setStatus(status) {
  const conf = {
    active: { title: status === "archived" ? "禁用确认" : "批准确认", body: `状态转为${status === "archived" ? "禁用（archived，不再参与检索）" : "启用（active）"}？`, okText: "确 定" },
    archived: { title: "禁用确认", body: "禁用后该记忆不再参与检索，可在详情页再启用。", danger: true, okText: "禁 用" },
  }[status] ?? { title: "状态变更", body: `转为 ${status}？`, okText: "确 定" };
  if (!(await confirmAction(conf))) return;
  await guard(async () => {
    await api(`/api/memories/${encodeURIComponent(id)}/status`, {
      method: "POST", body: JSON.stringify({ status }),
    });
    message(status === "active" ? "已启用" : "已禁用");
    await reload();
  });
}

reload();
