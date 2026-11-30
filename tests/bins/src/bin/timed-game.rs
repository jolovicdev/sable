//! Runs for the number of milliseconds given as argument 1, printing a tick every 100 ms.

use std::time::{Duration, Instant};

fn main() {
    let total = sable_testbins::millis_arg(1, 2000);
    let start = Instant::now();
    let mut tick = 0;
    while start.elapsed() < total {
        println!("tick {tick}");
        tick += 1;
        std::thread::sleep(Duration::from_millis(100).min(total.saturating_sub(start.elapsed())));
    }
}
