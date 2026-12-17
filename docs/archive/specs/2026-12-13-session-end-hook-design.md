# 会话结束 hook 整文件上送的根治：设计稿（方案 C，已落地并合入）

**性质**：代码审计账本 [2026-12-12-code-audit-fixes.md](2026-12-12-code-audit-fixes.md) §一 #2 与 §五 的根治项，账本裁定「须先出设计」。**本文只出设计，未动任何实现**；读完 §七 的裁定点后另开实施计划。**状态（2026-12-13）**：方案 C 已实现并合入本地 main（合并提交 `0f9027db`，未推送）——落地记档在账本 §十二，实施计划在 `docs/superpowers/plans/2026-12-13-session-end-hook-flush.md`；下文保持开工前的设计原貌，没有按实现回改。事实基线：分支 `fix-audit-batch3` 头 `464490fb`（2026-12-13 核）。

**读法**：每条事实带来源标记——〔读码〕本仓代码、〔官方〕Claude Code hooks 官方参考（2026-12-12 抓取，页面标注最后修改 2026-12-11）与运行时行为（读本机已装的 2.1.337 程序文本）、〔实测〕本机跑出来的、〔推断〕没有核过、列入 §九。

## 一、结论先行

- 现行 `session-end.sh` 的问题不止账本记的「未脱敏、与 ingest 段重复入库」两条。本次实测补出三条更要紧的：**超过约 1 MiB 的会话根本发不出去**（载荷放在命令行参数里，撞操作系统的参数长度上限）、**脚本自身的耗时就能超过 Claude Code 给的预算**（缺省 1.5 秒）、**有积压时先重放后投递，本次会话排在一个 5 秒的旧请求后面**。三者叠加的后果是长会话静默丢失——恰恰是最该留下的那些。
- 推荐方案 **C：hook 只登记、投递交给后台**。hook 把「哪个文件、哪个会话」写成一条几十字节的待发记录（毫秒级，不碰网络、不读会话文件），随即唤起一个脱离 hook 生命周期的后台投递进程；投递进程走现有的适配器路径（解析 → 脱敏 → 切段 → 逐段带时间上送）。脱敏、切段、时间保真、内存放大、体积上限、参数上限、预算超时七件事一并消失，服务端零改动，用户的 `settings.json` 不用改。
- 需要你裁定的有八处，集中在 §七；其中最要紧的是三处：方案取舍（R1）、库里已有的裸会话 id 行怎么处置（R2）、是否允许跑一次真模型的行为门实验（R8）。

## 二、现状与实测

### 2.1 现行链路〔读码〕

`integrations/claude-code/hooks/session-end.sh`（75 行）：

1. 读 stdin 的 `transcript_path` / `session_id`；`project = basename "$PWD"`。
2. `jq --rawfile` 把整份 JSONL 文本塞进一个 JSON 字符串当 `content`——不脱敏、不切段、不带 `at`、不带 `untrusted`。
3. **先**重放 `~/.lingtai/outbox/` 里的积压（每个请求 `curl -m 5`，上限 50 条，超限丢最旧）。
4. **再**用 `curl -d "$payload"` 投递本次会话——整个载荷作为命令行参数传给 curl，同样 `-m 5`。
5. 非 2xx 就把载荷原子写进 outbox，等下一次会话结束重放。脚本恒退出 0。

接线：`settings.example.json` 与 `lingtai install claude-code` 写进 `~/.claude/settings.json` 的都是 `{type: command, command: bash …/session-end.sh}`，**没有 `timeout`，也没有 `async`**〔读码〕。

服务端：`POST /api/capture` 请求体上限 64 MiB（第一批修的），`capture_event` 原样落一行，`at` 取服务端墙钟〔读码〕。

对照面——适配器路径（`lingtai session ingest` 与 serve 的 `[ingest]` 调度器）〔读码〕：`ClaudeCodeAdapter::parse` 只取 `type ∈ {user, assistant}` 的文本（thinking、工具调用与工具结果剥离，图片换成占位行）→ `Redactor` 十条凭据规则 → `segment_session`（30 分钟或 20 条一窗，每段截到 24k 字符）→ 段 id `<会话 id>-wNNN`，`at` 取窗内首条消息的时间戳 → 逐段 `POST /api/capture`。

