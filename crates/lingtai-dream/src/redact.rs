//! dream 敏感信息过滤（spec §12.7-2）：共享正则脱敏库。
//!
//! [`redact_text`] 以固定规则族对文本做逐规则替换：命中片段替换为
//! `[REDACTED:<类>]` 标记，返回 `(脱敏后文本, 命中计数)`。规则族覆盖
//! （brief 指定全模式 + 扩族四模式，spec §12.8-2）：api key 前缀族 /
//! AKIA / Google AIza / ghp_ / glpat- / xoxb- 与 xoxe- / JWT / Bearer /
//! password 赋值 / 带凭证连接串 / 无 scheme 凭据对 user:pass@host /
//! 私钥块（完整 + 截断半截）。
//!
//! 消费方（lingtai-dream 五级 LLM 管道）：
//! - **输入侧**：transcript content / 记忆 title+body 送 LLM 前脱敏
//!   （顺带保护 LLM 服务日志）；顺序上**先脱敏后截断**（preflight A1：
//!   脱敏标记不吃 24k 窗口预算——先截断后脱敏会让替换标记占用窗口，
//!   实际可见内容失真）；
//! - **产出侧**：LLM 产出的 memory body 入库前再过一遍（双重过滤——
//!   截断边界半截 token、LLM 自行补全/复读的凭据由第二道网兜住）。
//!
//! decay 级纯规则无 LLM，不接。
//!
//! 关态（`[dream] redact = false`）由调用方短路（直通不过滤）；本模块
//! 无配置。标记文本自守恒：`[REDACTED:<类>]` 不再被任何规则命中
//! （幂等——重复脱敏零计数）。

use std::sync::OnceLock;

use regex::Regex;

