use std::{env, path::PathBuf, process::Command};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let target_os = env::var("CARGO_CFG_TARGET_OS")?;
    if !matches!(target_os.as_str(), "macos" | "linux" | "windows") {
        return Ok(());
    }

    println!("cargo:rerun-if-changed=../sdk/src");
    println!("cargo:rerun-if-changed=../sdk/worker");
    let path = PathBuf::from(env::var_os("OUT_DIR").ok_or("missing Cargo OUT_DIR")?);
    if env::var_os("CARGO_FEATURE_LOCAL_RUNTIME").is_some() {
        bundle(&path, "quickjs.ts", "entry.js")?;
    }
    bundle(&path, "action-process.ts", "actions.js")
}

fn bundle(
    path: &std::path::Path,
    source: &str,
    output: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let status = Command::new("bun")
        .args([
            "build",
            &format!("../sdk/worker/{source}"),
            "--target=node",
            "--format=esm",
            "--external=node:*",
            "--outfile",
        ])
        .arg(path.join(output))
        .status()?;
    if !status.success() {
        return Err(format!("Bundling the QuickJS entry failed: {status}").into());
    }
    Ok(())
}
