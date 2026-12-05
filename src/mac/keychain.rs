//! Reads one generic-password item of the login Keychain through Apple's `security` tool.
//!
//! Only `claude_usage` uses it, for the Claude Code OAuth credentials (AH-066). Claude Code
//! writes that item with `/usr/bin/security`, so the item's access list already trusts the tool
//! and the read shows no prompt (AH-363); aHerald itself, signed ad hoc, would be asked at every
//! update of the item. If the access list does not trust the tool, macOS still shows its own
//! prompt: nothing is bypassed. The bytes go straight into a zeroed buffer and nothing is logged.
use crate::https::Wiped;
use std::time::Duration;

/// Why the item could not be read. Carries no item data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// No such item.
    NotFound,
    /// The user (or the Keychain's access list) refused access.
    Denied,
    /// No Keychain is available, it is locked and cannot be asked to unlock, the tool cannot be
    /// run, or nobody answered its prompt in time.
    Unavailable,
    /// Any other exit status of the tool.
    Other(i32),
}

const TOOL: &str = "/usr/bin/security";
/// A Keychain prompt waits for the user; past this the read is given up.
const LIMIT: Duration = Duration::from_secs(120);
/// Far more than Claude Code's credentials JSON.
const MAX_ITEM: usize = 64 * 1024;

/// Maps an exit status of `security`, the low byte of the Security framework's `OSStatus`.
pub fn classify_exit(code: i32) -> Failure {
    match code {
        // errSecItemNotFound (-25300)
        44 => Failure::NotFound,
        // errSecAuthFailed (-25293), errSecUserCanceled (-128)
        51 | 128 => Failure::Denied,
        // errSecInteractionNotAllowed (-25308), errSecNotAvailable (-25291)
        36 | 53 => Failure::Unavailable,
        other => Failure::Other(other),
    }
}

/// The password data of the generic-password item whose service is `service`.
pub fn read(service: &str) -> Result<Wiped<Vec<u8>>, Failure> {
    read_with(TOOL, &["find-generic-password", "-s", service, "-w"], LIMIT)
}

/// Runs `program` as the Keychain tool: its output, without the newline it ends with, is the item.
fn read_with(program: &str, args: &[&str], limit: Duration) -> Result<Wiped<Vec<u8>>, Failure> {
    let done =
        crate::mac::process::run(program, args, limit, MAX_ITEM).ok_or(Failure::Unavailable)?;
    match done.code {
        Some(0) => {
            let mut item = done.stdout;
            if item.0.last() == Some(&b'\n') {
                item.0.pop();
            }
            Ok(item)
        }
        Some(code) => Err(classify_exit(code)),
        None => Err(Failure::Unavailable),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_statuses_of_the_security_tool_map_to_failures() {
        // `security` exits with the low byte of the Security framework's `OSStatus`.
        assert_eq!(classify_exit(44), Failure::NotFound);
        assert_eq!(classify_exit(51), Failure::Denied);
        assert_eq!(classify_exit(128), Failure::Denied);
        assert_eq!(classify_exit(36), Failure::Unavailable);
        assert_eq!(classify_exit(53), Failure::Unavailable);
        assert_eq!(classify_exit(1), Failure::Other(1));
    }

    #[test]
    fn the_tool_prints_the_item_whose_last_newline_is_dropped() {
        let limit = std::time::Duration::from_secs(5);
        let script = r#"printf '{"k":"v"}\n'"#;
        let item = read_with("/bin/sh", &["-c", script], limit).unwrap();
        assert_eq!(item.0, b"{\"k\":\"v\"}");
        assert_eq!(
            read_with("/bin/sh", &["-c", "exit 51"], limit).err(),
            Some(Failure::Denied)
        );
        assert_eq!(
            read_with("/nonexistent/security", &[], limit).err(),
            Some(Failure::Unavailable)
        );
        // A prompt nobody answers in time ends the read; it is not retried by itself.
        assert_eq!(
            read_with("/bin/sleep", &["30"], std::time::Duration::from_millis(100)).err(),
            Some(Failure::Unavailable)
        );
    }

    #[test]
    fn an_item_that_does_not_exist_is_not_found_and_asks_for_nothing() {
        let service = format!("aherald-test-missing-{}", std::process::id());
        assert_eq!(read(&service).err(), Some(Failure::NotFound));
    }

    #[test]
    #[ignore = "manual check: creates, reads and deletes a Keychain item named for this test"]
    fn a_readable_item_comes_back_byte_for_byte_and_is_cleaned_up() {
        let service = format!("aherald-test-item-{}", std::process::id());
        let add = std::process::Command::new("/usr/bin/security")
            .args(["add-generic-password", "-a", "aherald-test", "-s", &service])
            .args(["-w", "{\"k\":\"v\"}", "-A"])
            .status()
            .unwrap();
        assert!(add.success());
        let read_back = read(&service);
        let _ = std::process::Command::new("/usr/bin/security")
            .args(["delete-generic-password", "-s", &service])
            .status();
        assert_eq!(read_back.unwrap().0, b"{\"k\":\"v\"}");
    }
}
