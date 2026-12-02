#![cfg(all(
    feature = "local-runtime",
    any(target_os = "macos", target_os = "linux")
))]

use std::process::Command;

#[path = "support/local_runtime.rs"]
mod local_runtime;

#[test]
fn caller_storage_moves_files_through_each_runner_route() {
    let mut bun = Command::new("proto");
    bun.args(["run", "bun", "--"]);
    let scratch = tempfile::tempdir().expect("create a disposable workspace");
    let status = local_runtime::driver(bun, "packages/server/tests/storage-local-driver.mjs")
        .arg(local_runtime::runner())
        .arg(scratch.path())
        .status()
        .expect("start the local storage acceptance driver");
    assert!(
        status.success(),
        "local storage acceptance exited: {status}"
    );
}
