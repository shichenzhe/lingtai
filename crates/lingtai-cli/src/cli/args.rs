//! clap 命令树。子命令与 flag 名是跨任务契约（hooks、验收脚本依赖），禁止改名。

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

use crate::cli::commands::memories::import_mem::parsers::Format;

#[derive(Debug, Parser)]
#[command(name = "lingtai", version, about = "LingTai 记忆服务 CLI", long_about = None)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,

    /// 日志级别（tracing 统一写 stderr；stdout 是命令数据通道）
    #[arg(short, long, global = true, value_enum, default_value = "warn")]
    pub log_level: LogLevel,

    /// 输出语言（zh|en；缺省读 LT_LANG 环境变量，再缺省 zh——现状零漂移）
    #[arg(long, global = true)]
    pub lang: Option<String>,
}
#[derive(Debug, Subcommand)]
pub enum Command {
    /// 启动 REST/UI/MCP 服务（lingtai-server）
    Serve(ServeArgs),
    /// 本地 MCP 网关：单进程双监听——stdio 与本地 streamable-http（缺省
    ///   127.0.0.1:8421），两面都经 REST 调 serve
    Local(LocalArgs),
    /// LDAP 登录换发 token 并落盘客户端配置（交互读用户名
    ///   （可见）与密码（隐藏）；密码优先 LINGTAI_PASSWORD env 非交互注入）
    Login(LoginArgs),
    /// 客户端配置管理（写 ~/.lingtai/config.toml 的 [client] section）
    Config(ConfigArgs),
    /// 检测服务端连通性（REST /api/index + MCP /mcp initialize），任一失败退出码 1
    Doctor(DoctorArgs),
    /// 一键接入 AI Agent 客户端（写 MCP 注册/hooks/记忆规范；stdio 形态，
    /// 凭证收敛在 ~/.lingtai/config.toml 不落第三方配置）
    Install(InstallArgs),
    /// 移除 install 写入的接入物（对称卸载；不动用户其他配置）
    Uninstall(UninstallArgs),
    /// 记忆域命令组：add / search / get / view / profile / import / export
    Memory {
        #[command(subcommand)]
        command: MemoryCommand,
    },
    /// 底账域命令组：ingest（transcripts 会话采集导入）、flush（会话结束 hook 的待发队列）
    Session {
        #[command(subcommand)]
        command: SessionCommand,
    },
    /// 向量嵌入回填（REST 调 POST /api/admin/embed-backfill；服务端持有 embedder）
    Embed(EmbedArgs),
    /// skill 目录面——active procedural 记忆的
    /// `<id>：description` 行目录（hooks 会话注入用；description
    /// 与原生 skills 的 frontmatter 同源）。
    Skills(SkillsArgs),
    /// 到期目录面——已触发未 ack 的提醒行
    /// `<id>：<body 首行>（due <trigger_at>）` 行目录（hooks
    /// 会话注入用；空结果零输出——hook 契约零噪音）。
    Due(DueArgs),
    /// 交接单域命令组：inbox（发给我的活跃交接单目录——hooks 会话注入用）
    Handoff {
        #[command(subcommand)]
        command: HandoffCommand,
    },
    /// 从 active 记忆生成 Agent 规则文件（AGENTS.md / CLAUDE.md；REST 拉取）
    Generate(GenerateArgs),
    /// 检索质量评测（自起临时 serve，seeded 数据集，recall@k / MRR；
    ///   --dataset-file 外部数据集，公开基准对齐）
    Eval(EvalArgs),
}

/// 记忆域子命令（add/search/get/view/pin/unpin/pinned/import/export）。
#[derive(Debug, Subcommand)]
pub enum MemoryCommand {
    /// 添加一条记忆；成功时最后一行打印新记忆的 ULID id
    Add(AddArgs),
    /// 全文检索；默认表格输出（含 id 列），可选 CSV / JSON
    Search(SearchArgs),
    /// 按 id 读取单条记忆，打印 JSON
    Get(GetArgs),
    /// 打印 scope 索引视图（MEMORY.md 列表文本，原文无前后缀）
    View(ViewArgs),
    /// 画像正文预载（user 型记忆紧凑渲染——session-start hook 注入面：
    /// 确定性预取，画像恒相关）
    Profile(ProfileArgs),
    /// 置顶一条记忆（人定的常驻层：会话启动时全文注入）；打印置顶后的 id
    Pin(PinArgs),
    /// 取消一条记忆的置顶；打印取消后的 id
    Unpin(PinArgs),
    /// 置顶记忆列表（全文，带常驻预算——session-start hook 注入面）
    Pinned(PinnedArgs),
    /// 他牌记忆/rules 导入（mirror/cursor-rules/windsurf/clinerules/
    ///   agents-md 五格式 + auto 嗅探；入库走 upsert-by-source 直 active；
    ///   transcripts 采集在 `session ingest`）
    Import(ImportArgs),
    /// 直连数据目录导出 Markdown（不走 REST）
    Export(ExportArgs),
}

