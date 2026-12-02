//! Human-readable formatting for playtimes, dates, labels and sizes.

use sable_core::records::SnapshotTrigger;

/// `68.4 h`, `24 min`, or `Not played`.
pub fn playtime(seconds: i64) -> String {
    match seconds {
        s if s <= 0 => "Not played".into(),
        s if s < 3600 => format!("{} min", (s + 59) / 60),
        s => format!("{:.1} h", s as f64 / 3600.0),
    }
}

/// Relative day for a past Unix time: `Today`, `Yesterday`, `3 days ago`, `2 weeks ago`, or a date.
pub fn last_played(at: Option<i64>, now: i64) -> String {
    let Some(at) = at else { return "Never".into() };
    match (now - at).max(0) / 86_400 {
        0 => "Today".into(),
        1 => "Yesterday".into(),
        d if d < 14 => format!("{d} days ago"),
        d if d < 60 => format!("{} weeks ago", d / 7),
        _ => date(at),
    }
}

/// `YYYY-MM-DD` for a Unix time (UTC).
pub fn date(at: i64) -> String {
    let z = at.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// `HH:MM:SS` for an elapsed duration.
pub fn elapsed(seconds: i64) -> String {
    let s = seconds.max(0);
    format!("{:02}:{:02}:{:02}", s / 3600, (s % 3600) / 60, s % 60)
}

pub fn bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1000.0 && u < UNITS.len() - 1 {
        v /= 1000.0;
        u += 1;
    }
    if u == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", UNITS[u])
    }
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}

/// Truncates to `max` characters with an ellipsis.
pub fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

pub fn trigger_label(trigger: SnapshotTrigger) -> &'static str {
    match trigger {
        SnapshotTrigger::PreLaunch => "Before launch",
        SnapshotTrigger::PostExit => "After exit",
        SnapshotTrigger::Manual => "Manual",
        SnapshotTrigger::CloudConflict => "Cloud conflict",
    }
}

pub fn store_label(provider: &str) -> &str {
    match provider {
        "steam" => "Steam",
        "gog" => "GOG",
        "epic" => "Epic",
        "amazon" => "Amazon",
        "itch" => "itch.io",
        "retroachievements" => "RetroAchievements",
        "local" | "lutris-import" => "Local & ROMs",
        other => other,
    }
}

/// Platform name in sentence case (`windows` becomes `Windows`, `gc_wii` becomes `GameCube / Wii`).
pub fn platform_label(platform: &str) -> String {
    match platform {
        "windows" => "Windows".into(),
        "linux" => "Linux".into(),
        "dos" => "DOS".into(),
        "gc" | "gc_wii" => "GameCube / Wii".into(),
        "ps2" => "PlayStation 2".into(),
        "ps3" => "PlayStation 3".into(),
        "psx" => "PlayStation".into(),
        "switch" => "Nintendo Switch".into(),
        "steam" => "Steam".into(),
        other => capitalize(other),
    }
}

pub fn runner_label(runner: &str) -> String {
    match runner {
        "proton-umu" => "Proton".into(),
        "wine" => "Wine".into(),
        "linux-native" => "Native".into(),
        "steam" => "Steam".into(),
        "flatpak" => "Flatpak".into(),
        other => other
            .strip_prefix("emulator:")
            .map(capitalize)
            .unwrap_or_else(|| other.to_string()),
    }
}

pub fn protondb_label(tier: &str) -> String {
    match tier.to_ascii_lowercase().as_str() {
        "platinum" => "Platinum".into(),
        "gold" => "Gold".into(),
        "silver" => "Silver".into(),
        "bronze" => "Bronze".into(),
        "borked" => "Borked".into(),
        "native" => "Native".into(),
        _ => capitalize(tier),
    }
}

pub fn deck_status_label(status: &str) -> String {
    match status.to_ascii_lowercase().as_str() {
        "verified" => "Verified".into(),
        "playable" => "Playable".into(),
        "unsupported" => "Unsupported".into(),
        "unknown" => "Unknown".into(),
        _ => capitalize(status),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        assert_eq!(playtime(0), "Not played");
        assert_eq!(playtime(61), "2 min");
        assert_eq!(playtime(246_240), "68.4 h");
        assert_eq!(last_played(Some(1000), 1000 + 86_400 + 5), "Yesterday");
        assert_eq!(last_played(None, 0), "Never");
        assert_eq!(date(1_709_210_096), "2024-02-29");
        assert_eq!(elapsed(3725), "01:02:05");
        assert_eq!(bytes(1_200_000_000), "1.2 GB");
        assert_eq!(runner_label("emulator:dolphin"), "Dolphin");
    }
}
