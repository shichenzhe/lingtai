// 会话详情页（独立路由 /app/transcripts/detail?id=）：全文 + 元信息
// 数据面：GET /api/transcripts/{id}
import { $, api, esc, init } from "./common.js";

const id = new URLSearchParams(location.search).get("id") ?? "";
const state = { d: null, loading: true };

const app = init({
  active: "/app/transcripts", area: "工作台", crumb: "会话详情",
  title: "会话详情",
  sub: id ? "" : "缺少 id 参数",
});
const { guard } = app;
const fmtAt = (s) => (s ? String(s).slice(0, 19).replace("T", " ") : "—");

async function reload() {
  if (!id) return;
  state.loading = true;
  render();
  await guard(async () => {
    state.d = await api(`/api/transcripts/${encodeURIComponent(id)}`);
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
  const d = state.d;
  if (!d) { $("page-body").innerHTML = `<div class="lt-empty">未找到该会话记录</div>`; return; }
  const content = d.content ?? "";
  $("page-body").innerHTML = `
<div class="lt-card">
  <div class="lt-card-head"><span>${esc((d.excerpt ?? content).trim().slice(0, 48) || "（空）")}</span>
    <span class="extra">${d.untrusted ? `<span class="lt-tag gold">外部</span>` : ""}
      ${d.purged_at ? `<span class="lt-tag red">已清理</span>` : ""}</span></div>
  <div class="lt-card-body">
    <div class="mem-detail">
      <div class="kv"><span class="k">行号</span><span class="v"><code>${esc(d.id ?? id)}</code></span></div>
      <div class="kv"><span class="k">所有者</span><span class="v"><b>${esc(d.owner ?? "—")}</b></span></div>
      <div class="kv"><span class="k">机器 / 代理</span><span class="v">${esc(d.machine ?? "—")} · ${esc(d.agent ?? "—")}</span></div>
      <div class="kv"><span class="k">会话</span><span class="v"><code>${esc(d.session_id ?? "—")}</code></span></div>
      ${d.project ? `<div class="kv"><span class="k">项目</span><span class="v"><code>${esc(d.project)}</code></span></div>` : ""}
      <div class="kv"><span class="k">时间</span><span class="v">${esc(fmtAt(d.at))}${d.purged_at ? ` · 清理于 ${esc(fmtAt(d.purged_at))}` : ""}</span></div>
      <div class="kv"><span class="k">元信息</span><span class="v">${d.content_len ?? content.length} 字符${d.untrusted ? " · 外部导入（untrusted）" : ""}</span></div>
      <div class="kv"><span class="k">全文</span><pre class="lt-pre">${esc(content)}</pre></div>
      <div class="actions-row">
        <button class="lt-btn sm" id="btn-back">← 返回列表</button>
      </div>
    </div>
  </div>
</div>`;
  $("btn-back").onclick = () => { location.href = "/app/transcripts"; };
}

reload();