/// 底账域子命令（transcripts 会话采集导入、会话结束 hook 的待发队列）。
#[derive(Debug, Subcommand)]
pub enum SessionCommand {
    /// Agent session 历史导入（多 Agent 采集；--dry-run 只打印摘要）
    Ingest(IngestArgs),
    /// 一次性维护：墓碑化旧版会话结束 hook 直投的裸会话 id 行（原文未
    ///   脱敏，2026-12-12 审计 R2 存量）——缺省干跑只列不写，--apply 落
    ///   tombstone（段向量与段索引联动随门面）；须 serve 停机跑
    PurgeLegacyHookRows {
        /// serve 配置 TOML（服务端 [storage]；缺省内置默认）
        #[arg(long)]
        config: Option<PathBuf>,
        /// 真正落墓碑（缺省只列将清行）
        #[arg(long)]
        apply: bool,
    },
    /// 会话结束 hook 的待发队列（登记 / 唤起后台投递 / 前台投递 / 看状态）
    Flush {
        /// 供 hook 调用：读 stdin 的 hook JSON、登记、起后台投递，随即退出
        #[arg(long, conflicts_with_all = ["spawn", "drain", "status"])]
        enqueue: bool,
        /// 与 --enqueue 连用：登记来自压缩边界（PreCompact hook），投递的每一段带
        /// 压缩标记，服务端落库后唤醒 dream 提炼
        #[arg(
            long,
            requires = "enqueue",
            conflicts_with_all = ["spawn", "drain", "status"]
        )]
        compact: bool,
        /// 起后台投递后立即返回（供 session-start hook 与手工触发）
        #[arg(long, conflicts_with_all = ["drain", "status"])]
        spawn: bool,
        /// 前台投递到队列空或被鉴权 / 瞬时失败截断，打一行摘要（排障与定时任务）
        #[arg(long, conflicts_with = "status")]
        drain: bool,
        /// 打印待发数、失败数、最旧一条的登记时间（不带任何开关时也是它）
        #[arg(long)]
        status: bool,
        /// 客户端配置文件路径（缺省 ~/.lingtai/config.toml；--spawn 原样带给后台
        /// 投递进程，--enqueue 是 hook 路径、不读客户端配置）
        #[arg(long, conflicts_with_all = ["enqueue", "status"])]
        config: Option<PathBuf>,
    },
}

/// config 子命令（key 不带 section 前缀，固定写 [client] section）
#[derive(Debug, Subcommand)]
pub enum ConfigCommands {
    /// 创建配置文件骨架（已存在则跳过）
    Init,
    /// 查看当前配置
    Show,
    /// 设置配置项（server_url | gateway_bind | default_user | auth_token）
    Set { key: String, value: String },
}

// 各子命令 payload（clap Args struct——main.rs 直传 commands/，三层手动
// 转发退役）。--config 一旗三义收编：客户端读者各自带 `--config` 旗标
// （缺省 None → resolve_client 回落 ~/.lingtai/config.toml）；serve/local
// 的 `--config` 同名不同义（服务端 TOML / 网关配置）；config 组旗标挂
// 组级；install/uninstall/export/eval 不读客户端配置（无 config 字段）。

/// serve 子命令 payload（`--config` 语义 = 服务端 TOML，非客户端配置）。
#[derive(Debug, Args)]
pub struct ServeArgs {
    /// serve 配置 TOML（服务端 [server]/[storage]/[backup]；缺省内置默认：bind 0.0.0.0:8420、./data）
    #[arg(long)]
    pub config: Option<PathBuf>,
}

/// local 子命令 payload（`--config` 语义 = 网关客户端配置文件）。
#[derive(Debug, Args)]
pub struct LocalArgs {
    /// 网关客户端配置 TOML（[client] section；缺省 ~/.lingtai/config.toml）
    #[arg(long)]
    pub config: Option<PathBuf>,
}

/// login 子命令 payload。
#[derive(Debug, Args)]
pub struct LoginArgs {
    /// 换发令牌的标签（缺省 hostname -s；审计事件与令牌列表展示用）
    #[arg(long)]
    pub label: Option<String>,
    /// 令牌有效期秒数（缺省 = 永久；服务端钳 60..31536000
    /// 即 1 分钟..365 天，超界取边界值不报错）
    #[arg(long)]
    pub ttl_secs: Option<u64>,
    /// 客户端配置文件路径（缺省 ~/.lingtai/config.toml）
    #[arg(long)]
    pub config: Option<PathBuf>,
}

/// config 子命令组 payload（`--config` 挂组级：
/// `lingtai config --config <path> set <k> <v>`；三臂子树零改）。
#[derive(Debug, Args)]
pub struct ConfigArgs {
    #[command(subcommand)]
    pub command: ConfigCommands,
    /// 客户端配置文件路径（缺省 ~/.lingtai/config.toml）
    #[arg(long)]
    pub config: Option<PathBuf>,
}

/// doctor 子命令 payload。
#[derive(Debug, Args)]
pub struct DoctorArgs {
    /// 客户端配置文件路径（缺省 ~/.lingtai/config.toml）
    #[arg(long)]
    pub config: Option<PathBuf>,
}

/// install 子命令 payload（缺省直连形态解析客户端配置；`--gateway` 纯接线动作）。
#[derive(Debug, Args)]
pub struct InstallArgs {
    /// 目标客户端（claude-code 全套 / codex / cursor / gemini-cli / opencode）
    #[arg(value_enum)]
    pub target: InstallTarget,
    /// 写 stdio 网关条目（lingtai local）；缺省写直连 serve /mcp 的远程条目
    #[arg(long)]
    pub gateway: bool,
}

