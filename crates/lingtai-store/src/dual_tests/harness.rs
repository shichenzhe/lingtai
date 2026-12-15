//! 双后端等价用例的公共宿主与夹具——实现体自批 14 T5 起上提
//! [`crate::test_support`]（跨 crate 夹具同源单点），本文件保留
//! 再导出壳（dual_tests 各域文件 `use super::harness::*` 形态零改）。

pub(super) use crate::test_support::{
    edges_touching, gen_cache_present, harness, nm, nm_scope, nt, nt_owner, patch_of, pg_only,
    pgsearch_only, pgsearch_under_guard, seed_edge, seed_gen_cache,
};
