# LLM 分级配置配方（M82/M90 后推荐形态 · 自托管单机）

配方针向：**生成走主、判别走小**（Graphiti 口径）。三段 `[llm.*]` 全部可缺省——不配 = 能力关闭不报错；这份配方是「全功能开启」的参考搭配（vLLM 双实例 + ollama 混合部署）。

## 1. 服务端 config.toml

```toml
[server]
bind = "0.0.0.0:8420"

# ════════ LLM 分级（M82 核心实践）════════

# 主模型——生成面：encode 总结（16k token 长输出）/ upgrade 纠错 /
# profile 画像 + 查询改写 + L0 会话摘要。质量敏感，用中档通用模型。
[llm.chat]
base_url = "http://127.0.0.1:8000/v1"        # vLLM 实例 ①
model = "qwen2.5-32b-instruct"
api_key = "sk-local-vllm"                     # vLLM --api-key 启用时填；无鉴权可省
# enable_thinking = false                     # ⚠️ 仅 Qwen3 系思考模型需要：
                                               # 不配此键正文会留在 reasoning_content

# 小模型——判别/抽取面：encode 写入时的两道检查（对照源段的写入时校验
# + 横向对账 cross_check）/ entity 三元组抽取+判同 / merge / promote。高频短
# 输出；entity / merge / promote 7B 级够用。写入时校验对判别模型更挑：模型越弱，
# 调用失败越多、整轮 encode 越慢（读数见 `docs/testing.md` §2 的批 F 行为门，2026-12-15；横向对账同槽位，未单独量）。
# 可指向不同端点（ollama / 另一 vLLM 实例）。
# 整段缺省 = 全走主模型（零漂移）。
[llm.chat_small]
base_url = "http://127.0.0.1:11434/v1"        # ollama 本地小模型
model = "qwen2.5:7b"
# api_key 省略（ollama 无鉴权）

# 视觉模型——docs 摄取 markdown 内嵌图片识别（占位行替换）。
# 缺省 = 图片引用行原样保留。识别前自动预处理：长边 >1568 等比缩 +
# JPEG q85；解码上限 16384×16384 / alloc 512MB（M90，炸弹图 fail-open）；
# 缓存键 = 原图 sha256，重复图片不重复调用。
# 仅认相对路径引用；http(s)/绝对路径/含 .. 分量的跳过。
[llm.vision]
base_url = "http://127.0.0.1:8001/v1"         # vLLM 实例 ②（多模态）
model = "qwen2.5-vl-7b-instruct"

# 嵌入——bge-m3 是两轮评测终局选型（0.6B/8B 候选均判负），勿轻换：
# 换模型 = 向量空间不兼容，历史库需全量重嵌。
[llm.embedding]
base_url = "http://127.0.0.1:8002/v1"
model = "bge-m3"
dims = 1024                                    # 必须与实际输出一致，否则写入被维度守卫拒

# 精排（可选）——TEI 形态；不配 = 检索退化纯 BM25+向量 RRF。
# [llm.reranker]
# base_url = "http://127.0.0.1:8090"
# format = "tei"

# ════════ dream 离线提炼 ════════

[dream]
schedule_secs = 3600                           # 每小时一轮六 pass
default_user = "default"                       # 缺省即 "default"，不写也行；
                                                # 写了须与 CLI 侧同值
audit_on_write = true                          # 写入时的两道检查：对照源段的写入时校验 + 横向对账（走小模型）

[dream.entity_graph]
enabled = true                                 # ⚠️ 缺省 false 是成本闸门——
                                                # 要三元组抽取必须显式开
hops = 1                                       # 查询面实体邻接跳数

# ════════ docs 增量摄取（M74/M75/M87）════════

[ingest]
agents = ["claude-code", "docs"]               # 空 = 不起调度器
interval_secs = 300
quiet_secs = 120                               # mtime 静默窗：正在写的文件下轮再看

[ingest.roots]
docs = ["/home/<user>/notes", "/home/<user>/workspace/project-docs"]
                                                # key = agent 名，值 = 路径数组；须写绝对路径——
                                                # `~` 不展开，写 "~/notes" 会被当成不存在的目录
                                                # 跳过（启动时一条 warn）；键存在即取代默认根
                                                # （.md 与 .pdf）
```

## 2. 客户端 ~/.lingtai/config.toml

```toml
[client]
server_url = "http://127.0.0.1:8420"
auth_token = "你的 token"
# default_user 缺省即 "default"——两端一致即可，单机形态直接省略

# CLI `lingtai session ingest docs --path` 的本地图片识别（M82）。
# ⚠️ `lingtai config set` 尚无此键通道——须手编本文件。
# 描述缓存自动落 ~/.lingtai/imgcache/（按图片指纹命中，无需配置）。
[llm.vision]
base_url = "http://127.0.0.1:8001/v1"
model = "qwen2.5-vl-7b-instruct"
```

## 3. 三条实践提醒

1. **端点分离是 `[llm.chat_small]` 独立段的意义——主模型走网关/大显存机器，小模型塞本地 ollama；判别面（写入时校验、横向对账、entity / merge / promote）都走这一段，不配这一段时它们打的是主模型端点，这一段省的就是这部分调用。**判别槽位的强弱只影响检出与耗时、不影响正确性（调用失败一律放行）：弱模型配在这一段时，写入时校验的调用失败更多、更慢（横向对账同槽位同机理，未单独量过），读数见 `docs/testing.md` §2 的批 F 行为门（2026-12-15）。
2. **`entity_graph.enabled` 别漏**——显式成本闸门（逐记忆 LLM 抽取），缺省 false；配了小模型后开启的边际成本才合理。
3. **bge-m3 别动**——两轮终局选型（8B 满血也只持平），换嵌入模型等于重建全库向量。

`default_user` 两端（serve `[dream]` 与 CLI `[client]`）必须同值，落点都是 `personal:<default_user>`；单机自用两端都用缺省 `default` 最省心，多用户/团队形态才需显式区分。
