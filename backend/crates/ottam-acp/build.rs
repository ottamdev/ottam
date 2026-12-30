fn main() {
    // `test_seams`: ACP wire logging, which writes prompts and replies to
    // disk. Every debug build has it; an optimized build has it only with the
    // `test-seams` feature, which Core's own `test-seams` feature turns on, so
    // a release core cannot be told by its environment to log them.
    println!("cargo:rustc-check-cfg=cfg(test_seams)");
    if std::env::var_os("CARGO_CFG_DEBUG_ASSERTIONS").is_some()
        || std::env::var_os("CARGO_FEATURE_TEST_SEAMS").is_some()
    {
        println!("cargo:rustc-cfg=test_seams");
    }
}
