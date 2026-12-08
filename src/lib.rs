//! Native notification engine and its independently testable domain logic.

// Platform independent.
pub mod activation;
pub mod agent;
pub mod animation;
pub mod app_server;
pub mod artwork;
pub(crate) mod artwork_worker;
pub(crate) mod atomic_file;
pub mod audio;
pub mod bridge_setup;
pub mod card;
pub mod card_paint;
pub mod card_surface;
pub mod claude_usage;
pub mod cli;
pub mod codex_context;
mod codex_install;
pub(crate) mod command_sink;
pub mod config;
mod default_config;
pub mod demo;
pub mod events;
pub mod focus;
pub mod forward;
pub mod hook_setup;
mod host_name;
mod http_common;
pub mod hud;
pub mod hud_diag;
pub mod hud_link;
pub mod hud_networks;
pub mod hud_provision;
pub mod hud_relay;
pub mod hud_service;
pub mod hud_shot;
pub mod hud_show;
pub mod ipc;
pub mod notice;
pub mod notification;
pub mod operational_log;
pub mod paths;
pub mod pending_approvals;
pub mod perf;
pub mod perf_report;
pub mod pet;
pub mod placement;
#[cfg(test)]
mod platform_contract;
pub mod presenter;
pub mod process;
pub mod queue;
pub(crate) mod quote;
pub mod reentry;
pub mod remote;
pub mod render_fault;
mod resident_client;
pub mod resident_request;
pub(crate) mod resident_runtime;
pub mod resource_cache;
pub mod session_source;
pub mod session_warnings;
pub mod setup;
pub mod setup_selection;
pub mod sink;
pub mod statusline;
pub mod statusline_format;
pub mod statusline_launch;
pub(crate) mod template;
pub(crate) mod time;
pub mod tray_menu;
pub mod tray_usage;
pub mod usage;
pub mod usage_service;
pub(crate) mod webhook;

// One module per OS with the same interface (`src/windows/`, `src/unix/`); `platform_contract`
// pins their signatures.
#[cfg(windows)]
#[path = "windows/detached.rs"]
mod detached;
#[cfg(unix)]
#[path = "unix/detached.rs"]
mod detached;
#[cfg(windows)]
#[path = "windows/https.rs"]
pub mod https;
#[cfg(unix)]
#[path = "unix/https.rs"]
pub mod https;
#[cfg(windows)]
#[path = "windows/local.rs"]
pub mod local;
#[cfg(unix)]
#[path = "unix/local.rs"]
pub mod local;
#[cfg(windows)]
#[path = "windows/restart.rs"]
pub mod restart;
#[cfg(unix)]
#[path = "unix/restart.rs"]
pub mod restart;
#[cfg(windows)]
#[path = "windows/shell.rs"]
pub(crate) mod shell;
#[cfg(unix)]
#[path = "unix/shell.rs"]
pub(crate) mod shell;

// Gated to the OSes that need them.
#[cfg(windows)]
#[path = "windows/console_window.rs"]
pub mod console_window;
#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod mac;
#[cfg(windows)]
#[path = "windows/process_stats.rs"]
pub mod process_stats;
#[cfg(windows)]
#[path = "windows/resident.rs"]
pub mod resident;
#[cfg(windows)]
#[path = "windows/serial.rs"]
pub mod serial;
#[cfg(unix)]
#[path = "unix/serial.rs"]
pub mod serial;
#[cfg(windows)]
#[path = "windows/tray.rs"]
pub mod tray;
#[cfg(not(windows))]
mod unsupported;
#[cfg(unix)]
#[path = "unix/zone.rs"]
pub(crate) mod zone;

// The resident and the console window are the current OS's own.
#[cfg(target_os = "linux")]
pub use linux::console_window;
#[cfg(target_os = "linux")]
pub use linux::resident;
#[cfg(target_os = "macos")]
pub use mac::console_window;
#[cfg(target_os = "macos")]
pub use mac::resident;
#[cfg(all(not(windows), not(target_os = "macos"), not(target_os = "linux")))]
pub use unsupported::console_window;
#[cfg(all(not(windows), not(target_os = "macos"), not(target_os = "linux")))]
pub use unsupported::resident;

pub const NAME: &str = "aHerald";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// The commit this binary was built from, `553862a`, or `553862a.dirty` when tracked files differed
/// from it; empty without git (stamped by `build.rs`, AH-352).
pub const COMMIT: &str = env!("AHERALD_COMMIT");

/// `0.21.0+553862a`: the version and the commit as semver build metadata, which version
/// comparisons ignore; the plain version without a commit.
pub fn display_version(version: &str, commit: &str) -> String {
    if commit.is_empty() {
        version.to_owned()
    } else {
        format!("{version}+{commit}")
    }
}

/// This binary's version as `--version`, the About card and the tray show it.
pub fn shown_version() -> String {
    display_version(VERSION, COMMIT)
}

/// Unix milliseconds when this binary was built (stamped by `build.rs`).
fn build_unix_ms() -> i64 {
    env!("AHERALD_BUILD_UNIX")
        .parse::<i64>()
        .unwrap_or(0)
        .saturating_mul(1000)
}

/// `2026-11-03 22:52 UTC`: the build time for `--version`.
fn build_stamp(built_ms: i64) -> String {
    let iso = operational_log::format_timestamp(built_ms, 0);
    format!("{} {} UTC", &iso[..10], &iso[11..16])
}

/// `Built 2d 3:05 ago`: how old this binary is, for the About card. A clock set before the
/// build reads as `just now`.
pub fn build_age_text() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            elapsed.as_millis().min(i64::MAX as u128) as i64
        });
    format!(
        "Built {}",
        card::age_text(now.saturating_sub(build_unix_ms()).max(0) as u64)
    )
}

/// The `--version` line.
pub fn version_line() -> String {
    format!(
        "{NAME} {} (built {})",
        shown_version(),
        build_stamp(build_unix_ms())
    )
}

/// Text of the tray's About card: heading line, then the body in the usage-card format.
pub fn about_card_text() -> String {
    format!(
        "{NAME}\nVersion {}\n{}\nNotification companion for coding agents.\nMIT license.",
        shown_version(),
        build_age_text()
    )
}

#[cfg(test)]
mod build_stamp_tests {
    use super::*;

    #[test]
    fn the_build_time_is_utc_to_the_minute() {
        assert_eq!(build_stamp(0), "1970-01-01 00:00 UTC");
        assert_eq!(build_stamp(1_793_746_355_000), "2026-11-03 22:52 UTC");
    }

    /// AH-352: the commit follows the version as semver build metadata; none, the plain version.
    #[test]
    fn the_shown_version_names_the_commit() {
        assert_eq!(display_version("0.21.0", "553862a"), "0.21.0+553862a");
        assert_eq!(
            display_version("0.21.0", "553862a.dirty"),
            "0.21.0+553862a.dirty"
        );
        assert_eq!(display_version("0.21.0", ""), "0.21.0");
    }

    #[test]
    fn the_version_line_and_about_text_carry_the_build_time() {
        assert!(version_line().starts_with(&format!(
            "{NAME} {} (built 20",
            display_version(VERSION, COMMIT)
        )));
        assert!(about_card_text().contains("\nBuilt "));
        assert!(build_age_text().ends_with(" ago") || build_age_text().ends_with("just now"));
    }
}