/// uninstall 子命令 payload（纯接线动作，不读客户端配置）。
#[derive(Debug, Args)]
pub struct UninstallArgs {
    /// 目标客户端
    #[arg(value_enum)]
    pub target: InstallTarget,
}

/// memory add 子命令 payload。
#[derive(Debug, Args)]
pub struct AddArgs {
    /// 记忆正文
    pub text: String,
    /// 记忆类型：episodic|semantic|procedural|feedback|user（缺省 episodic）
    #[arg(long = "type")]
    pub r#type: Option<String>,
    /// 标题
    #[arg(long)]
    pub title: Option<String>,
    /// scope（缺省由服务端回填 personal:default）
    #[arg(long)]
    pub scope: Option<String>,
    /// 逗号分隔标签
    #[arg(long, value_delimiter = ',')]
    pub tags: Vec<String>,
    /// 客户端配置文件路径（缺省 ~/.lingtai/config.toml）
    #[arg(long)]
    pub config: Option<PathBuf>,
}

/// memory search 子命令 payload。
#[derive(Debug, Args)]
pub struct SearchArgs {
    /// 检索词
    pub q: String,
    /// 按类型过滤
    #[arg(long = "type")]
    pub r#type: Option<String>,
    /// 按 scope 过滤
    #[arg(long)]
    pub scope: Option<String>,
    /// 至多返回条数
    #[arg(long, default_value_t = 20)]
    pub limit: usize,
    /// CSV 输出
    #[arg(long)]
    pub csv: bool,
    /// JSON 输出（与 --csv 同给时优先）
    #[arg(long)]
    pub json: bool,
    /// 客户端配置文件路径（缺省 ~/.lingtai/config.toml）
    #[arg(long)]
    pub config: Option<PathBuf>,
}

/// memory get 子命令 payload。
#[derive(Debug, Args)]
pub struct GetArgs {
    /// 记忆 ULID
    pub id: String,
    /// 客户端配置文件路径（缺省 ~/.lingtai/config.toml）
    #[arg(long)]
    pub config: Option<PathBuf>,
}

/// memory view 子命令 payload。
#[derive(Debug, Args)]
pub struct ViewArgs {
    /// scope（缺省 personal:default）
    #[arg(long)]
    pub scope: Option<String>,
    /// 至多行数
    #[arg(long, default_value_t = 200)]
    pub max_lines: usize,
    /// 客户端配置文件路径（缺省 ~/.lingtai/config.toml）
    #[arg(long)]
    pub config: Option<PathBuf>,
}

/// memory profile 子命令 payload。
#[derive(Debug, Clone, Args)]
pub struct ProfileArgs {
    /// scope（缺省不传 = 不按 scope 过滤，出行级可见范围内的全部）
    #[arg(long)]
    pub scope: Option<String>,
    /// 至多条数（画像面小，缺省 5）
    #[arg(long, default_value_t = 5)]
    pub limit: usize,
    /// 排除已置顶的行（会话启动 hook 在置顶段有内容时带：置顶段已全文注入，
    /// 不重复、不占画像名额）
    #[arg(long)]
    pub exclude_pinned: bool,
    /// 客户端配置文件路径（缺省 ~/.lingtai/config.toml）
    #[arg(long)]
    pub config: Option<PathBuf>,
}

/// memory pin / unpin 子命令 payload。
#[derive(Debug, Clone, Args)]
pub struct PinArgs {
    /// 记忆 ULID
    pub id: String,
    /// 客户端配置文件路径（缺省 ~/.lingtai/config.toml）
    #[arg(long)]
    pub config: Option<PathBuf>,
}

/// memory pinned 子命令 payload。
#[derive(Debug, Clone, Args)]
pub struct PinnedArgs {
    /// scope（缺省不传 = 不按 scope 过滤，出行级可见范围内的全部）
    #[arg(long)]
    pub scope: Option<String>,
    /// 至多条数（缺省 50）
    #[arg(long, default_value_t = 50)]
    pub limit: usize,
    /// 常驻预算（字符；缺省 6000，0 = 不设预算）
    #[arg(long, default_value_t = 6000)]
    pub max_chars: usize,
    /// 末行多一条占用读数（给人看的；hook 不带）
    #[arg(long)]
    pub usage: bool,
    /// 客户端配置文件路径（缺省 ~/.lingtai/config.toml）
    #[arg(long)]
    pub config: Option<PathBuf>,
}

/// memory import 子命令 payload。
#[derive(Debug, Args)]
pub struct ImportArgs {
    /// 导入格式（缺省 auto：逐文件嗅探——.mdc 扩展名/路径特征/
    /// agents-md 节头/mirror frontmatter，混合目录合法）
    #[arg(long, value_enum, default_value = "auto")]
    pub format: Format,
    /// 导入根（缺省 .；目录递归收集 .md/.mdc，文件则单文件）
    #[arg(long)]
    pub path: Option<PathBuf>,
    /// 显式 scope 覆盖（覆盖该批全部条目；缺省用各格式解析值）
    #[arg(long)]
    pub scope: Option<String>,
    /// 显式类型覆盖（semantic|procedural|episodic；缺省 semantic）
    #[arg(long = "type")]
    pub r#type: Option<String>,
    /// 只解析 + 报告，零网络调用
    #[arg(long)]
    pub dry_run: bool,
    /// 至多导入条数（防误指大目录）
    #[arg(long)]
    pub limit: Option<usize>,
    /// 客户端配置文件路径（缺省 ~/.lingtai/config.toml）
    #[arg(long)]
    pub config: Option<PathBuf>,
}

