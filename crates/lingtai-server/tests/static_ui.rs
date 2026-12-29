//! 静态前端基建冒烟（2026-12-01 试点）：/static/{*path} 泛型静态服务 +
//! /app/teams 试点入口。防穿越（`..`/空段/白名单外字符）→ 404；content-type
//! 按扩展名；磁盘直读（本测试只锁路由与安全面，不锁内容——内容免编译
//! 迭代是设计目标，逐字节断言反而钉死迭代）。
//! 用例与助手按域拆在 static_ui/ 子模块（tests/*.rs 与 tests/*/main.rs 才是
//! 测试目标，这些子模块不是新二进制；测试根的 mod 解析不带同名子目录，
//! 故逐个 #[path] 指过去）；本文件只是目标入口与模块清单。

#[path = "static_ui/assets.rs"]
mod assets;
mod common;
#[path = "static_ui/i18n_guards.rs"]
mod i18n_guards;
#[path = "static_ui/page_behavior.rs"]
mod page_behavior;
#[path = "static_ui/page_behavior_shell.rs"]
mod page_behavior_shell;
#[path = "static_ui/page_structure.rs"]
mod page_structure;
#[path = "static_ui/shell_lang.rs"]
mod shell_lang;
#[path = "static_ui/support.rs"]
mod support;
#[path = "static_ui/ui_markers.rs"]
mod ui_markers;
#[path = "static_ui/ui_verify_runner.rs"]
mod ui_verify_runner;
