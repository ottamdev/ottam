fn main() {
    // `embed_migrations!` reads these directories at compile time.
    println!("cargo:rerun-if-changed=migrations");
    println!("cargo:rerun-if-changed=src/payload/migrations");
}