/// memory export 子命令 payload（直连数据目录，不读客户端配置）。
#[derive(Debug, Args)]
pub struct ExportArgs {
    /// 导出目录（缺省 ./export）
    #[arg(long)]
    pub out: Option<PathBuf>,
    /// 数据目录（缺省 ./data）
    #[arg(long)]
    pub data_dir: Option<PathBuf>,
    /// 追加导出 transcripts 原文（T0，transcripts/<owner>/<id>.md；缺省只导记忆层）
    #[arg(long)]
    pub with_transcripts: bool,
    /// transcripts 单行导出截断上限（chars；缺省 24000，0 = 不截断；仅 --with-transcripts 时生效）
    #[arg(long, default_value_t = lingtai_store::export::DEFAULT_TRANSCRIPT_MAX_CHARS)]
    pub transcript_max_chars: usize,
    /// 只导出该用户的 per-user 数据（`personal:<u>` 全 status 记忆 +
    /// owner=u transcripts——REST 导出端点同款投影，他人/共享 scope 不
    /// 混入；缺省不传 = 既有全库导出路径零漂移）
    #[arg(long)]
    pub owner: Option<String>,
}

/// session ingest 子命令 payload。
#[derive(Debug, Args)]
pub struct IngestArgs {
    /// Agent 名（claude-code / pi / opencode / codex / gemini-cli / cursor / trae /
    ///   qoder 等已实现面；仍为 stub 的注册名报"暂未支持"——支持矩阵见 README）
    pub agent: String,
    /// 覆盖默认扫描根（缺省用该 Agent 实测默认根中存在者）
    #[arg(long)]
    pub path: Option<PathBuf>,
    /// 只导入文件 mtime 晚于该 RFC3339 时间的会话
    #[arg(long)]
    pub since: Option<String>,
    /// 至多导入的会话文件数
    #[arg(long)]
    pub limit: Option<usize>,
    /// 只打印摘要，不发送任何请求
    #[arg(long)]
    pub dry_run: bool,
    /// 持续采集：一轮完成后等待间隔再扫增量（mtime 晚于上一轮开始时刻的
    /// 文件），Ctrl-C 退出
    #[arg(long, conflicts_with = "dry_run")]
    pub follow: bool,
    /// --follow 的轮询间隔秒数
    #[arg(long, default_value_t = 30, requires = "follow")]
    pub follow_interval: u64,
    /// 客户端配置文件路径（缺省 ~/.lingtai/config.toml）
    #[arg(long)]
    pub config: Option<PathBuf>,
}

/// generate 子命令 payload。
#[derive(Debug, Args)]
pub struct GenerateArgs {
    /// 生成目标：agents-md | claude-md
    #[arg(long, value_enum)]
    pub target: GenerateTarget,
    /// 输出路径（两 target 均是文件，缺省 ./AGENTS.md 与 ./CLAUDE.md）
    #[arg(long)]
    pub out: Option<PathBuf>,
    /// scope 过滤（缺省跨全部 scope）
    #[arg(long)]
    pub scope: Option<String>,
    /// 项目共享段 slug（仅 agents-md / claude-md
    /// 生效——拉 `scope=project:<slug>` 的 semantic/procedural 追加
    /// 项目共享两节；缺省 basename $PWD——会话底账的 project 列取会话
    /// 首条消息 cwd 的目录名，会话在项目根启动时两者相同）
    #[arg(long)]
    pub project: Option<String>,
    /// 交接单注入路由键 machine（仅 agents-md / claude-md
    /// 生效）：交接单段只注入 to_machine 为 NULL（单未限定=恒匹配）
    /// 或等于本值的单；缺省 None=不限定路由（不做隐式 hostname 探测——
    /// 避免 hostname 漂移破坏路由可复现性）
    #[arg(long)]
    pub machine: Option<String>,
    /// 交接单注入路由键 agent：同 --machine，作用于
    /// to_agent
    #[arg(long)]
    pub agent: Option<String>,
    /// 客户端配置文件路径（缺省 ~/.lingtai/config.toml）
    #[arg(long)]
    pub config: Option<PathBuf>,
}

/// skills 子命令 payload。
#[derive(Debug, Args)]
pub struct SkillsArgs {
    /// scope（缺省不传 = 不按 scope 过滤，出行级可见范围内的全部）
    #[arg(long)]
    pub scope: Option<String>,
    /// 至多行数（缺省 200，钳制 1..200）
    #[arg(long, default_value_t = 200)]
    pub max_lines: usize,
    /// 客户端配置文件路径（缺省 ~/.lingtai/config.toml）
    #[arg(long)]
    pub config: Option<PathBuf>,
}

