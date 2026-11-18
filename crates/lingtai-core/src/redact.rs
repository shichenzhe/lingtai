//! dream 敏感信息过滤（M11，spec §12.7-2）：共享正则脱敏库。
//!
//! [`redact_text`] 以固定规则族对文本做逐规则替换：命中片段替换为
//! `[REDACTED:<类>]` 标记，返回 `(脱敏后文本, 命中计数)`。规则族覆盖
//! （brief 指定全模式）：api key 前缀族 / AKIA / ghp_ / glpat- / xoxb- /
//! JWT / Bearer / password 赋值 / 带凭证连接串 / 私钥块。
//!
//! 消费方（lingtai-dream 四级 LLM 管道，R-M11-1）：
//! - **输入侧**：transcript content / 记忆 title+body 送 LLM 前脱敏
//!   （顺带保护 LLM 服务日志）；顺序上**先脱敏后截断**（preflight A1：
//!   脱敏标记不吃 24k 窗口预算——先截断后脱敏会让替换标记占用窗口，
//!   实际可见内容失真）；
//! - **产出侧**：LLM 产出的 memory body 入库前再过一遍（双重过滤——
//!   截断边界半截 token、LLM 自行补全/复读的凭据由第二道网兜住）。
//!
//! decay 级纯规则无 LLM，不接（R-M11-1）。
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
    // 带凭证连接串：scheme://user:pass@host...（凭据对在 authority 位）
    (
        r#"(?i)\b[a-z][a-z0-9+.\-]{1,20}://[^\s/:@"']+:[^\s/@"']+@[^\s"'>]+"#,
        "conn_string",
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
    // AWS Access Key ID（AKIA + 16 位大写字母数字）
    (r"\bAKIA[0-9A-Z]{16}", "aws_key"),
    // GitHub token（ghp_/gho_/ghu_/ghs_/ghr_ 与细粒度 github_pat_）
    (r"\bgh[pousr]_[A-Za-z0-9]{20,}\b", "github_token"),
    (r"\bgithub_pat_[A-Za-z0-9_]{20,}", "github_token"),
    // GitLab token
    (r"\bglpat-[A-Za-z0-9_\-]{16,}", "gitlab_token"),
    // Slack token（xoxb-/xoxa-/xoxp-/xoxs-/xoxr-）
    (r"\bxox[abprs]-[A-Za-z0-9\-]{10,}", "slack_token"),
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

/// 对文本做全模式脱敏：逐规则替换命中片段为 `[REDACTED:<类>]`，返回
/// （脱敏后文本, 总命中数）。无命中时原样返回（计数 0）。
pub fn redact_text(input: &str) -> (String, usize) {
    let mut out = input.to_string();
    let mut total = 0usize;
    for rule in rules() {
        let hits = rule.re.find_iter(&out).count();
        if hits > 0 {
            out = rule
                .re
                .replace_all(&out, format!("[REDACTED:{}]", rule.class))
                .into_owned();
            total += hits;
        }
    }
    (out, total)
}

#[cfg(test)]
mod tests {
    use super::*;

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
            (
                "conn_string",
                "dsn: postgres://lingtai:lingtai@127.0.0.1:15432/lingtai_test",
                "postgres://",
            ),
            (
                "conn_string",
                "redis://default:secret@redis.internal:6379/0",
                "redis://",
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
            ("password", "db_password= hunter2", "hunter2"), // 前缀形态键名保留 db_
            ("password", "\"passwd\": \"p@ssw0rd!\"", "passwd"),
            ("password", "PWD=topsecret123", "PWD"),
        ];
        for (class, sample, anchor) in cases {
            let (out, n) = redact_text(sample);
            assert_eq!(n, 1, "「{sample}」应恰命中 1 次（{class}）");
            assert!(
                out.contains(&format!("[REDACTED:{class}]")),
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
        assert_eq!(out, "[REDACTED:password] said the admin");
        // 前缀形态（db_password= 等）与 JSON 引号形态同样命中
        let (out, _) = redact_text("db_password= hunter2");
        assert_eq!(out, "db_[REDACTED:password]");
        let (out, _) = redact_text(r#"{"passwd": "p@ssw0rd!"}"#);
        assert_eq!(out, r#"{"[REDACTED:password]"}"#);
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
        ];
        for s in clean {
            let (out, n) = redact_text(s);
            assert_eq!(n, 0, "「{s}」不应命中");
            assert_eq!(out, s, "无命中必须原样返回");
        }
    }

    /// 多命中计数与全替换：一段文本多个不同类凭据全部替换、计数=总和。
    #[test]
    fn multiple_hits_counted_and_all_replaced() {
        let sample = "api_key=sk-abcdefghijklmnop1234 token=ghp_16C7e42F292c6912E7710c838347Ae178B4a \
                      and password=supersecret";
        let (out, n) = redact_text(sample);
        assert_eq!(n, 3, "三类各一次");
        assert!(out.contains("[REDACTED:api_key]"));
        assert!(out.contains("[REDACTED:github_token]"));
        assert!(out.contains("[REDACTED:password]"));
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
        assert!(truncated.contains("[REDACTED:api_key]"));
    }
}