### 2.2 本机实测〔实测〕

方法：用合成的会话记录喂仓库里真实的 hook 脚本，`LINGTAI_URL` 指向本机假服务端（只记收到的请求），`HOME` 指到临时目录。实验脚本是一次性的，没有入库；方法如本节首句所写，任何人都能够照着复现。

| 会话大小 | 主投递到达服务端 | 脚本耗时（不含网络） | outbox |
|---|---|---|---|
| 0.3 MB | 是 | 0.04 s | 空 |
| 0.8 MB | 是 | 0.04 s | 空 |
| 1.2 MB | **否** | 0.06 s | 1 条 |
| 2.0 MB | **否** | 0.07 s | 1 条 |
| 5.0 MB | **否** | 0.15 s | 1 条 |
| 30 MB | **否** | 0.75 s | 1 条 |
| 60 MB | **否** | **1.51 s** | 1 条 |

- **参数上限**：`getconf ARG_MAX` = 1048576，单个 1.5 MB 的参数 exec 失败、0.9 MB 成功。`curl -d "$payload"` 把载荷放在参数里，所以 macOS 上超过约 1 MiB 的会话主投递必然失败——bash 报「参数列表过长」，curl 根本没启动——只能落 outbox 等下一次会话结束。
- **脚本自身耗时**：60 MB 的会话光「拼载荷 + 写 outbox」就要 1.51 秒，已经越过 1.5 秒缺省预算。按官方文档的取消语义推论，被取消时连 outbox 那一步都走不完，这次会话就没了，且没有任何痕迹（取消行为本身没有实测，见 §八 E-A）。
- **积压的时间线**：先让一个 8 MB 会话落 outbox（服务端在线也落——见上一条），再结束一个 0.2 MB 的会话，服务端每个请求处理 2.5 秒。脚本总耗时 6.07 秒，服务端收到的两个请求依次是旧的 8 MB（2.51 秒）、本次 0.2 MB（2.50 秒）。按 1.5 秒预算推论，脚本会死在重放旧请求的路上：本次会话既没上送，也没进 outbox（同上是推论）。
- **本机分布**（`~/.claude/projects`，只统计大小）：1791 份会话记录共 2407 MB，最大 65.7 MB；超过 128 KiB 的 1774 份（99.0%），超过 1 MiB 的 595 份（33.2%），超过 8 MiB 的 39 份，超过 64 MiB 的 1 份。
- 本机没有装这组 hook（`~/.lingtai/hooks/` 下无脚本，`settings.json` 无 SessionEnd 条目，outbox 为空），所以没有生产数据可以对照；上面的读数都来自隔离实验。

### 2.3 Claude Code 一侧〔官方〕

- SessionEnd hook **缺省超时 1.5 秒**，退出、`/clear`、交互式 `/resume` 切换会话时都是这个预算。
- 要加时只有两条路：给 hook 写 `timeout`（总预算自动抬到设置里最大的那个 `timeout`，上限 60 秒；插件提供的 hook 上的 `timeout` 不抬预算），或设环境变量 `CLAUDE_CODE_SESSIONEND_HOOKS_TIMEOUT_MS`。
- hook 到时后，Claude Code **取消它并丢弃输出**——除非是 `async: true` 的 command hook。
- `async: true` 的 hook 在后台跑、不阻塞；一旦在后台跑起来就不再受 `timeout` 约束。但 **`claude -p` 模式收尾时会杀掉还在跑的 async hook**（结果记为 cancelled）；官方给的做法是「要活过 `claude -p` 会话的工作，从 hook 里起一个完全脱离的进程」。
- hook 里起后台进程时要把 stdout/stderr 重定向掉，否则 hook 自己的进程退出后还要多等最多 10 秒。
- `transcript_path` 指的文件是异步写的，hook 触发时**可能还没写进当前这一轮最后几条消息**。
- 以上前两条在本机已装的 2.1.337 程序文本里核对到了同一套逻辑：缺省预算常量是 1500 毫秒，实际预算取「环境变量或 1500」与「各 hook 里最高的 `timeout`」两者的较大值；hook 的公共输入带 `cwd`、`permission_mode`、`session_id`、`transcript_path`，SessionEnd 在其上追加 `hook_event_name` 与 `reason`。

