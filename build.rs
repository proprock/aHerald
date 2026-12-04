//! Stage replaceable bundled resources beside Cargo's application executable.
use std::{env, fs, io, path::Path};

fn copy_directory(source: &Path, destination: &Path) -> io::Result<()> {
    fs::create_dir_all(destination)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let target = destination.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_directory(&entry.path(), &target)?;
        } else if entry.file_type()?.is_file() {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// Runs git in the crate's directory; its trimmed output, or `None` when git is missing or fails.
fn git(args: &[&str]) -> Option<String> {
    let output = std::process::Command::new("git").args(args).output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// The commit for the shown version (AH-352): its first seven digits, `.dirty` after them when
/// tracked files differ from it; empty without git (a source archive). The script runs again when
/// HEAD moves, the index changes or a source file does, so the stamp follows commits and edits.
fn commit() -> String {
    let Some(hash) = git(&["rev-parse", "--short=7", "HEAD"])
        .filter(|hash| !hash.is_empty() && hash.bytes().all(|b| b.is_ascii_hexdigit()))
    else {
        return String::new();
    };
    if let Some(dir) = git(&["rev-parse", "--absolute-git-dir"]) {
        for file in ["HEAD", "logs/HEAD", "index"] {
            let path = Path::new(&dir).join(file);
            if path.exists() {
                println!("cargo:rerun-if-changed={}", path.display());
            }
        }
    }
    for path in ["src", "crates", "Cargo.toml", "Cargo.lock", "build.rs"] {
        println!("cargo:rerun-if-changed={path}");
    }
    let dirty = git(&["status", "--porcelain", "--untracked-files=no"])
        .is_some_and(|changes| !changes.is_empty());
    if dirty { format!("{hash}.dirty") } else { hash }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Stamp the build time into the binary for `--version` and the About card.
    // SOURCE_DATE_EPOCH keeps reproducible builds reproducible: CI and release builds set it to the
    // commit time (`.github/actions/setup-rust`), so two builds of one commit print the same line.
    // Without it the stamp is the time this script last ran, which a local incremental build does
    // not refresh: "built ... ago" can then be older than the binary.
    println!("cargo:rerun-if-env-changed=SOURCE_DATE_EPOCH");
    let built = env::var("SOURCE_DATE_EPOCH")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .or_else(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .ok()
                .map(|elapsed| elapsed.as_secs())
        })
        .unwrap_or(0);
    println!("cargo:rustc-env=AHERALD_BUILD_UNIX={built}");
    println!("cargo:rustc-env=AHERALD_COMMIT={}", commit());
    println!("cargo:rerun-if-changed=assets");
    println!("cargo:rerun-if-changed=resources/windows/aherald.rc");
    println!("cargo:rerun-if-changed=resources/windows/aherald.ico");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_resource::compile_for(
            "resources/windows/aherald.rc",
            ["aherald"],
            embed_resource::NONE,
        )
        .manifest_required()?;
    }
    let output = env::var_os("OUT_DIR").ok_or("Cargo OUT_DIR is unavailable")?;
    let profile = Path::new(&output)
        .ancestors()
        .nth(3)
        .ok_or("unexpected Cargo output layout")?;
    copy_directory(Path::new("assets"), &profile.join("assets"))?;
    Ok(())
}
