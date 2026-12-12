# M77 微调数据集生成器（GAP-9 终章 · 数据管线）

2026-11-28 立线。用户三裁定：数据管线进灵台训练外部 / 合成放大为主 / bge-m3 底座（1024 维零漂移）。

## 裁决链

- **R-M77-1 接入形态**：`lingtai gen --target finetune-data --out train.jsonl [--per-memory N=2] [--negatives K=7] [--limit M]`——GenTarget 第四 target（M55 先例）；REST 连 serve（gen 族铁则：绝不直连 store）。
- **R-M77-2 数据面**：`GET /api/memories?status=active`（semantic+procedural 全取，limit 截断）→ 每条记忆（title+content 作 positive passage）经 LLM 生成 N 条中文查询 → 每查询 `GET /api/search` 取 top 命中，去 gold（该记忆 id）后前 K 条作 hard negatives（检索即负例挖掘）；negative 不足 K 时取实际数（不报错）。
- **R-M77-3 LLM 配置**：`LINGTAI_FINETUNE_CHAT_TOML` 环境注入（`[llm.chat]` 段 TOML，`LINGTAI_EVAL_EXTRA_TOML` 同款先例；客户端配置无 LLM 面）——缺省报错指路。
- **R-M77-4 输出**：FlagEmbedding 官方 AbsDataset 契约逐行 JSONL（**终审 Critical 勘误**：早前 `{"query","positive","negatives"}` 键名是 sentence-transformers 俗称，官方加载器断言 `pos: List[str]` 直取 `neg`——已按官方契约出数 `{"query", "pos": [passage], "neg": [...]}`；passage = title+content 拼接）。
- **R-M77-5 训练外部**：`docs/recipes/finetune-bge-m3.md`——FlagEmbedding 命令 + 数据格式 + 验收回环（微调模型上 omlx → `lingtai eval` 对照 devqa-v4 A′ 基线 0.9312/0.9702/0.8388/0.8394 → 达标后 serve 切 embedding 指向微调端点 + `POST /api/admin/embed-backfill` 重嵌存量库）。
- **R-M77-6 零漂移**：既有三 target 逐字节不变；新旗标是 Gen 命令 additive Option。

## 测试

wiremock 双面：serve（/api/memories + /api/search）与 LLM（chat/completions——生成 N 条查询的 JSON 响应契约）；输出 JSONL 格式锁（gold 剔除/负例截取/行数 = 记忆数 × per-memory）；LLM env 缺省报错文案；既有 target 零漂移。

## 文档

api.md gen target 清单 + recipes 新档 + backlog GAP-9 终章回标。