## 三、问题清单

| # | 问题 | 来源 |
|---|---|---|
| P1 | 超过约 1 MiB 的会话主投递必然失败（载荷在命令行参数里）；Linux 上单个参数的上限更小（128 KiB，〔推断〕），按本机分布几乎所有会话都会中 | 实测 + 读码 |
| P2 | 缺省预算 1.5 秒，脚本却按 5 秒设计；大会话光拼载荷就超预算，被取消后连 outbox 都没写——静默丢失 | 官方 + 实测 |
| P3 | 先重放积压再投递本次会话：积压里有一个慢请求，本次会话就排在它后面，预算内轮不到 | 实测 + 读码 |
| P4 | 不脱敏：会话里的凭据明文入库 | 读码 |
| P5 | 不切段、不带 `at`：一行底账、一个索引文档，时间是会话结束的时刻而不是发生时刻 | 读码 |
| P6 | 整文件单文档的内存放大（账本 §四：中英混排约 5 倍，英文为主最坏约 33 倍） | 账本 §四 |
| P7 | 超过 64 MiB 永远 413，却进 outbox 无限重放 | 账本 §五 |
| P8 | 与适配器路径对同一会话**重复入库**：hook 行的键是裸会话 id，适配器行是 `<id>-wNNN`，两者共存——一份原始、一份清洗过 | 读码 |
| P9 | 提炼只读每行前 24k 字符（`encode.rs` 的 `MAX_CONTENT_CHARS`）。hook 行是原始 JSONL，长会话进模型的只有开头一小段，还裹着 JSON 噪声 | 读码 |
| P10 | `project` 两套口径：hook 写 `basename $PWD`（如 `lingtai`），适配器写 Claude Code 的项目目录名（如 `-Users-hjx-workspace-lingtai`，是路径的有损编码）。提炼的项目子 scope 回退（`dir_project`）按前者设计，走适配器路径的会话会落出 `personal:<owner>:-Users-hjx-workspace-lingtai` 这样的 scope | 读码 |
| P11 | 脚本依赖 `jq` 却不检查它在不在；缺 `jq` 时载荷为空，空文件照样进 outbox | 读码 |
| P12 | 文档与注释说三面「同键幂等收敛」（`docs/integrations*.md` §6.3 的标题与引语、`ingest_sched.rs` 模块头），与 P8 的事实相反——同一节第三条自己就写了后缀不同。已随本设计稿更正 | 读码 |

P10 顺带核实出两点对后面有用的事实〔实测〕：其一，Claude Code 会话记录里每条 user/assistant 行都带 `cwd` 字段——逐行核对最近 12 份文件，user 10293 行、assistant 18448 行无一缺失。其二，项目目录名还原不回路径：它是把路径里的 `.` 和 `/` 换成 `-` 得来的，下划线也会变成横线（`java_h6` 对应目录名 `java-h6`），会话中途进工作树的记录也挂在别的目录下——最近 12 份文件里有 2978 行的 `cwd` 与所在目录名对不上。

## 四、方案

### 4.1 候选与取舍

| 方案 | 做法 | 解决了 | 没解决 |
|---|---|---|---|
| A | 服务端收整文件后自己切段脱敏 | P4 P5 P6 P9 | P1 P2 P3 P7：整文件仍要在 hook 里上送 |
| B1 | hook 同步调 `lingtai session ingest --file`，并给 hook 配 `timeout` 30–60 秒 | P1 P4–P9 | P2 只是推后：大会话或慢链路照样到时被杀，且被杀时没有落盘记录；手工接线没配 `timeout` 的用户还是 1.5 秒；退出会话要等人 |
| B2 | 同上，改 `async: true` | 不占预算 | `claude -p` 收尾会杀；交互式退出后是否存活官方没写〔推断〕；同样没有落盘记录，进程被杀即丢 |
| **C（推荐）** | hook 只登记，后台投递走适配器路径 | P1–P9 P11 P12 | — |
| D | 去掉 hook，只靠 serve 的 `[ingest]` 调度器 | 全部 | 只适用于 serve 与 Claude Code 同机；远端 serve 形态没有事件驱动采集了；缺省 `quiet_secs = 120`，要等两分钟 |

