#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::process::Command;

#[path = "support/local_runtime.rs"]
mod local_runtime;

#[test]
fn desktop_member_can_run_a_private_launch_hook_on_their_own_runner() {
    let mut command = Command::new("proto");
    command
        .args([
            "run",
            "bun",
            "--",
            "packages/server/tests/desktop-runner.mjs",
        ])
        .arg(env!("CARGO_BIN_EXE_tokamaq-server"))
        .arg(local_runtime::runner())
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
    #[cfg(not(feature = "local-runtime"))]
    {
        command.arg("--server-build");
        assert!(
            std::env::var_os("TOKAMAQ_TEST_RUNNER_HOST").is_some(),
            "Set TOKAMAQ_TEST_RUNNER_HOST to a plugin host built with local-runtime"
        );
    }
    let result = command.output().expect("start the desktop Runner driver");
    assert!(
        result.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
}