/// due 子命令 payload。
#[derive(Debug, Args)]
pub struct DueArgs {
    /// scope（缺省不传 = 不按 scope 过滤，出行级可见范围内的全部）
    #[arg(long)]
    pub scope: Option<String>,
    /// 到期窗口秒数（缺省不传 = 不限——已触发未 ack 的提醒全部列出；
    /// 传值则只列窗口内触发的，如 604800 = 近 7 天）
    #[arg(long)]
    pub due_window_secs: Option<u64>,
    /// 最多输出行数（缺省 200；会话启动 hook 传 30）
    #[arg(long, default_value_t = 200)]
    pub max_lines: usize,
    /// 客户端配置文件路径（缺省 ~/.lingtai/config.toml）
    #[arg(long)]
    pub config: Option<PathBuf>,
}

/// 交接单域子命令。
#[derive(Debug, Subcommand)]
pub enum HandoffCommand {
    /// 发给我的活跃交接单目录（至多 --limit 张；空结果零输出——hook 契约零噪音）
    Inbox(InboxArgs),
}

/// handoff inbox 子命令 payload。
#[derive(Debug, Args)]
pub struct InboxArgs {
    /// 路由键 machine（只列 to_machine 为空或等于本值的单；缺省不限定）
    #[arg(long)]
    pub machine: Option<String>,
    /// 路由键 agent（同 --machine，作用于 to_agent）
    #[arg(long)]
    pub agent: Option<String>,
    /// 至多列出几张（缺省 5，钳制 1..20）
    #[arg(long, default_value_t = 5)]
    pub limit: usize,
    /// 客户端配置文件路径（缺省 ~/.lingtai/config.toml）
    #[arg(long)]
    pub config: Option<PathBuf>,
}

/// embed 子命令 payload。
#[derive(Debug, Args)]
pub struct EmbedArgs {
    /// 每批嵌入的条数（--force 时是每步重嵌的条数）
    #[arg(long, default_value_t = 32)]
    pub batch: usize,
    /// 强制重嵌全库向量（换嵌入模型后用；缺省补缺向量的行、重算掉队的行）
    #[arg(long)]
    pub force: bool,
    /// --force 从指定游标续跑（上次中断时提示的游标，如 m:01… / t:01…）
    #[arg(long, requires = "force")]
    pub cursor: Option<String>,
    /// 客户端配置文件路径（缺省 ~/.lingtai/config.toml）
    #[arg(long)]
    pub config: Option<PathBuf>,
}

/// judge 判分口径：strict = 严格 0/1（自家回归护栏，
/// 缺省零漂移）；lenient = judge 输出数值 ≥0.5 计对（Mem0 公开基准
/// 口径——宽松对照臂，仅用于公开可比读数）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum JudgeForm {
    Strict,
    Lenient,
}

impl JudgeForm {
    /// 报告 `qa_judge.judge_form` 溯源值。
    pub fn report_key(self) -> &'static str {
        match self {
            Self::Strict => "strict_0_1",
            Self::Lenient => "lenient_num_0_5",
        }
    }

    pub fn lenient(self) -> bool {
        matches!(self, Self::Lenient)
    }
}

