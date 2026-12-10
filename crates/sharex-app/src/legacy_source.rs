//! Files of the C# app for the tests that compare with it. The repository does not track `legacy/`;
//! `scripts/fetch-legacy.sh` puts it next to the workspace. Without it these tests skip, unless `SHAREX_REQUIRE_LEGACY`
//! is set (CI sets it where it fetches `legacy/`), so a missing folder cannot pass for a passing test there.

use std::path::Path;

/// `legacy/<path>`, or `None` (the test skips) when `legacy/` has not been fetched.
pub(crate) fn read(path: &str) -> Option<String> {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../legacy").join(path);
    match std::fs::read_to_string(&file) {
        Ok(text) => Some(text),
        Err(e) if std::env::var_os("SHAREX_REQUIRE_LEGACY").is_some() => panic!("{}: {e}", file.display()),
        Err(_) => {
            eprintln!("SKIPPED: no legacy/{path} (run scripts/fetch-legacy.sh)");
            None
        }
    }
}