B1 的实质是 C 去掉「持久化登记」之后的样子：进程被杀或机器重启时，正在传的那次会话没有任何记录可以重来。要满足「不丢会话」，落盘的记录省不掉，所以直接做 C。D 不满足团队部署（远端 serve）这一形态，但同机部署可以在文档里推荐开 `[ingest]`。

### 4.2 推荐方案 C 的形态

```
Claude Code ──SessionEnd──▶ session-end.sh ──▶ lingtai session flush --enqueue
             (预算 1.5 秒)     (约 10 行)          │ ① 解析 stdin，写一条待发记录（原子落盘）
                                                   │ ② 起一个脱离的投递进程，立刻返回
                                                   ▼                       典型耗时 几十毫秒
                                          ~/.lingtai/spool/pending/<hash>.json
                                                   │  {transcript_path, session_id, project, …}
                                                   ▼
                                   lingtai session flush --drain（后台，单实例）
                                     取最旧一条 → 读文件 → 解析 → 脱敏 → 切段
                                     → 逐段 POST /api/capture（带 at）→ 删记录
                                     瞬时失败：退避后重试，几轮后退出，下次触发再来
                                     永久失败：挪进 failed/，不堵队首
```

三个部分的职责：

**hook 脚本**缩成垫片，不再有 JSON 处理、curl、outbox：

```bash
#!/usr/bin/env bash
command -v lingtai >/dev/null 2>&1 || exit 0
input=$(cat)
printf '%s' "$input" | lingtai session flush --enqueue >/dev/null 2>&1
exit 0
```

`session-start.sh` 开头加一行 `lingtai session flush --spawn`（尽力而为，不在前台投递）——服务端恢复后，下一次开会话就把积压清掉，不用等到那次会话结束。

**登记**（`--enqueue`）：stdin JSON 里取 `transcript_path`（文件不存在则什么都不做）、`session_id`、`cwd`（缺则取进程工作目录）；`project = basename(cwd)`，与现行口径一致。记录按 `transcript_path` 的哈希命名，同一路径重复登记是覆盖而不是追加。记录不绑定身份：投递进程用自己读到的客户端配置（`LINGTAI_URL` / `LINGTAI_TOKEN` 或 `~/.lingtai/config.toml`）——与现行 outbox 的重放是同一个性质，单机单用户下没有差别。写盘走「临时文件 + rename」。登记完起投递进程：`Command::new(current_exe)`，参数 `session flush --drain`，stdio 全接空，`process_group(0)` 让它自成进程组。

**投递**（`--drain`）：

- **单实例**：对 `~/.lingtai/spool/.lock` 取排他文件锁（进程退出或崩溃时由操作系统自动释放，不需要陈旧锁判定）。第二个投递进程拿不到锁就立即退出。
- **每条**：文件已不存在 → 挪进 `failed/`（原因 `source_missing`）；读文件前后各取一次 `(size, mtime)`，不一致就重读，最多三次——对付「transcript 异步写、hook 触发时还没写完」；解析出零条消息 → 算成功；之后解析 → 脱敏 → 切段 → 逐段上送，与 `lingtai session ingest` 同一段代码。
- **失败分类**：连接失败、超时、5xx、429 是瞬时——这条留在队首，本轮到此为止；401/403/404/413/422 和解析错误是永久——挪进 `failed/`，附一截原因，继续处理下一条。瞬时失败的退避是 2 秒起逐轮翻倍、封顶 60 秒，八轮后退出。
- **存量 outbox**：`~/.lingtai/outbox/session-end-*.json` 是整文件载荷，投递进程把其中的 `content` 当作 JSONL 文本喂进同一条管线（`project`、`session_id` 取自载荷），成功后删文件。老 hook 留下的积压因此也能送达，而且是清洗过的形态。
- **上限**：待发记录按条数封顶（建议 1000，超限丢最旧并告警），沿袭 outbox 的做法；记录只是指针，通常到不了。