/// eval 子命令 payload（自起临时 serve，不读客户端配置）。
#[derive(Debug, Args)]
pub struct EvalArgs {
    /// 评测集：synth-zh-<查询数>（如 synth-zh-100；10..=1000；与 --dataset-file 互斥）
    #[arg(long, default_value = "synth-zh-100", conflicts_with = "dataset_file")]
    pub suite: String,
    /// 外部数据集 JSON 文件：{"memories":[{"id","title?","body","tags?"}],
    /// "queries":[{"q","gold":[id],"subset?"}]}（gold 引用 memory id；
    /// 重复 id / 悬空 gold / 坏 JSON 确定性报错；与 --suite 互斥——
    /// 同给报错，都不给走缺省 synth 套件）
    #[arg(long)]
    pub dataset_file: Option<PathBuf>,
    /// 外部数据集装载格式（auto|lingtai|locomo|longmemeval，
    /// 缺省 auto——读文件特征探测，对既有 lingtai wire 文件行为零
    /// 漂移；显式三值跳过探测直接按指定格式装载，与文件实况不符时
    /// 由转换失败路径报错带指引）；格式属 dataset-file 面语义：须与
    /// --dataset-file 同给（requires），并与 --suite 显式互斥（沿
    /// --dataset-file 的冲突关系——requires 单挂会被 clap 的冲突豁免
    /// 静默放过 --suite 组合，故双挂）
    #[arg(
        long,
        value_enum,
        default_value = "auto",
        requires = "dataset_file",
        conflicts_with = "suite"
    )]
    pub dataset_format: EvalDatasetFormat,
    /// 逗号分隔的 k 列表（recall@k 逐 k 分列）
    #[arg(long, value_delimiter = ',', default_value = "5,20")]
    pub k: Vec<usize>,
    /// 嵌入端点（OpenAI 兼容根，含 /v1；与 --embedding-model 成对给出
    /// = 混合检索态评测，缺省纯 BM25 态）
    #[arg(long)]
    pub embedding_url: Option<String>,
    /// 嵌入模型名（与 --embedding-url 成对给出）
    #[arg(long)]
    pub embedding_model: Option<String>,
    /// JSON 输出（缺省表格）
    #[arg(long)]
    pub json: bool,
    /// 数据集种子（同 seed 同数据，确定性）
    #[arg(long, default_value_t = 42)]
    pub seed: u64,
    /// 采纳注入：种子后对每个查询 gold 集前 N 条发 GET 触访问时间戳（模拟行为历史，度量 recency 旋钮用；0=关闭）
    #[arg(long, default_value_t = 0)]
    pub adopt: u32,
    /// 预热库目录（跨臂复用：目录含 eval-seed-map.json 时复用库、
    /// 跳过播种/adopt/异质化；首跑播种后写 seed-map。目录不存在先建、
    /// 跑完不删——A/B 各臂换 --embedding-*/LINGTAI_EVAL_EXTRA_TOML 复用
    /// 同一份语料库；各臂先 cp -r 副本再分别指向：共享同路径会因每次
    /// 检索命中的 touch_accessed 回写互相污染 recency 底账）
    #[arg(long)]
    pub data_dir: Option<PathBuf>,
    /// 播种/复用完成后、首查询前的 encode 收敛等待上限秒数（只对
    /// --sow pipeline 生效：轮询 dream.encode 累计扫描数至播种段数，5s 间隔；
    /// 0=不等待）
    #[arg(long, default_value_t = 0)]
    pub warmup_secs: u64,
    /// PG 评测库 DSN：eval 临时 serve 起在
    /// postgres 后端（[storage.postgres] dsn=此值，bm25 缺省 pg_search、
    /// max_pool=2）。**与 --data-dir 互斥**（sqlite 目录语义不并存）。
    /// 每次评测要求**空库**（非空即报错——多臂对比每臂独立 database，
    /// 如 lingtai_eval_arm1/arm2）；播种/打分全走 REST 后端无关。
    /// 守卫 advisory lock 按 database 互斥（同库再起一个 serve 即
    /// fail-fast）；但同实例上并行跑其他全量测试/评测实证会相撞，
    /// 评测期间该 PG 实例宜独占。
    #[arg(long, conflicts_with = "data_dir")]
    pub pg_dsn: Option<String>,
    /// LLM-as-judge QA 评测层（检索 top-5 上下文 → chat 生成 →
    /// judge 0/1 打分，报告加 qa_judge 块；需数据集 queries 带 answer
    /// 与 LINGTAI_EVAL_EXTRA_TOML 的 [llm.chat] 段；缺省关=零漂移）。
    /// qa_judge 块含 by_subset per-subset 分层（cat2 =
    /// LOCOMO temporal 类单列；无 subset 查询不进桶）——随本旗标恒出
    #[arg(long)]
    pub qa_judge: bool,
    /// judge 判分口径：缺省 strict——严格 0/1 打分是自家
    /// 回归护栏零漂移；lenient = 数值 ≥0.5 计对（Mem0 公开基准口径），
    /// 公开可比读数专用，不替代严格臂作回归口径；仅 --qa-judge 开时
    /// 生效；报告 qa_judge.judge_form 键相应取 strict_0_1 /
    /// lenient_num_0_5
    #[arg(long, default_value = "strict")]
    pub judge_form: JudgeForm,
    /// QA 上下文日期前缀：--qa-judge 的生成上下文每条检索命中前缀
    /// [YYYY-MM-DD]——取命中 occurred_at 的日期面（encode 产物 = 会话段事件
    /// 时间；缺值行回落创建时间）；键缺席 / 畸形 → 无前缀。缺省关 = 零漂移
    #[arg(long)]
    pub qa_context_date: bool,
    /// QA 上下文分层前置（A3-1 消费层分层模拟）：--qa-judge 的
    /// 生成上下文在主检索后追加两路 type 过滤检索（type=user top-3 +
    /// type=semantic top-3，同一查询文本——会话启动先读高层），按 id
    /// 去重后前置于主路 top-5 命中（总窗上限 11）；仅动 QA 生成上下文
    /// 与日期窗（合并后前 5），检索打分（r@k/MRR）不受影响；报告
    /// qa_judge 块加 bootstrap_context: true 键；仅 --qa-judge 开时
    /// 生效，缺省关 = 零漂移（零新增检索调用、报告零新键）
    #[arg(long)]
    pub qa_bootstrap_context: bool,
    /// QA 上下文实体图臂：--qa-judge 的生成上下文在 title+body（与
    /// transcript 块）之后追加 graph_hits 三元组文本（`实体 -谓词-> 实体`，
    /// 逐 personal scope 锚定取数——serve 需 `[dream.entity_graph]`
    /// enabled 且库有实体行）；臂间唯一差异 = 该块之有无；检索打分
    /// （r@k/MRR）不受影响；报告 qa_judge 块加 context_graph: true 键；
    /// 仅 --qa-judge 开时生效，缺省关 = 零漂移（零新增 REST 调用、报告
    /// 零新键）
    #[arg(long)]
    pub qa_context_graph: bool,
    /// QA 逐查询分数明细（体积面收窄，opt-in）：报告 qa_judge 块
    /// 加 per_query 数组（元素 {idx, subset, score}——idx 与源数据集
    /// queries 行对齐，事后 join 文本可做任意拆分）；LOCOMO n≈1297 时
    /// ~8k 行 pretty JSON，故仅 --qa-judge --qa-per-query 双开时出现，
    /// 缺省关 = 无 per_query 键；需与
    /// --qa-judge 同给（单独给报错——per_query 是 QA 链逐查询分数）
    #[arg(long)]
    pub qa_per_query: bool,
    /// QA 生成上下文窗口条数（口径对照臂）：缺省 5——本仓库有测量依据
    /// 的裁定（检索融合窗加宽实测负收益、弱共识挤强命中）；Mem0 官方
    /// benchmark 的 search 缺省 top_k=200（mem0_client.py 源码），本旗标
    /// 供同口径对照臂使用（如 --qa-context-top 200）；仅 --qa-judge 开
    /// 时生效，缺省 = 既有行为零漂移；只动 QA 上下文与日期窗，
    /// 检索打分（r@k/MRR）不受影响
    #[arg(long)]
    pub qa_context_top: Option<usize>,
    /// QA 干扰收益实证（k-sweep 臂）：同一
    /// 检索命中集只变进上下文条数——逐 k 值重跑 gen+judge，报告
    /// qa_judge.context_sweep 段（per-k accuracy + delta_vs_first，非单调
    /// = 干扰在场证据；供上下文打包决策供数）。逗号列表 free-form
    /// （如 --qa-context-sweep 1,3,5,10）；仅 --qa-judge 开时生效；与
    /// --qa-context-top 互斥；缺省关 = 既有行为零漂移
    #[arg(
        long,
        requires = "qa_judge",
        conflicts_with = "qa_context_top",
        value_delimiter = ','
    )]
    pub qa_context_sweep: Option<Vec<usize>>,
    /// 记忆 bisect（as-of 逐点归因）：
    /// RFC3339 逗号列表（如 --bisect 2026-11-01T00:00:00Z,2026-12-01T00:00:00Z）
    /// ——逐点以 until=ts 按发生时间（缺值回落 created_at——memory 臂播种
    /// 不带发生时间，口径不变）重跑检索打分，报告 bisect 段
    /// （per-ts MRR/recall + 相邻 delta + 噪声带标注——|Δ| < 3.2pp 记
    /// noise：本仓自有读数 +3.2pp ≈ 0.94σ，带内差异不构成归因证据）。
    /// memory 臂专用（pipeline 段播种无 as-of 语义）；缺省关零漂移
    #[arg(long, value_delimiter = ',')]
    pub bisect: Option<Vec<String>>,
    /// QA 上下文 transcript 段全文预算 tokens（AML 契约对照臂）：
    /// 缺省 16_000（16k token 尾裁），宽预算臂覆盖
    /// （AML 契约 top_k=100+117k 的段形态等价：--qa-transcript-ctx-budget
    /// 117000 --qa-context-top 40）；仅 --qa-judge 开时生效，缺省 =
    /// 既有行为零漂移；只动 QA 上下文窗，检索打分（r@k/MRR）不受影响
    #[arg(long)]
    pub qa_transcript_ctx_budget: Option<usize>,
    /// 播种形态：memory = 缺省现行（MemSeed 经 REST add 直灌
    /// 待审记忆，打分走 hits——既有行为零漂移）；pipeline = 管线化播种
    ///（eval 侧切段 → POST /api/transcripts 段直写，打分走 additive
    /// transcript_hits 的段 gold——covers[段] ∩ case.gold 非空，QA 上下
    /// 在 hits 后并入渲染 snippet）。三臂消融（T/D/H）= 本旗标 +
    /// LINGTAI_EVAL_EXTRA_TOML 差异（[search] transcript_enabled /
    /// [llm.chat]），无新旗标组；--sow pipeline 下 --adopt 与 seed-map
    /// 复用面跳过（段播种无 pending 语义）
    #[arg(long, value_enum, default_value = "memory")]
    pub sow: SowMode,
    /// encode 产出质量评测臂：金标对照 LLM-judge 四态判分 →
    /// 三读数（gold_recall/precision/empty_case_pass）。真 LLM 显式跑
    /// （读数不进 CI）；与 --suite/--dataset-file/--sow 互斥。
    #[arg(long, conflicts_with_all = &["suite", "dataset_file", "sow"])]
    pub encode_quality: bool,
    /// 金标语料路径覆盖（缺省内嵌；需 --encode-quality）。
    #[arg(long, requires = "encode_quality")]
    pub encode_gold_file: Option<std::path::PathBuf>,
    /// 建库模式：读 transcript 文本文件 → LLM 生成期望记忆草标 JSON 到
    /// stdout（人工检查修正后并入 encode_gold.json——一次性建库工具）。
    /// 与全部评测旗标互斥。
    #[arg(long, conflicts_with_all = &["encode_quality", "suite", "dataset_file", "sow"])]
    pub draft_gold: Option<std::path::PathBuf>,
    /// 裁决回放臂：conflicts 已裁决
    /// on_write_suspect 双侧样本回放 cross_check 判定 → 粗/细一致率 +
    /// 时间分层 + 分歧清单（prompt 改版判例遵循率回归门）。语料运行时
    /// 构建（滚动补充）；真 LLM 显式跑——LINGTAI_EVAL_EXTRA_TOML 带
    /// chat 端点 + [storage] 指目标库（建议生产库副本；内容送 LLM 前
    /// 默认脱敏）；与全部评测旗标互斥。
    #[arg(
        long,
        conflicts_with_all = &["suite", "dataset_file", "sow", "encode_quality", "draft_gold"]
    )]
    pub adjudicate_replay: bool,
    /// 粗级一致率门限（矛盾 vs 无矛盾；低于 → 非零退出）。
    #[arg(long, requires = "adjudicate_replay", default_value_t = 0.8)]
    pub replay_floor: f64,
    /// 最小样本量（不足 → 行为门降级为报告：exit 0 + WARN）。
    #[arg(long, requires = "adjudicate_replay", default_value_t = 20)]
    pub replay_min: usize,
}

