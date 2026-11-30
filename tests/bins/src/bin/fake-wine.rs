//! Foreground process that exits after 200 ms while leaving a child named
//! `wineserver` running for the number of milliseconds given as argument 1.

use std::os::unix::process::CommandExt;
use std::process::Command;
use std::time::Duration;

fn main() {
    let exe = std::env::current_exe().unwrap_or_default();
    if std::env::args().nth(1).as_deref() == Some("--server") {
        let linger = sable_testbins::millis_arg(2, 300);
        std::thread::sleep(linger);
        return;
    }
    let linger = std::env::args().nth(1).unwrap_or_else(|| "300".into());
    let _ = Command::new(&exe)
        .arg0("wineserver")
        .args(["--server", &linger])
        .spawn();
    std::thread::sleep(Duration::from_millis(200));
    println!("foreground exiting");
}
