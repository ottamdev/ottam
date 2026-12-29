//! Turns SQLite's memory statistics off for Core's unit-test binary, as
//! `ottam_storage::test_home` explains; tests start from its copied homes
//! (`Database::open_test_home`). The app keeps SQLite's defaults. Tests that
//! simulate a restart reopen a home with `reopen_home`.

/// Opens `home` again after a simulated restart. The home lock can outlive
/// the dropped `Database` briefly: a checkpoint the dropped coordinator's loop
/// had in flight keeps the old database until it ends, and a process another
/// test spawns at that moment can hold an inherited lock descriptor until it
/// execs. Waits up to five seconds for the lock instead of failing.
pub(crate) async fn reopen_home(home: &std::path::Path) -> crate::storage::Database {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        match crate::storage::Database::open(home.to_path_buf()) {
            Ok(database) => return database,
            Err(error)
                if error.kind == "coreAlreadyRunning" && std::time::Instant::now() < deadline =>
            {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await
            }
            Err(error) => panic!("reopens the database: {error:?}"),
        }
    }
}

/// Runs before `main`, so before anything opens a connection:
/// `sqlite3_config` is refused once SQLite has initialized.
#[ctor::ctor(unsafe)]
fn disable_sqlite_memory_statistics() {
    // SAFETY: nothing has initialized SQLite yet, and MEMSTATUS takes one int.
    unsafe {
        libsqlite3_sys::sqlite3_config(libsqlite3_sys::SQLITE_CONFIG_MEMSTATUS, 0);
    }
}

/// With statistics off SQLite counts no memory, so a no-op config (it ran too
/// late, or not at all) fails here rather than only slowing tests.
#[test]
fn sqlite_memory_statistics_are_off() {
    let home = tempfile::TempDir::new().expect("temporary home");
    let _database =
        crate::storage::Database::open(home.path().to_owned()).expect("opens database");
    // SAFETY: a read of SQLite's global counter.
    assert_eq!(unsafe { libsqlite3_sys::sqlite3_memory_used() }, 0);
}
