//! Pstats: live Mac stats in the menu bar, with a panel for the details.
mod config;
mod format;
mod history;
mod monitor;
mod owner;
mod processes;
mod sys;
mod ui;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::Duration;

use monitor::Monitor;
use processes::Tracker;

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

/// Lists the busiest apps for whichever detail view is open. `views` says when that changes.
fn watch_apps(views: Receiver<Option<&'static dyn Monitor>>, interval: Arc<AtomicU64>) {
    let mut open: Option<(&'static dyn Monitor, Tracker)> = None;
    loop {
        let wait = match open {
            None => views.recv().map_err(RecvTimeoutError::from),
            Some(_) => views.recv_timeout(Duration::from_secs(interval.load(Ordering::Relaxed))),
        };
        match wait {
            Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => {}
            Ok(view) => open = view.map(|monitor| (monitor, Tracker::new(monitor.processes()))),
        }
        let Some((monitor, tracker)) = &mut open else { continue };
        let apps = tracker.update().or_else(|| {
            // Rates take a second reading. The first ones should not wait for a slow refresh.
            std::thread::sleep(Duration::from_secs(1));
            tracker.update()
        });
        let monitor = *monitor;
        ui::on_main(move |app| app.show_apps(monitor, apps.unwrap_or_default()));
    }
}

/// `pstats --print` shows one sample in the terminal, to check the sensors without the UI.
fn print_sample() -> Result<(), Box<dyn std::error::Error>> {
    let mut s = macmon::Sampler::new()?;
    println!("{}", s.get_soc_info().chip_name);
    let m = s.get_metrics(1000)?;
    for (monitor, item) in monitor::items() {
        println!("{:9} {}", item.id, monitor.chip(item.id, &m).spoken());
    }
    println!("watts     system {:.1}, chip {:.1}, CPU {:.1}, GPU {:.1}", m.sys_power, m.chip_power, m.cpu_power, m.gpu_power);
    for monitor in monitor::ALL {
        let mut tracker = Tracker::new(monitor.processes());
        tracker.update();
        std::thread::sleep(Duration::from_secs(1));
        println!("{}, top 3:", monitor.name());
        for a in processes::busiest(&tracker.update().unwrap_or_default()).take(3) {
            println!("  {:28} {:36} {}", a.owner.name, a.usage.spoken(), a.about());
        }
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::args().nth(1).as_deref() == Some("--print") {
        return print_sample();
    }
    ui::run(ui::Jobs { sample: sample_forever, watch_apps });
    Ok(())
}
