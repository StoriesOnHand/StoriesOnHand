use std::process::Command;

fn main() {
    println!("cargo:rerun-if-env-changed=SOH_ARCHIVE_REVISION");
    // The official build uses a clean checkout with .git excluded by Docker.
    // Never override a working tree's own revision or dirty check.
    if !std::path::Path::new("../../.git").exists()
        && let Ok(sha) = std::env::var("SOH_ARCHIVE_REVISION")
        && sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit())
    {
        println!("cargo:rustc-env=SOH_BUILD_REVISION={sha}");
        println!("cargo:rustc-env=SOH_BUILD_DIRTY=0");
        return;
    }
    println!("cargo:rerun-if-changed=../../.git/HEAD");
    println!("cargo:rerun-if-changed=../../.git/refs/heads");
    println!("cargo:rerun-if-changed=../../.git/index");
    let revision = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .map(|text| text.trim().to_string())
        .filter(|text| (7..=64).contains(&text.len()) && text.chars().all(|c| c.is_ascii_hexdigit()))
        .unwrap_or_else(|| "unknown".to_string());
    println!("cargo:rustc-env=SOH_BUILD_REVISION={revision}");
    // Tracked changes that are not committed: /api/version reports them so a
    // build from a dirty worktree can never pass as the committed revision.
    let dirty = Command::new("git")
        .args(["status", "--porcelain", "--untracked-files=no"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .map(|text| !text.trim().is_empty())
        .unwrap_or(true);
    println!(
        "cargo:rustc-env=SOH_BUILD_DIRTY={}",
        if dirty { "1" } else { "0" }
    );
}
