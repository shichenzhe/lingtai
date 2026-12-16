//! CLI 输出双语：`--lang` flag → `LT_LANG` env → 缺省 zh。
//!
//! **缺省语言的事实修正（相对 spec §1 现状表）**：spec 记 CLI 现状为
//! 「纯英文」，实测 CLI 用户可见 prose 以中文为主（doctor 表头/鉴权行、
//! generate/install/session-ingest/memory-import 各提示行；eval stderr 进度行为英文）。
//! 按零漂移铁则（缺省输出与现状逐字节一致 + 既有测试不改照绿），
//! **zh = 现状文案逐字、en = 新英译、缺省 zh**——与 serve 侧同向
//! （serve：zh = 现状；差异仅在 CLI en 表是新译）。eval 侧英文 stderr
//! 进度/诊断行（纯函数测试锁格式）与 RUST_LOG 日志同 register，不键化。
//!
//! CLI 是进程级单语言 → `init_lang` 一次解析 + `rust_i18n::set_locale`
//! 全局态；但 [`ct`] 仍显式传 locale（经 [`cli_lang`] 的 OnceLock，未
//! init 时回落缺省 zh）——进程内单测直呼命令函数不依赖 init 顺序。
//!
//! [`ctf`] 动态插值：`%{name}` 占位、vars 手动替换（rust-i18n `t!` 具名
//! 参数需编译期字面量）。每键双字段守卫在底部。

use lingtai_types::i18n::Lang;

rust_i18n::i18n!("locales", fallback = "zh");

static LANG: std::sync::OnceLock<Lang> = std::sync::OnceLock::new();

/// main 入口解析一次（--lang 优先于 LT_LANG；clap 解析后、分发子命令前
/// 调用）。返回解析结果；`from_prefix` 归一——`zh-CN`/`ZH` 等区域/大小写
/// 变体直接命中，未知值静默回落缺省 zh（不报错）。
pub fn init_lang(flag: Option<String>) -> Lang {
    let l = flag
        .and_then(|f| Lang::from_prefix(&f))
        .or_else(|| {
            std::env::var("LT_LANG")
                .ok()
                .and_then(|v| Lang::from_prefix(&v))
        })
        .unwrap_or(Lang::Zh);
    rust_i18n::set_locale(l.as_str());
    let _ = LANG.set(l);
    l
}

/// 当前语言（未 init 的进程内路径——如单测直呼命令函数——回落缺省 zh，
/// 与现状输出一致；不写 OnceLock，避免测试并行污染）。
pub fn cli_lang() -> Lang {
    LANG.get().copied().unwrap_or(Lang::Zh)
}

/// CLI 文案查译：miss → zh 回落（i18n! 的 fallback）→ 键本身（不 panic）。
pub fn ct(key: &str) -> String {
    rust_i18n::t!(key, locale = cli_lang().as_str()).to_string()
}

/// 带动态插值的查译：`%{name}` 占位、vars 手动替换（未提供的占位符
/// 保持字面原样）。
pub fn ctf(key: &str, vars: &[(&str, &str)]) -> String {
    let mut s = ct(key);
    for (k, v) in vars {
        s = s.replace(&format!("%{{{k}}}"), v);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    /// M97-R1 修正版：单测试内串行断言 `init_lang` 返回值（返回值不依赖
    /// OnceLock 状态，每次走解析逻辑；OnceLock 二次 set 失败无害——首调
    /// 已定 zh，与缺省一致，不污染并行测试）。缺省断言 Zh 为现状事实修正
    /// （见模块头注释：CLI 现状 prose 中文为主，零漂移 → 缺省 zh）。
    #[test]
    fn cli_lang_env_and_default() {
        unsafe { std::env::remove_var("LT_LANG") };
        assert_eq!(init_lang(None), Lang::Zh); // 缺省 zh（= 现状零漂移）
        unsafe { std::env::set_var("LT_LANG", "zh") };
        assert_eq!(init_lang(Some("en".into())), Lang::En); // flag 优先于 env
        assert_eq!(init_lang(None), Lang::Zh);
        unsafe { std::env::set_var("LT_LANG", "en") };
        assert_eq!(init_lang(None), Lang::En);
        unsafe { std::env::set_var("LT_LANG", "bogus") };
        assert_eq!(init_lang(None), Lang::Zh); // 未知值静默回落
        unsafe { std::env::remove_var("LT_LANG") };
    }

    /// M97-R5：--lang/LT_LANG 的区域/大小写变体经 from_prefix 归一命中
    /// （zh-CN / ZH → zh）。只用 Zh 取值断言——OnceLock 若由本测试首置，
    /// 置入值与缺省一致，不污染并行测试的 ct() 缺省（en-US 侧由 core
    /// `prefix_normalization` 纯函数覆盖，不在进程级全局态上验）。
    #[test]
    fn cli_lang_prefix_variants() {
        assert_eq!(init_lang(Some("zh-CN".into())), Lang::Zh);
        assert_eq!(init_lang(Some("  ZH ".into())), Lang::Zh);
    }

    /// 键集守卫：cli.yml 每键必有 zh/en 双字段（_version: 2 结构性防漏译）。
    #[test]
    fn cli_yml_keys_both_langs() {
        let src = std::fs::read_to_string("locales/cli.yml").expect("locales/cli.yml readable");
        let v: serde_yaml::Value = serde_yaml::from_str(&src).unwrap();
        let map = v.as_mapping().expect("顶层 mapping");
        let mut count = 0;
        for (k, val) in map {
            let key = k.as_str().unwrap_or_default();
            if key == "_version" {
                continue;
            }
            let m = val
                .as_mapping()
                .unwrap_or_else(|| panic!("{key} 值非 mapping"));
            assert!(m.contains_key("zh"), "{key} 缺 zh");
            assert!(m.contains_key("en"), "{key} 缺 en");
            count += 1;
        }
        // 精确计数（fix round I-1 收紧：防漏译过半仍绿；加键须同步改此数）
        assert_eq!(count, 77, "cli.yml 键数应为 77，实际 {count}");
    }

    /// miss 回落链：未知键不 panic、返回键本身（t! 无匹配的回落语义）。
    #[test]
    fn ct_fallback() {
        assert_eq!(ct("no.such.key"), "no.such.key");
    }

    /// zh/en 双语取值 + 插值替换（含未提供占位符保持字面）。
    #[test]
    fn ct_lookup_and_interpolate() {
        assert_eq!(ct("fmt.no_data"), "没有数据");
        assert_eq!(
            ctf("gen.generated", &[("path", "/tmp/AGENTS.md"), ("n", "3")]),
            "已生成 /tmp/AGENTS.md（3 条 active 记忆）"
        );
        // 未提供的占位符保持字面
        assert_eq!(
            ctf("gen.generated", &[("n", "3")]),
            "已生成 %{path}（3 条 active 记忆）"
        );
        // fix round I-1 防回归锚：M82 vision 后缀的逗号是 ASCII + 空格
        // （基线 ingest.rs `", 图片描述 {}/失败 {}"`——全角逗号即字节漂移）
        assert_eq!(
            ctf("ingest.images", &[("done", "2"), ("fail", "1")]),
            ", 图片描述 2/失败 1"
        );
    }
}
