//! Terminal output and formatting helpers for `sable-cli`.

use std::process::ExitCode;

use sable_ipc::{LogLine, LogStream, Progress};

use crate::CliResult;

pub fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let (mut v, mut u) = (bytes as f64, 0);
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{bytes} B")
    } else {
        format!("{v:.1} {}", UNITS[u])
    }
}

pub fn format_duration(s: i64) -> String {
    let s = s.max(0);
    match (s / 3600, (s % 3600) / 60) {
        (0, 0) => format!("{s} s"),
        (0, m) => format!("{m} min"),
        (h, m) => format!("{h} h {m:02} min"),
    }
}

pub fn print_line(line: &LogLine) {
    if line.stream == LogStream::Stderr {
        eprintln!("{}", line.text);
    } else {
        println!("{}", line.text);
    }
}

pub fn print_progress(p: &Progress, show_rate: bool) {
    let rate = if show_rate {
        format!(" ({}/s)", human_bytes(p.bytes_per_second))
    } else {
        String::new()
    };
    let (d, lbl) = (human_bytes(p.bytes_done), &p.label);
    match (p.bytes_done, p.bytes_total) {
        (n, Some(t)) if n > 0 => eprint!("\r{lbl}: {d} of {}{rate}    ", human_bytes(t)),
        (n, None) if show_rate && n > 0 => eprint!("\r{lbl}: {d} of ?{rate}    "),
        _ => eprint!("\r{lbl}                    "),
    }
}

pub fn json<T: serde::Serialize>(value: &T) -> CliResult {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(ExitCode::SUCCESS)
}