#[derive(Debug, clap::ValueEnum, Clone)]
pub enum LogLevel {
    Error,
    Warn,
    Info,
    Debug,
    Trace,
}

/// generate 子命令的生成目标（flag 值是对外契约，见 commands/generate.rs）。
#[derive(Debug, clap::ValueEnum, Clone)]
pub enum GenerateTarget {
    /// 单文件 AGENTS.md（规则/流程两分节）
    #[value(name = "agents-md")]
    AgentsMd,
    /// 单文件 CLAUDE.md（与 agents-md 同构，Claude Code 天然
    /// 装载；仅缺省输出文件名不同）
    #[value(name = "claude-md")]
    ClaudeMd,
}

/// install/uninstall 的目标客户端（flag 值是对外契约）。
#[derive(Debug, clap::ValueEnum, Clone)]
pub enum InstallTarget {
    /// Claude Code 全套：MCP + hooks 三脚本 + 记忆规范
    #[value(name = "claude-code")]
    ClaudeCode,
    /// Codex：MCP（~/.codex/config.toml [mcp_servers.lingtai]）
    #[value(name = "codex")]
    Codex,
    /// Cursor：MCP（~/.cursor/mcp.json）
    #[value(name = "cursor")]
    Cursor,
    /// Gemini CLI：MCP（~/.gemini/settings.json 的 mcpServers.lingtai）
    #[value(name = "gemini-cli")]
    GeminiCli,
    /// OpenCode：MCP（~/.config/opencode/opencode.json 的 mcp.lingtai）
    #[value(name = "opencode")]
    Opencode,
}

