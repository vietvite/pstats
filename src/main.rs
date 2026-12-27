//! Pstats: live Mac stats in the menu bar, with a panel for the details.
mod stats;
mod ui;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// Reads the sensors off the main thread and hands each sample to the UI.
fn sample_forever(interval: Arc<AtomicU64>) {
    let mut sampler = match macmon::Sampler::new().map_err(|e| e.to_string()) {
        Ok(s) => s,
        Err(e) => return ui::on_main(move |app| app.fail(&e)),
    };
    let mut wait = 500; // show something quickly after launch
    loop {
        match sampler.get_metrics(wait) {
            Ok(m) => ui::on_main(move |app| app.update(m)),
            Err(e) => {
                eprintln!("pstats: sample failed: {e}");
                std::thread::sleep(Duration::from_secs(1));
            }
        }
        wait = interval.load(Ordering::Relaxed) as u32 * 1000;
    }
}

/// `pstats --print` shows one sample in the terminal, to check the sensors without the UI.
fn print_sample() -> Result<(), Box<dyn std::error::Error>> {
    let mut s = macmon::Sampler::new()?;
    println!("{}", s.get_soc_info().chip_name);
    let m = s.get_metrics(1000)?;
    for stat in &stats::STATS {
        let c = stats::chip(stat.id, &m);
        println!("{:9} {:8} {}", stat.id, c.top, c.low);
    }
    println!("watts     system {:.1}, chip {:.1}, CPU {:.1}, GPU {:.1}", m.sys_power, m.chip_power, m.cpu_power, m.gpu_power);
    println!("{}", stats::verdict(&m, &Default::default()).0);
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::args().nth(1).as_deref() == Some("--print") {
        return print_sample();
    }
    ui::run(sample_forever);
    Ok(())
}
