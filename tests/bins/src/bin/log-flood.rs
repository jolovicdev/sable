//! Writes argument 1 lines (default 200000) of roughly 100 bytes to stdout as fast as possible.

use std::io::Write;

fn main() {
    let lines: u64 = std::env::args()
        .nth(1)
        .and_then(|a| a.parse().ok())
        .unwrap_or(200_000);
    let stdout = std::io::stdout();
    let mut out = std::io::BufWriter::with_capacity(1 << 20, stdout.lock());
    for i in 0..lines {
        let _ = writeln!(
            out,
            "fixme:d3d:wined3d_check_device_format line {i:08} padding padding padding padding pad"
        );
    }
    let _ = out.flush();
}