**命令面**：`lingtai session flush`

| 用法 | 行为 |
|---|---|
| `--enqueue` | 供 hook 调用：读 stdin、登记、起后台投递，随即退出 |
| `--spawn` | 起后台投递后返回（供 session-start hook、手工触发） |
| `--drain` | 前台跑投递直到队列空或瞬时失败放弃，打一行摘要（待发/送达/失败）——手工排障与定时任务用 |
| `--status` | 打印待发数、失败数、最旧一条的登记时间 |

`--drain` 与 `lingtai session ingest` 共用一个「单个文件 → 段列表」的函数，从 `ingest.rs` 的 `run_import_with` 里抽出来；调度器那份不动（它在另一个 crate，这次不扩大范围）。

### 4.3 这样做之后各问题的去向

| 问题 | 去向 |
|---|---|
| P1 参数上限 | 载荷不再进命令行；逐段上送，每段几十 KB |
| P2 预算 | hook 路径只有一次进程启动加一次小文件写，与会话大小、链路无关 |
| P3 积压 | 不在 hook 里重放；投递进程按最旧优先，失败有退避 |
| P4 P5 P9 | 走适配器路径：脱敏、切段、`at` 取首条消息时间；提炼读到的是清洗过的正文 |
| P6 | 没有整文件单文档 |
| P7 | 没有 64 MiB 这道坎；本机最大那份 65.7 MB 也能进 |
| P8 P12 | hook 不再写裸会话 id 行；三面的键形统一为 `<id>-wNNN` |
| P10 | 投递时 `project` 取登记里的 `basename(cwd)`，hook 来源的行口径不变 |
| P11 | 不再依赖 `jq` 和 `curl` |

### 4.4 不改的部分

- **服务端零改动**。`/api/capture` 的 64 MiB 上限先留着：没重跑 `lingtai install` 的用户还在跑老脚本，调小会让他们的上送变成 413。等老脚本换代之后另批收回（R5）。
- **`settings.json` 的 hook 形态不变**。不需要 `timeout`，也不需要 `async`——重跑 `lingtai install claude-code` 只是把三个脚本逐字节重写一遍。
- **serve 的 `[ingest]` 调度器不动**。同机部署两个都开时，它们对同一文件写出相同的键；正文一致，重采判为未变更，不触发软失效。`project` 列的取值两路不同（见 R3），后写的覆盖先写的——R3 采纳后两路完全一致。
- **不改 `/api/capture` 的契约**，不加批量端点。逐段上送的请求数随会话变大（估算每 MB 原始记录几十段，〔推断〕）；限流缺省关着，开了的话 429 按瞬时失败退避。真遇到再议批量端点。

## 五、业界对标

| 产品做法 | 本仓现状 | 差距 | 修正 |
|---|---|---|---|
| 日志与遥测采集端（Fluent Bit、Vector、OpenTelemetry Collector、Filebeat 这一类）：被采集进程只写本地缓冲，由独立的转发进程负责网络投递与重试退避，进程崩溃不丢〔架构形态属通识；各家缓冲介质与退避参数为推断，未逐一核对文档〕 | 网络投递就在 hook 的关键路径里，失败后才落盘 | 顺序反了：应当先落盘、后投递 | 先登记再投递，投递不在 hook 里 |
| 崩溃上报与分析类 SDK（Sentry、Firebase Crashlytics 一类）：发送失败落本地盘，下次启动先补发，队列有上限、超限丢最旧〔推断〕 | outbox 有上限、丢最旧，这点一致；但补发挂在下一次会话结束的关键路径上 | 补发不该占用户的等待时间 | 后台投递，session-start 只负责唤起 |
| Claude Code 官方对 hook 的定位：缺省 1.5 秒，慢活长活起完全脱离的进程〔官方〕 | 脚本按 5 秒设计，同步做网络 IO | 与平台预算不符 | hook 只做毫秒级的登记 |
| Claude Code 插件生态里做会话后处理的 hook 多走后台进程〔推断〕 | 同上 | 同上 | 同上 |
| git hooks 生态：hook 内只做快检查，慢任务交给后台或 CI〔推断〕 | — | — | 同上 |

