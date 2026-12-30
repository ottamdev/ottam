fn main() {
    // `test_seams`: the in-memory secret store an environment variable picks.
    // Every debug build has it; an optimized build has it only with the
    // `test-seams` feature, which Core's own `test-seams` feature turns on, so
    // a release core always keeps secrets in the Keychain on macOS.
    println!("cargo:rustc-check-cfg=cfg(test_seams)");
    if std::env::var_os("CARGO_CFG_DEBUG_ASSERTIONS").is_some()
        || std::env::var_os("CARGO_FEATURE_TEST_SEAMS").is_some()
    {
        println!("cargo:rustc-cfg=test_seams");
    }
}
