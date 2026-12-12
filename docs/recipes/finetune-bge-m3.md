# bge-m3 领域微调配方（GAP-9 终章 · M77 数据管线消费方）

灵台侧只产出训练数据与验收回环；训练本体用任意外部栈（本配方以 FlagEmbedding 为例）。

## 1. 生成训练数据

```bash
# serve 在跑（拉 active 记忆 + 检索挖负例）；查询生成用的 chat 端点由
# 下面的 env 提供——与 serve 的 [llm.chat] 无关，未设该 env 直接报错
export LINGTAI_FINETUNE_CHAT_TOML='[llm.chat]
base_url = "http://127.0.0.1:8002/v1"
model = "Qwen3.6-35B-A3B-4bit"
api_key = "..."
enable_thinking = false
'
lingtai generate --target finetune-data --out train.jsonl --per-memory 2 --negatives 7
```

产出 FlagEmbedding 官方 AbsDataset 契约：每行 `{"query", "pos": [<passage>], "neg": [...]}`——
pos/neg 均为 title+body passage；neg 由检索 top-K 去 gold 挖掘
（hard negative）。LLM 生成/检索失败逐条 warn 跳过（不阻断整轮）。

## 2. 训练（外部，FlagEmbedding 例）

```bash
pip install -U FlagEmbedding
torchrun --nproc_per_node 1 -m FlagEmbedding.finetune.embedder.encoder_only.base   --model_name_or_path BAAI/bge-m3   --train_data train.jsonl   --output_dir bge-m3-ft   --learning_rate 2e-5   --num_train_epochs 2   --query_max_len 64 --passage_max_len 512   --negatives_cross_device False --sentence_pooling_method cls --trusted_remote_code
```

（GPU 面参数按硬件调整；mac 本机可考虑 MLX 社区配方，效果自担。）

## 3. 验收回环（不达标不切生产）

```bash
# 微调权重上推理端点（如 omlx/TEI/vllm，OpenAI 兼容 /v1/embeddings）
# 用 lingtai eval 对照（devqa-v4 数据集，同 judge 同 chat）：
# --embedding-url 与 --embedding-model 成对给出（都不给 = 纯 BM25 态）；
# --qa-judge 须另设 LINGTAI_EVAL_EXTRA_TOML（含 [llm.chat] 段，写法同
# 第 1 步的 LINGTAI_FINETUNE_CHAT_TOML——两个变量各管各的，缺了报错）：
# 基线 A′ bge-m3 = R@5/R@20/MRR/QA 0.9312/0.9702/0.8388/0.8394
lingtai eval --dataset-file ~/work/lingtai-eval-assets/devqa-v4.json \
  --data-dir /tmp/ft-arm --embedding-url <微调端点> --embedding-model <名> \
  --k 5,20 --qa-judge --json
```

## 4. 切生产（达标后）

1. serve 配置 `[llm.embedding]` 指向微调端点（model 名换微调名，dims 仍 1024）；
2. 存量库：`lingtai embed --batch 32` 只回填**缺向量**的行（幂等），已有向量的行不会重嵌——现行没有强制重嵌命令，dims 相同时维度守卫也不拦，直接切会让向量路新旧模型的向量混排。存量库换模型须先自行安排重嵌（例如备份后手工清掉旧向量行再回填）；
3. 复跑一轮 eval 确认线上形态读数。

## 口径记档（M77 快审裁定）

- **负例池口径**：hard negatives 与部署检索同分布（`/api/search` 不过滤 type/status——负例可含 episodic/非 active 形态）；gold 面恒 semantic/procedural+active。同分布是有意选择（负例应反映真实检索干扰面），非对称为已知口径。
- **训练前人工抽审**：查询由 LLM 对记忆正文生成，记忆内容可诱导生成面——上线训练数据前建议抽样审查（低危：产物仅训练数据，无执行面）。