## 六、迁移

1. **升级**：重跑 `lingtai install claude-code`，脚本重写，`settings.json` 不动。经 `install` 装的话脚本与命令同出一个二进制（`include_str!` 内嵌），不会出现「新脚本配旧命令」。反过来手工拷了新脚本、二进制没换的，新脚本调不到 `session flush`，会静默不采集——实施时给这种情况一个可见的信号（`lingtai doctor` 核对已装脚本与内嵌版本是否一致）。
2. **存量 outbox**：无需人工处理，投递进程自动按新管线送达后删除。
3. **库里已有的裸会话 id 行**（原始 JSONL、未脱敏、整文件一行）：新方案不再写这种行，已有的那些会原样留着——照常参与检索，还没提炼过的会被提炼读到。处置见 R2。
4. **已从这些原始行提炼出的记忆**不在本设计范围内——那批记忆的来源指针指着裸 id 行，R2 选清理的话要连带考虑。
5. **没重跑 install 的用户**：行为与现在完全一样（含上面所有问题），文档里写明白。

## 七、待裁定

**裁定（2026-12-13）**：R1 取方案 C，**开工**；R8 **先不跑真模型**（不需要真模型的取证先做，非要真模型的留给用户手动跑）；R2–R7 没有逐项问，按下表建议取，实施计划里注明哪些是按建议取的。下表保留裁定前的原貌。

| # | 裁定点 | 选项与建议 |
|---|---|---|
| R1 | 方案 | 建议 **C**。B1 实现更小但「被杀即丢」，D 不覆盖远端 serve |
| R2 | 库里已有的裸会话 id 行 | **M1** 留着不动，靠 retention 自然淘汰；**M2** 重跑一遍 `lingtai session ingest claude-code` 把清洗过的段补齐，然后把对应的裸 id 行墓碑化（`tombstone_transcript_sessions`：正文清空、行保留，`lt:t:` 指针不悬空；墓碑化之后要同步摘掉段向量行与段索引文档——这个契约本身只清正文，现行的 docs 孤儿清理就漏了后一步，见账本 `2026-12-12-code-audit-fixes.md` §十 观察项 1，实施时并成一个共用的清理入口）；**M3** 不分青红皂白把裸 id 行全部墓碑化，再全量重采。建议 **M2**，做成一条显式命令、由你手动触发——这些行没有脱敏过，留着是风险；M3 会丢掉源文件已被清理的那些会话 |
| R3 | `project` 口径 | 本设计让 hook 来源的行保持 `basename(cwd)`。建议**并入本批、作为第二步**：让 claude-code 适配器也改成从记录首条消息的 `cwd` 字段取 `basename`（取不到再退回目录名），三面就完全一致，同时修掉 P10 里走调度器与命令行导入的会话落出 `personal:<owner>:-Users-…` 子 scope 的问题。不并的话，同机部署两路同开时同一批行的 `project` 列会互相覆盖。代价：适配器来源的行在下次重采时 `project` 变值（存量行不动），评测夹具若带 `cwd` 也会跟着变，实施时要查 |
| R4 | 内容保真度 | 适配器路径只留 user/assistant 文本，工具结果、thinking 不入库，每段截到 24k 字符——这是其他所有 Agent 的既有口径，但比现行 hook 的「原文全量」窄。接受这个口径，还是另议「保真模式」？建议接受 |
| R5 | `/api/capture` 的 64 MiB 上限 | 现在留；老脚本换代后收回。要不要现在就定一个收回的时点？ |
| R6 | 命名 | `lingtai session flush` 与 `~/.lingtai/spool/`。备选 `session drain` |
| R7 | 文件锁实现 | 用 `fs4` 的排他锁（Cargo.lock 里已有 0.8.4，是别的 crate 带进来的传递依赖，需在 `lingtai-cli` 里声明成直接依赖）；或者不引依赖，用锁目录加「超过 15 分钟视为陈旧」。建议 `fs4`——崩溃自动释放 |
| R8 | 行为门实验 | §八 的实验要跑 `claude -p`，会调你代理上的模型（每次一个词的提示，约四五个回合）。**要不要跑、什么时候跑，由你定** |