/// (pattern, 类名) 规则族；应用顺序即数组序（先整体块后零散 token，
/// 前序替换产物不会再被后序规则命中——标记文本与各模式不交）。
const RULES: &[(&str, &str)] = &[
    // 私钥块（PEM 整块，多行非贪婪；先于其余规则整体吃掉）
    (
        r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z0-9 ]*PRIVATE KEY-----",
        "private_key",
    ),
    // 截断私钥块（扩族）：BEGIN 在场、END 缺席（日志/窗口截断的半截
    // 私钥）。完整块已被上一条整体吃掉，能到此的 BEGIN 必是截断残留：
    // 头行 + 后续整行 base64（行长 1..=4096，R1 放宽——旧下限 20/尾行
    // 上限 76 会让超长尾行残留泄露、多条短体行提前停）+ 尾行半截
    // base64（至多 4096），遇非 base64 行即停——块后正文不误吃。仅有
    // 头行（体全没了）同样命中。行长上限 4096 = 防灾难回溯的守卫值，
    // 覆盖任意现实 PEM 行长（规范体行 64 字符）。
    (
        r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----[ \t]*(?:\r?\n(?:[A-Za-z0-9+/=]{1,4096}[ \t]*\r?\n)*[A-Za-z0-9+/=]{0,4096})?",
        "private_key",
    ),
    // 带凭证连接串：scheme://user:pass@host...（凭据对在 authority 位）
    (
        r#"(?i)\b[a-z][a-z0-9+.\-]{1,20}://[^\s/:@"']+:[^\s/@"']+@[^\s"'>]+"#,
        "conn_string",
    ),
    // 无 scheme 凭据对（扩族）：user:pass@host 直连串写法（无 // 前缀
    // 形态；scheme 形态已被上一条吃掉）。host 须至少一个点（IP/域名），
    // 裸词 host 的「12:30@noon」类时间样放过；端口并入替换。已知保守
    // 边界（R1 声明）：mailto: 等单冒号 URI 与 C:\Users\foo@bar.com 类
    // Windows 路径会被当作 user 位置误吃（过度脱敏方向）；IPv6 方括号
    // 字面量主机（root:secret@[::1]）不命中（漏检方向）——见 README
    // 「已知漏检面」。
    (
        r#"(?i)\b[a-z0-9][a-z0-9._+\-]{0,30}:[^\s/:@"'>\]\[]+@[a-z0-9][a-z0-9\-]*(?:\.[a-z0-9\-]+)+(?::\d{1,5})?"#,
        "cred_pair",
    ),
    // Bearer 凭据（Authorization 头形态，整段替换）
    (r"(?i)\bbearer[ \t]+[A-Za-z0-9._~+/=\-]{16,}", "bearer"),
    // JWT（三段 base64url，头段以 eyJ 起始——{" 的 base64 编码前缀）
    (
        r"eyJ[A-Za-z0-9_\-]{4,}\.[A-Za-z0-9_\-]{4,}\.[A-Za-z0-9_\-]{8,}={0,2}",
        "jwt",
    ),
    // api key 前缀族（OpenAI/Anthropic 等以 sk- 起头的长随机串）
    (r"\bsk-[A-Za-z0-9_\-]{16,}", "api_key"),
    // Google API key（扩族）：AIza + 恰 35 位
    (r"\bAIza[0-9A-Za-z_\-]{35}", "google_key"),
    // AWS Access Key ID（AKIA + 16 位大写字母数字）
    (r"\bAKIA[0-9A-Z]{16}", "aws_key"),
    // GitHub token（ghp_/gho_/ghu_/ghs_/ghr_ 与细粒度 github_pat_）
    (r"\bgh[pousr]_[A-Za-z0-9]{20,}\b", "github_token"),
    (r"\bgithub_pat_[A-Za-z0-9_]{20,}", "github_token"),
    // GitLab token
    (r"\bglpat-[A-Za-z0-9_\-]{16,}", "gitlab_token"),
    // Slack token（xoxb-/xoxa-/xoxp-/xoxs-/xoxr- 及 xoxe- refresh 族，扩族）
    (r"\bxox[abprse]-[A-Za-z0-9\-]{10,}", "slack_token"),
    // password 赋值（password/passwd/pwd + 可选引号 + 分隔 + 值；整段替换，
    // 值吃到空白/常见收尾符，`[`/`]` 排除保证标记文本不被再命中——幂等）
    (
        r#"(?i)(password|passwd|pwd)[ \t]*["']?[ \t]*[:=][ \t]*["']?[^\s,;"'}\]\[]+"#,
        "password",
    ),
];

struct Rule {
    re: Regex,
    class: &'static str,
}

fn rules() -> &'static Vec<Rule> {
    static RULES_BUILT: OnceLock<Vec<Rule>> = OnceLock::new();
    RULES_BUILT.get_or_init(|| {
        RULES
            .iter()
            .map(|(p, class)| Rule {
                re: Regex::new(p).unwrap_or_else(|e| panic!("redact rule `{class}`: {e}")),
                class,
            })
            .collect()
    })
}

/// 替换标记模板（b27/M106c 自解释化）：`[REDACTED:<类>（此处原为敏感
/// 信息，已由系统脱敏移除）]`——M106/M106b 实验链（SDD 账本）实证
/// encode 模型对裸标记密集段会放弃整段（[]）；标记文本自带解释
/// （数据自说明，指令贴数据）是三件套救活形态的必要成分（D 组 3/3
/// vs 单路 0/3）。文案为通用版（不特化凭据类名）。注意：改格式须
/// 同步扫荡全部断言与 [`ENCODE_REDACT_NOTE`] 文案。
pub fn redacted_marker(class: &str) -> String {
    format!("[REDACTED:{class}（此处原为敏感信息，已由系统脱敏移除）]")
}

