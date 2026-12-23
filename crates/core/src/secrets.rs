//! SecretPathGuard: every read of agent/CLI data goes through here, and secret
//! files are refused by name and location before they are ever opened.

use crate::util::Res;
use std::io::Read;
use std::path::{Component, Path};

/// Largest agent/CLI file the monitors will read.
const MAX_READ: u64 = 16 * 1024 * 1024;

pub fn is_secret_path(path: &Path) -> bool {
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return true; // we build our own paths; ".." means something is off
    }
    // Windows ignores trailing dots and spaces ("x.key." opens "x.key"), so judge the name
    // Windows will actually open.
    let full: String = path
        .to_string_lossy()
        .replace('/', "\\")
        .split('\\')
        // "a.key::$DATA" and "a.key:x" are streams of a.key ("C:" is a drive).
        .map(|part| if cfg!(windows) { part.split(':').next().filter(|name| name.len() > 1).unwrap_or(part) } else { part })
        .map(|part| part.trim_end_matches(['.', ' ']))
        .collect::<Vec<_>>()
        .join("\\")
        .to_lowercase();
    let file = full.rsplit('\\').next().unwrap_or("");
    let bad_name = [".key", ".pem", ".pfx"].iter().any(|s| file.ends_with(s))
        || ["token", "credential", "oauth", "secret", "cookie", "password"].iter().any(|s| file.contains(s))
        // .env, .env.local, …; templates hold no real values.
        || file == ".env" || (file.starts_with(".env.") && ![".example", ".sample", ".template", ".dist"].iter().any(|e| file.ends_with(e)));
    let bad_dir = ["\\.gemini\\antigravity\\daemon\\", "\\.gemini\\antigravity-cli\\daemon\\", "\\.ssh\\"].iter().any(|d| full.contains(d));
    // Codex keeps its sign-in beside its sessions, OpenCode in its database; its service file has a password.
    let bad_dir = bad_dir || ["\\.codex\\auth.json", "\\.codex\\cap_sid", "\\opencode\\auth.json", "\\opencode\\service.json", "\\opencode\\opencode.db"].iter().any(|f| full.ends_with(f)) || full.contains("\\.codex\\.sandbox-secrets");
    // Colab CLI folder: only the session state file and the history logs are allowed.
    let colab = full.contains("\\.config\\colab-cli\\")
        && !(full.ends_with("\\.config\\colab-cli\\sessions.json") || (full.contains("\\colab-cli\\history\\") && file.ends_with(".jsonl")));
    bad_name || bad_dir || colab
}

/// Read a small text file that is not secret. Links (symlinks, junction targets) and devices are
/// refused, so a link named like an allowed file cannot point at a secret one.
pub fn read_to_string(path: &Path) -> Res<String> {
    let f = open_checked(path)?;
    let mut s = String::new();
    f.take(MAX_READ + 1).read_to_string(&mut s).map_err(|e| format!("{}: {e}", path.display()))?;
    if s.len() as u64 > MAX_READ {
        return Err(format!("{} is too large to read", path.display()));
    }
    Ok(s)
}

/// The last `max` bytes of a non-secret file (for the newest lines of a long transcript).
pub fn read_tail(path: &Path, max: u64) -> Res<String> {
    use std::io::{Seek, SeekFrom};
    let mut f = open_checked(path)?;
    let len = f.metadata().map_err(|e| format!("{}: {e}", path.display()))?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(max))).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut buf = Vec::new();
    f.take(max).read_to_end(&mut buf).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// Open for reading after the secret-name check, refusing links and devices.
fn open_checked(path: &Path) -> Res<std::fs::File> {
    if is_secret_path(path) {
        return Err(format!("refused to read {} (secret file)", path.display()));
    }
    let meta = std::fs::symlink_metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !meta.file_type().is_file() {
        return Err(format!("refused to read {} (not a regular file)", path.display()));
    }
    std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::{is_secret_path, read_to_string};
    use std::path::Path;

    #[test]
    fn secret_files_are_refused() {
        for p in [
            r"C:\Users\a\.claude\sessions\12620.f35a7838b5.key",
            r"C:\Users\a\.claude\sessions\12620.f35a7838b5.key.",
            r"C:\Users\a\.claude\sessions\12620.f35a7838b5.key . ",
            r"C:\Users\a\.claude\.credentials.json",
            r"C:\Users\a\.gemini\antigravity\daemon\hub_49245.json",
            r"C:\Users\a\.gemini\antigravity-cli\daemon\hub_1.json",
            r"C:\Users\a\.gemini\antigravity\daemon.\hub_1.json",
            r"C:\Users\a\.codex\auth.json",
            r"C:\Users\a\.local\state\opencode\service.json",
            r"C:\Users\a\.local\share\opencode\opencode.db",
            r"C:\Users\a\.colab-cli-oauth.json",
            r"C:\Users\a\.config\colab-cli\settings.json",
            r"C:\Users\a\.config\colab-cli\colab.log",
            r"C:\Users\a\.config\colab-cli\history\..\settings.json",
            r"C:\Users\a\.ssh\id_ed25519",
            r"C:\x\access_token.txt",
        ] {
            assert!(is_secret_path(Path::new(p)), "{p} must be refused");
        }
        for p in [
            r"C:\Users\a\.claude\sessions\12620.json",
            r"C:\Users\a\.codex\sessions\2026\12\14\rollout-2026-12-14T13-31-55-01a2.jsonl",
            r"C:\Users\a\.config\colab-cli\sessions.json",
            r"C:\Users\a\.config\colab-cli\history\job-l4.jsonl",
            r"C:\Users\a\.gemini\antigravity-cli\brain\x\.system_generated\logs\transcript.jsonl",
        ] {
            assert!(!is_secret_path(Path::new(p)), "{p} must be allowed");
        }
    }

    #[test]
    fn directories_and_devices_are_not_read() {
        assert!(read_to_string(&std::env::temp_dir()).is_err());
        #[cfg(windows)]
        assert!(read_to_string(Path::new(r"\\.\NUL")).is_err());
        #[cfg(target_os = "linux")]
        {
            assert!(read_to_string(Path::new("/dev/null")).is_err());
            assert!(is_secret_path(Path::new("/tmp/ab:token")));
        }
        let f = std::env::temp_dir().join(format!("nocturnal-read-{}.json", crate::util::new_run_id()));
        std::fs::write(&f, "{}").unwrap();
        assert_eq!(read_to_string(&f).unwrap(), "{}");
        let _ = std::fs::remove_file(f);
    }
}
