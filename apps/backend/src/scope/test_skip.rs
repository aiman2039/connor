//! Tests that need a tool on the machine (an OS sandbox, `rust-analyzer`) skip without it.

/// Reports a skipped test. In CI the tool must exist, so a skip fails the test.
pub(crate) fn skipped(reason: &str) {
    assert!(
        std::env::var_os("CI").is_none(),
        "{reason}: this test must not skip in CI"
    );
    eprintln!("skipped: {reason}");
}

/// Reports a skipped opt-in test: it needs a tool that no machine, CI included, must have.
pub(crate) fn opt_in(reason: &str) {
    eprintln!("skipped: {reason}");
}