/// eval 的外部数据集装载格式（`--dataset-format`）：auto = 读文件
/// 特征探测（缺省）；三确定值跳过探测直接装载。Auto 无库侧对应（探测
/// 产物才是格式本态）——[`From`] 只覆盖三确定值，调用点先判 Auto 走
/// 探测分支再转换（见 commands/eval.rs 的 [`load_external_dataset`]）。
#[derive(Debug, clap::ValueEnum, Clone, Copy, PartialEq, Eq)]
pub enum EvalDatasetFormat {
    /// 自动探测：lingtai=顶键 memories / locomo=顶键 samples 或样本数组 /
    /// longmemeval=数组含 question_type|question_id
    #[value(name = "auto")]
    Auto,
    /// 既有 lingtai wire schema（{"memories":[…],"queries":[…]}）
    #[value(name = "lingtai")]
    Lingtai,
    /// snap-research locomo10.json（顶层数组或 {"samples":[…]} 包装）
    #[value(name = "locomo")]
    Locomo,
    /// HF xiaowu0162/longmemeval-cleaned（顶层实例数组）
    #[value(name = "longmemeval")]
    LongMemEval,
}

impl From<EvalDatasetFormat> for crate::cli::commands::eval_datasets::DatasetFormat {
    /// 三确定值 → 库侧装载格式；Auto 无对应（探测是过程不是本态）——
    /// 到达即调用方契约违反（调用点须先判 Auto），显式 panic 带指引
    /// 而非静默映射任一格式。
    fn from(f: EvalDatasetFormat) -> Self {
        match f {
            EvalDatasetFormat::Lingtai => Self::Lingtai,
            EvalDatasetFormat::Locomo => Self::Locomo,
            EvalDatasetFormat::LongMemEval => Self::LongMemEval,
            EvalDatasetFormat::Auto => {
                unreachable!(
                    "Auto 在调用点先判探测分支（load_external_dataset），不应进入 From 转换"
                )
            }
        }
    }
}

/// eval 的播种形态（`--sow`）：flag 值是对外契约（memory/pipeline），
/// 消费语义见 docs/testing.md §1.1 与 [`crate::cli::commands::eval::pipeline_seed`]。
#[derive(Debug, clap::ValueEnum, Clone, Copy, PartialEq, Eq)]
pub enum SowMode {
    /// 缺省现行：MemSeed 经 REST add 直灌（scope 四槽轮转 + adopt/异质化
    /// /seed-map 复用面），打分走 memory hits
    #[value(name = "memory")]
    Memory,
    /// 管线化播种：切段 → POST /api/transcripts 段直写，打分走
    /// transcript_hits 段 gold（covers 相交）
    #[value(name = "pipeline")]
    Pipeline,
}

impl From<LogLevel> for tracing::Level {
    fn from(level: LogLevel) -> Self {
        match level {
            LogLevel::Error => tracing::Level::ERROR,
            LogLevel::Warn => tracing::Level::WARN,
            LogLevel::Info => tracing::Level::INFO,
            LogLevel::Debug => tracing::Level::DEBUG,
            LogLevel::Trace => tracing::Level::TRACE,
        }
    }
}

#[cfg(test)]
#[path = "args_tests.rs"]
mod tests;
