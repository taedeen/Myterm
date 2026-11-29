//! Host health card: a fixed, read-only check run on its own channel of an
//! open session (never typed into the shell, so nothing lands in history),
//! and the parser for its output.
//!
//! The check prints `key=value` lines and changes nothing on the server:
//! `uptime`, `/proc/loadavg`, `df` for `/`, and a dry-run count of pending
//! package updates (`apt-get -s`, `dnf check-update`, `apk -s`).

/// The command run on the server (POSIX sh; each part may fail on its own).
pub const CHECK: &str = r#"sh -c '
echo "up=$(uptime -p 2>/dev/null || uptime 2>/dev/null)"
echo "load=$(cut -d" " -f1-3 /proc/loadavg 2>/dev/null)"
df -Pk / 2>/dev/null | awk "NR==2 {print \"disk=\" \$5 \" \" \$4}"
if command -v apt-get >/dev/null 2>&1; then
  echo "updates=$(apt-get -s -o Debug::NoLocking=1 upgrade 2>/dev/null | grep -c "^Inst ")"
elif command -v dnf >/dev/null 2>&1; then
  echo "updates=$(dnf -q check-update 2>/dev/null | grep -c "^[[:alnum:]]")"
elif command -v apk >/dev/null 2>&1; then
  echo "updates=$(apk -s upgrade 2>/dev/null | grep -c "^(")"
fi
'"#;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Health {
    /// How long the host has been up, as the host says it ("up 3 days, 2 hours").
    pub uptime: Option<String>,
    /// 1, 5 and 15 minute load averages.
    pub load: Option<[f32; 3]>,
    /// Space used on `/`, in percent.
    pub disk_used_percent: Option<u8>,
    /// Space free on `/`, in bytes.
    pub disk_free_bytes: Option<u64>,
    /// Package updates waiting (None: unknown package manager).
    pub updates: Option<u32>,
}

/// Reads the check's output. Lines it doesn't recognise are ignored, so a
/// banner or a shell's own output can't break it.
pub fn parse(output: &str) -> Health {
    let mut h = Health::default();
    for line in output.lines() {
        let line = line.trim();
        let Some((key, value)) = line.split_once('=') else { continue };
        let value = value.trim();
        match key {
            "up" if !value.is_empty() => h.uptime = Some(tidy_uptime(value)),
            "load" => {
                let v: Vec<f32> = value.split_whitespace().filter_map(|x| x.parse().ok()).collect();
                if v.len() == 3 {
                    h.load = Some([v[0], v[1], v[2]]);
                }
            }
            "disk" => {
                let mut parts = value.split_whitespace();
                h.disk_used_percent = parts.next().and_then(|p| p.trim_end_matches('%').parse().ok());
                h.disk_free_bytes = parts.next().and_then(|k| k.parse::<u64>().ok()).map(|k| k * 1024);
            }
            "updates" => h.updates = value.parse().ok(),
            _ => {}
        }
    }
    h
}

/// `uptime -p` says "up 3 days, 2 hours"; plain `uptime` (BusyBox, macOS)
/// says " 10:01:02 up 3 days,  2:01,  1 user,  load average: ...": keep the
/// "up ..." part before the user count.
fn tidy_uptime(v: &str) -> String {
    let v = v.trim();
    if let Some(at) = v.find("up ") {
        let rest = &v[at..];
        let cut = rest.find(" user").and_then(|u| rest[..u].rfind(',')).unwrap_or(rest.len());
        let cut = rest[..cut].find("load average").map(|l| rest[..l].trim_end_matches([',', ' ']).len()).unwrap_or(cut);
        return rest[..cut].trim().trim_end_matches(',').to_string();
    }
    v.to_string()
}

/// "18 GB", "640 MB": for the card.
pub fn human_bytes(b: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if v >= 10.0 || i == 0 {
        format!("{v:.0} {}", UNITS[i])
    } else {
        format!("{v:.1} {}", UNITS[i])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_debian_host() {
        let out = "up=up 3 days, 2 hours, 5 minutes\nload=0.12 0.08 0.05\ndisk=42% 18874368\nupdates=5\n";
        let h = parse(out);
        assert_eq!(h.uptime.as_deref(), Some("up 3 days, 2 hours, 5 minutes"));
        assert_eq!(h.load, Some([0.12, 0.08, 0.05]));
        assert_eq!(h.disk_used_percent, Some(42));
        assert_eq!(h.disk_free_bytes, Some(18874368 * 1024));
        assert_eq!(h.updates, Some(5));
        assert_eq!(human_bytes(h.disk_free_bytes.unwrap()), "18 GB");
    }

    #[test]
    fn busybox_uptime_and_missing_parts() {
        let out = "Welcome!\nup= 10:01:02 up 3 days,  2:01,  1 user,  load average: 0.00, 0.01, 0.05\nload=\n";
        let h = parse(out);
        assert_eq!(h.uptime.as_deref(), Some("up 3 days,  2:01"));
        assert_eq!(h.load, None);
        assert_eq!(h.disk_used_percent, None);
        assert_eq!(h.updates, None);
    }

    #[test]
    fn check_changes_nothing() {
        // Read-only commands only: no sudo, no installs, dry runs for updates.
        for bad in ["sudo", " install", "rm ", "apt-get update", "reboot"] {
            assert!(!CHECK.contains(bad), "{bad}");
        }
        assert!(CHECK.contains("apt-get -s"));
    }
}
