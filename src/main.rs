//! Pstats: live Mac stats in the menu bar, with a panel for all of them.
mod stats;
mod ui;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

fn cores(s: &macmon::SocInfo) -> (u32, u32) {
    (s.cpu_tiers.iter().map(|t| u32::from(t.cores)).sum(), s.gpu_cores.into())
}

/// Reads the sensors off the main thread and hands each sample to the UI.
fn sample_forever(interval: Arc<AtomicU64>) {
    let mut sampler = match macmon::Sampler::new() {
        Ok(s) => s,
        Err(e) => return ui::on_main({ let e = e.to_string(); move |app| app.fail(&e) }),
    };
    let (cpu, gpu) = cores(sampler.get_soc_info());
    let mut wait = 500; // show something quickly after launch
    loop {
        match sampler.get_metrics(wait) {
            Ok(m) => {
                let readings = stats::read(&m, cpu, gpu);
                ui::on_main(move |app| app.update(readings));
            }
            Err(e) => {
                eprintln!("pstats: sample failed: {e}");
                std::thread::sleep(Duration::from_secs(1));
            }
        }
        wait = interval.load(Ordering::Relaxed) as u32 * 1000;
    }
}

fn main() {
    // `pstats --print` shows one sample in the terminal, to check the sensors without the UI.
    if std::env::args().nth(1).as_deref() == Some("--print") {
        let mut s = macmon::Sampler::new().expect("cannot read the sensors");
        let (cpu, gpu) = cores(s.get_soc_info());
        println!("{}", s.get_soc_info().chip_name);
        let m = s.get_metrics(1000).expect("cannot read a sample");
        for (stat, r) in stats::STATS.iter().zip(stats::read(&m, cpu, gpu)) {
            println!("{:16} {:6} {} {}", stat.name, r.mini, r.value, r.note);
        }
        return;
    }
    ui::run(sample_forever);
}
