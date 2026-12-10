//! Error-discipline guard check for `ouro-system` (CORE-012, CORE-011).

#[test]
fn crate_passes_error_discipline_guard() {
    ouro_test::discipline::check_crate!();
}