/// 对文本做全模式脱敏：逐规则替换命中片段为 [`redacted_marker`]，返回
/// （脱敏后文本, 总命中数）。无命中时原样返回（计数 0）。
pub fn redact_text(input: &str) -> (String, usize) {
    let mut out = input.to_string();
    let mut total = 0usize;
    for rule in rules() {
        let hits = rule.re.find_iter(&out).count();
        if hits > 0 {
            out = rule
                .re
                .replace_all(&out, redacted_marker(rule.class))
                .into_owned();
            total += hits;
        }
    }
    (out, total)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 标记单点（跟随 [`redacted_marker`] 模板——断言不逐字抄格式）。
    fn m(class: &str) -> String {
        redacted_marker(class)
    }

    /// 每模式正例：命中即替换为对应标记、计数正确（测试矩阵 brief 指定）。
    #[test]
    fn matrix_positive_hits_and_counts() {
        let cases: &[(&str, &str, &str)] = &[
            // (类标记, 样本文本, 样本中命中的敏感片段)
            (
                "private_key",
                "-----BEGIN RSA PRIVATE KEY-----\nMIIEow...\nmore\n-----END RSA PRIVATE KEY-----",
                "-----BEGIN",
            ),
            (
                "private_key",
                "-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----",
                "-----BEGIN",
            ),
            // 截断 PEM 块（M12 扩族）：BEGIN 在场、END 缺席（日志/窗口截断
            // 的半截私钥）——头行 + 后续 base64 行一并吃掉，尾部正文保留
            (
                "private_key",
                "-----BEGIN EC PRIVATE KEY-----\nMHQCAQEEIIoVY1wGJ3ZLh2\n后续正文不吃了",
                "-----BEGIN",
            ),
            (
                "conn_string",
                "dsn: postgres://lingtai:lingtai@127.0.0.1:15436/lingtai_test",
                "postgres://",
            ),
            (
                "conn_string",
                "redis://default:secret@redis.internal:6379/0",
                "redis://",
            ),
            // 无 scheme 凭据对（M12 扩族）：user:pass@host 形态（无 // 前缀）
            (
                "cred_pair",
                "直连串写法 lingtai:lingtai@127.0.0.1:5432 别外传",
                "lingtai:lingtai",
            ),
            (
                "cred_pair",
                "admin:S3cr3t!@db.prod.internal 已废弃",
                "db.prod.internal",
            ),
            (
                "bearer",
                "Authorization: Bearer ya29.a0AfH6SMBg1234567890abcdef",
                "Bearer",
            ),
            (
                "jwt",
                "token: eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dBjftJeZ4CVPmB92K27uhbUJU1p1r_wW1gFWFOEjXk",
                "eyJ",
            ),
            (
                "api_key",
                "export OPENAI_API_KEY=sk-proj4bcd1234bcd1234abcd",
                "sk-",
            ),
            // Google API key（M12 扩族）：AIza + 恰 35 位
            (
                "google_key",
                "key = AIzaSyA1bC2dE3fG4hI5jK6lM7nO8pQ9rStUvWx",
                "AIza",
            ),
            (
                "aws_key",
                "aws_access_key_id = AKIAIOSFODNN7EXAMPLE",
                "AKIA",
            ),
            (
                "github_token",
                "ghp_16C7e42F292c6912E7710c838347Ae178B4a",
                "ghp_",
            ),
            (
                "github_token",
                "github_pat_11AAAAAAA0abcdefghijklmnop",
                "github_pat_",
            ),
            ("gitlab_token", "glpat-AbCdEfGhIjKlMnOpQrSt", "glpat-"),
            (
                "slack_token",
                "xoxb-123456789012-1234567890123-abcdefghijklmnopqrstuvwx",
                "xoxb-",
            ),
            // Slack xoxe-（M12 扩族，refresh token 前缀）
            (
                "slack_token",
                "xoxe-2799928745122-2799928745141-3298923824576-4de8b1b0e2cb5e446a4c",
                "xoxe-",
            ),
            ("password", "db_password= hunter2", "hunter2"), // 前缀形态键名保留 db_
            ("password", "\"passwd\": \"p@ssw0rd!\"", "passwd"),
            ("password", "PWD=topsecret123", "PWD"),
        ];
        for (class, sample, anchor) in cases {
            let (out, n) = redact_text(sample);
            assert_eq!(n, 1, "「{sample}」应恰命中 1 次（{class}）");
            assert!(
                out.contains(&m(class)),
                "「{sample}」→「{out}」应含 [{class}] 标记"
            );
            assert!(!out.contains(anchor), "「{out}」不得残留敏感原文锚点");
        }
    }

    /// password 赋值正例的补充：值取到空白为止（多词只吃首词——保守够用，
    /// 整段含键名一并替换，与 token 族规则同语义）。
    #[test]
    fn password_assignment_stops_at_whitespace() {
        let (out, n) = redact_text("password: hunter2 said the admin");
        assert_eq!(n, 1);
        assert_eq!(out, format!("{} said the admin", m("password")));
        // 前缀形态（db_password= 等）与 JSON 引号形态同样命中
        let (out, _) = redact_text("db_password= hunter2");
        assert_eq!(out, format!("db_{}", m("password")));
        let (out, _) = redact_text(r#"{"passwd": "p@ssw0rd!"}"#);
        assert_eq!(out, format!("{{\"{}\"}}", m("password")));
    }

    /// 每模式负例：无害文本零命中（计数 0、原样直通）。
    #[test]
    fn matrix_negative_no_hits() {
        let clean = [
            "统一使用 pnpm 安装依赖，禁止混用 npm。",
            "sk-短串不命中",                       // 长度不足 16
            "AKIA太短",                            // 16 位不足
            "see https://example.com/docs 无凭据", // URL 无 user:pass@
            "the bearer of good news",             // bearer 后无凭据串
            "skiing in the alps",                  // sk- 前缀族不出现在词中
            "password 字段见上文",                 // password 后无 := 赋值
            "team:eng scope 与 personal:hjx",
            "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----", // 证书非私钥
            // M12 扩族负例
            "邮箱 hjx@example.com 不是凭据对", // email 无冒号分隔的 user:pass
            "AIza尾巴不足 35 位不命中",        // 长度不足
            "xoxe-短串不命中",                 // 长度不足 10
            "-----BEGIN PUBLIC KEY-----\nAAAA\n", // 公钥非私钥
        ];
        for s in clean {
            let (out, n) = redact_text(s);
            assert_eq!(n, 0, "「{s}」不应命中");
            assert_eq!(out, s, "无命中必须原样返回");
        }
    }

    /// 截断 PEM 块（M12 扩族）边界：完整块先被整块规则吃掉（类与截断块
    /// 同为 private_key，不双计）；仅有头行（体被完全截掉）也命中；尾行
    /// 半截 base64 一并吃掉、块后的正常正文保留；两块相连（先完整后
    /// 截断）各归各的路。
    #[test]
    fn truncated_pem_block_edges() {
        // 仅头行（体全没了）
        let (out, n) = redact_text("残留 -----BEGIN PRIVATE KEY-----");
        assert_eq!(n, 1);
        assert_eq!(out, format!("残留 {}", m("private_key")));

        // 尾行半截 base64（<20 字符）也吃；正文「被截断」保留
        let (out, n) = redact_text(
            "-----BEGIN EC PRIVATE KEY-----\nMHQCAQEEIIoVY1wGJ3ZLh2\nMHQCAQEEI\n后半正文还在",
        );
        assert_eq!(n, 1);
        assert!(out.contains(&m("private_key")));
        assert!(out.contains("后半正文还在"), "块后正文不误吃：{out}");
        assert!(!out.contains("MHQCAQEEIIoVY1wGJ3ZLh2"));

        // 完整块只命中整块规则一次（截断规则不重复计）
        let (out, n) = redact_text(
            "-----BEGIN PRIVATE KEY-----\nMIIEowIJKOZyz\nmore\n-----END PRIVATE KEY-----",
        );
        assert_eq!(n, 1, "完整块整块一次，截断规则不得再计");
        assert_eq!(out, m("private_key"));

        // 先完整后截断：各一次、共两次
        let (out, n) = redact_text(
            "-----BEGIN PRIVATE KEY-----\nMIIEow\n-----END PRIVATE KEY-----\n\
             -----BEGIN RSA PRIVATE KEY-----\nAAAAABBBBBCCCCCDDDDDEEEEE\n没了",
        );
        assert_eq!(n, 2, "完整块 + 截断块各一次：{out}");
        assert_eq!(out.matches(m("private_key").as_str()).count(), 2);
        assert!(!out.contains("AAAAABBBBB"));
    }

    /// 截断 PEM 行长上限（R1 修复回归）：尾行/体行的长度上限不得造成
    /// 残留泄露——首版整行 ≥20、尾行 ≤76 的双上限让超长尾行（如日志
    /// 拼行后 100+ 字符）只吃到 76 字符、余下泄露（评审探针：100 字符
    /// 尾行残留 24 字符）；多条 <20 字符的短体行也会让匹配提前停在首条
    /// 短行。放宽到 {1,4096}（防灾难回溯的前提下覆盖任意现实行长）后：
    /// 任意长度尾行全量脱敏、连续短体行全量吃掉、非 base64 行仍是停点。
    #[test]
    fn truncated_pem_long_and_short_body_lines_fully_redacted() {
        // 100 字符超长尾行（无换行直达文末）：整行全量消失，零残留
        // （探针取 40 字符连续段——标记文本本身含字母 A，不能按单字符查）
        let tail100 = "A".repeat(100);
        let (out, n) = redact_text(&format!(
            "-----BEGIN PRIVATE KEY-----\nMIIEvQIBADANBgkqhkiG9w0BA\n{tail100}"
        ));
        assert_eq!(n, 1, "{out}");
        assert!(
            !out.contains(&tail100[..40]),
            "超长尾行不得残留长段 base64：{out}"
        );
        assert_eq!(out, m("private_key"));

        // 2000 字符尾行（量级远超旧上限 76、仍在 4096 守卫内）：同零残留
        let tail2000 = "Q".repeat(2000);
        let (out, n) = redact_text(&format!("-----BEGIN EC PRIVATE KEY-----\n{tail2000}"));
        assert_eq!(n, 1);
        assert!(!out.contains('Q'), "2000 字符尾行全量脱敏：{out}");
        assert_eq!(out, m("private_key"));

        // 多条 <20 字符的连续短体行：全量吃掉（旧下限 20 会让匹配停在
        // 首条短行），尾行半截 ASCII 一并作 tail 吃掉，其后正文保留
        let (out, n) = redact_text("-----BEGIN PRIVATE KEY-----\nAB\nCD\nEFG\n正文从这里继续");
        assert_eq!(n, 1, "{out}");
        assert_eq!(out, format!("{}正文从这里继续", m("private_key")));

        // 非 base64 行仍是停点：短体行后跟中文行，中文行不误吃
        let (out, _) = redact_text("-----BEGIN PRIVATE KEY-----\nAB\n中文短行不是密钥");
        assert_eq!(out, format!("{}中文短行不是密钥", m("private_key")));
    }

    /// 无 scheme 凭据对（M12 扩族）边界：端口并入替换；时间样「12:30@」
    /// 类 host 无点不命中；scheme 形态（://）由 conn_string 规则先行整段
    /// 吃掉（cred_pair 不重复计）；纯 email 无冒号不命中。
    #[test]
    fn cred_pair_schemeless_edges() {
        // 端口并入（host:port 整段消失）
        let (out, n) = redact_text("root:toor@10.0.0.8:5432 直连");
        assert_eq!(n, 1);
        assert_eq!(out, format!("{} 直连", m("cred_pair")));

        // host 无点（裸词）不命中——时间/比例等「数字:数字@词」形态放过
        let (out, n) = redact_text("时刻 12:30@noon 记下");
        assert_eq!(n, 0);
        assert_eq!(out, "时刻 12:30@noon 记下");

        // scheme 形态整段归 conn_string（单次命中、类正确；路径随整段
        // 一并吃掉——既有行为，cred_pair 不重复计）
        let (out, n) = redact_text("postgres://lingtai:lingtai@127.0.0.1:15436/db");
        assert_eq!(n, 1, "scheme 形态只计 conn_string 一次：{out}");
        assert_eq!(out, m("conn_string"));

        // 纯 email（无 user:pass 冒号对）不命中
        let (_, n) = redact_text("联系 hjx@example.com 即可");
        assert_eq!(n, 0);

        // R1 文档批（README 已知漏检面锚定）：IPv6 userinfo 形态不命中
        // （host 类不接受方括号字面量——漏检方向，已声明）
        let v6 = "root:secret@[::1]:5432 直连";
        let (out, n) = redact_text(v6);
        assert_eq!(n, 0, "IPv6 userinfo 属已声明漏检面");
        assert_eq!(out, v6);

        // Windows 路径形态被误吃（user=C、pass=\Users\foo、host=bar.com
        // ——过脱敏方向，与 mailto 同族，已声明）
        let (out, n) = redact_text("路径 C:\\Users\\foo@bar.com 备忘");
        assert_eq!(n, 1, "Windows 路径属已声明保守误吃面");
        assert_eq!(out, format!("路径 {} 备忘", m("cred_pair")));
    }

    /// 多命中计数与全替换：一段文本多个不同类凭据全部替换、计数=总和。
    #[test]
    fn multiple_hits_counted_and_all_replaced() {
        let sample = "api_key=sk-abcdefghijklmnop1234 token=ghp_16C7e42F292c6912E7710c838347Ae178B4a \
                      and password=supersecret";
        let (out, n) = redact_text(sample);
        assert_eq!(n, 3, "三类各一次");
        assert!(out.contains(&m("api_key")));
        assert!(out.contains(&m("github_token")));
        assert!(out.contains(&m("password")));
        assert!(!out.contains("sk-abcdefghijklmnop1234"));
        assert!(!out.contains("ghp_16C7"));
        assert!(!out.contains("supersecret"));
    }

    /// 幂等：已脱敏文本再过一遍零命中（标记文本与规则族不交）。
    #[test]
    fn idempotent_on_redacted_markers() {
        let (once, n1) = redact_text("postgres://u:p@h/db 和 AKIAIOSFODNN7EXAMPLE");
        assert_eq!(n1, 2);
        let (twice, n2) = redact_text(&once);
        assert_eq!(n2, 0, "标记文本不得再次命中");
        assert_eq!(twice, once);
    }

    /// 空串与纯文本直通。
    #[test]
    fn empty_and_plain_passthrough() {
        assert_eq!(redact_text(""), (String::new(), 0));
        let (out, n) = redact_text("普通正文，没有任何凭据。");
        assert_eq!(n, 0);
        assert_eq!(out, "普通正文，没有任何凭据。");
    }

    /// 先脱敏后截断的窗口语义（preflight A1）：30k 字符含凭据的 content，
    /// 脱敏后截到 24k——24k 窗口内不含凭据原文（若先截断后脱敏，凭据可能
    /// 恰在窗口内被替换、标记占用窗口；先脱敏则窗口内纯是干净内容）。
    #[test]
    fn redact_before_truncate_keeps_window_clean() {
        let secret = "sk-abcdefghijklmnop1234 ";
        let content = format!("{}{}", secret.repeat(1200), "尾部填充文字内容");
        let (red, n) = redact_text(&content);
        assert!(n > 0);
        // 24k chars 截断（按字符边界，同 encode::truncate_chars 语义）
        let truncated: String = red.chars().take(24_000).collect();
        assert!(
            !truncated.contains("sk-abcdefghijklmnop1234"),
            "截断窗口内不得残留凭据原文"
        );
        assert!(truncated.contains(&m("api_key")));
    }
}
