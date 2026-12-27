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
use std::time::{Duration, Instant};

use monitor::Monitor;
use processes::Store;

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

/// Records what every app uses, and lists the busiest for whichever detail view is open. `views`
/// says when that changes.
fn watch_apps(views: Receiver<Option<&'static dyn Monitor>>, interval: Arc<AtomicU64>) {
    let mut store = Store::new();
    let mut open: Option<&'static dyn Monitor> = None;
    let show = |store: &Store, open: Option<&'static dyn Monitor>| {
        if let Some((monitor, apps)) = open.and_then(|m| Some((m, store.apps(m.processes())?))) {
            ui::on_main(move |app| app.show_apps(monitor, apps));
        }
    };
    loop {
        let next = store.update(open.map(|m| m.processes()), Duration::from_secs(interval.load(Ordering::Relaxed)));
        show(&store, open);
        match views.recv_timeout(next.saturating_duration_since(Instant::now())) {
            Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => {}
            Ok(view) => {
                open = view;
                // What is stored shows at once, before the next reading.
                show(&store, open);
            }
        }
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
    let (mut store, second) = (Store::new(), Duration::from_secs(1));
    store.update(None, second);
    std::thread::sleep(second);
    for monitor in monitor::ALL {
        let list = monitor.processes();
        store.update(Some(list), second);
        println!("{}, top 3:", monitor.name());
        for a in processes::busiest(&store.apps(list).unwrap_or_default()).take(3) {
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
