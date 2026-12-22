#[track_caller]
pub fn skip(reason: &str) {
    assert!(std::env::var_os("FLIT_TEST_REQUIRE").is_none(), "FLIT_TEST_REQUIRE is set, but the test cannot run: {reason}");
    eprintln!("skipped: {reason}");
}