另有两条安全项与本报无关，一并记在账本 §九等裁定：`?token=` 链接登录的收紧、refresh token 重用检测。

## 八、开工前须实测（行为门）

下面四件是设计的地基，除 E-D 已由程序文本核对之外，现在只有官方文档或推断。按防返工规约，开工第一步先测，测出来与设计不符就回来改设计：

| # | 测什么 | 怎么测 | 结论影响什么 |
|---|---|---|---|
| E-A | 到时取消的具体行为：发什么信号、是否连子进程一起杀 | 隔离的 `claude -p`，`--setting-sources ""` 加内联 `--settings` 挂一个「打时间戳、睡 4 秒、再打时间戳」的 SessionEnd hook，看 `--debug-file` 与第二个时间戳有没有落下 | 证实 P2；决定脱离要做到什么程度 |
| E-B | 脱离的投递进程能否活过三种收尾：hook 被取消、`claude -p` 结束、交互式退出 | hook 里起一个自成进程组、stdio 接空、每秒打时间戳打 10 秒的子进程，看三个场景下时间戳打满没有 | 方案 C 的核心假设。交互式退出那一格需要真终端，可能得你配合 |
| E-C | SessionEnd 触发时 `transcript_path` 里有没有最后一轮 | hook 把文件大小与行数记下来，会话结束后再对一次 | 「读前读后比对、不一致重读」够不够，要不要再加起步前的等待 |
| E-D | SessionEnd 的 stdin JSON 到底有哪些字段 | 已由程序文本核对（§2.3）；实施时顺手把一次真实的 stdin 落盘对一下即可 | `cwd` 在场；不在就退回进程工作目录 |

另有一件不依赖模型的自动化验证：用 Rust 集成测试跑真实的 hook 脚本（stub 掉 PATH 上的 `lingtai`，`HOME` 指临时目录，喂 60 MB 的会话），断言脚本在 1 秒内退出、退出码 0、待发队列里有一条。这条进了测试就永远不用再靠人记。

## 九、未核实的断言（推断）

- Linux 上单个参数的上限是 128 KiB（内核常量 `MAX_ARG_STRLEN`），没有在这台机器上测。
- Claude Code 取消 hook 时用的信号、是否按进程组杀；脱离的子进程在三种收尾场景下的存活。
- SessionEnd 触发时会话记录落后多少。
- §五 里各产品的缓冲介质、上限与退避参数。
- 「每 MB 原始记录几十段」是按适配器的保留规则估的，没有量。
- 适配器改取 `cwd` 之后评测夹具的 `project` 取值是否变化，没有查。

## 十、涉及面与规模（供排期参考，未写实施计划）

| 位置 | 改动 |
|---|---|
| `integrations/claude-code/hooks/session-end.sh` | 75 行 → 约 10 行 |
| `integrations/claude-code/hooks/session-start.sh` | 加一行唤起 |
| `crates/lingtai-cli/src/cli/commands/session/flush.rs`（新） | 登记、队列、锁、投递、存量 outbox 转送，含单测 |
| `crates/lingtai-cli/src/cli/commands/session/ingest.rs` | 抽出「单文件 → 段列表」函数，供两边共用 |
| `crates/lingtai-ingest/src/adapters/claude_code.rs`（R3 采纳时） | `project` 改取首条消息 `cwd` 的目录名 |
| `crates/lingtai-cli/src/cli/args.rs` | `SessionCommand::Flush` |
| `crates/lingtai-cli/src/cli/commands/install.rs` | 内嵌脚本随动；补 hook 脚本的行为测试 |
| `crates/lingtai-cli/src/cli/commands/doctor.rs` | 核对已装脚本与内嵌版本是否一致（防「新脚本配旧命令」静默失效） |
| `crates/lingtai-cli/locales/cli.yml` | 摘要行的中英文案 |
| `docs/integrations*.md` | §3.1、§6.3、对照表重写；P12 的说法更正 |
| `docs/testing*.md` | 用例数 |
| 服务端 | 无 |

量级估计一到两天：投递与队列的逻辑不复杂，时间主要花在 §八 的实测、失败分类的测试矩阵和文档上。
