//! Launcher simulator: the parent starts a bootstrapper and exits after 100 ms;
//! the bootstrapper detaches a grandchild that keeps running for 800 ms.

use std::os::unix::process::CommandExt;
use std::process::Command;
use std::time::Duration;

fn main() {
    let exe = std::env::current_exe().unwrap_or_default();
    match std::env::args().nth(1).as_deref() {
        Some("bootstrap") => {
            let _ = Command::new(&exe).arg("game").process_group(0).spawn();
        }
        Some("game") => {
            println!("game running");
            std::thread::sleep(Duration::from_millis(800));
            println!("game done");
        }
        _ => {
            let _ = Command::new(&exe).arg("bootstrap").spawn();
            std::thread::sleep(Duration::from_millis(100));
            println!("launcher exiting");
        }
    }
}
