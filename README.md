# Pstats

Live Mac stats in the menu bar, for an M4 Pro on macOS 15.7 or later. Up to 10 stats sit close together. Click one to open a panel, and click a row there to see more, including the 10 apps that use the most. Click an app to see its processes. Drag a stat in the menu bar or in Settings to move it.

## Build and run

Keep this folder inside `~/claude-ws`, then:

```sh
./build.sh
open Pstats.app
```

You need Apple's command line tools (`xcode-select --install`). If Rust is missing, the script installs it inside this folder.

To check the sensors in the terminal: `Pstats.app/Contents/MacOS/pstats --print`

## How it is built

Data flows one way: sensors, then a sample, then a description of what to show, then drawing.

- `src/monitor.rs`: the `Monitor` interface. Each stat is one file in `src/monitor/` that turns a sample into text and chart descriptions.
- `src/ui.rs` and `src/ui/`: the menu bar item, the panel and the settings window. They draw any `Monitor` and know nothing about a particular stat.
- `src/processes.rs`: the top 10 lists, one `ProcessList` for each kind of use. `src/processes/store.rs` records the last minute behind them and drops the rest, with one log for each source. `src/owner.rs` decides which app a process counts for. `src/sys.rs` has the calls to macOS behind them.
- `src/history.rs`: the last minute of samples. `src/config.rs`: the settings and their rules. `src/format.rs`: how numbers read.
- `src/main.rs`: startup and the two background threads, one for sensors and one that records app use.
- `build.sh`: tests, builds and signs `Pstats.app`
- `assets/`: the app icon. `Pstats.icns` is made from `logo.svg`.

To add a stat, write a file in `src/monitor/` that implements `Monitor` and list it in `ALL` in `src/monitor.rs`. The menu bar, panel, detail view and settings pick it up.

## Limits

- The app lists rank by the last minute, which Pstats always records. A listed app stays until it quits or 10 others have used more.
- App use is read every 10 seconds, and as often as you chose in Settings for the detail view that is open. Only the last minute stays in memory, for apps that still run. Nothing about apps is saved to disk.
- macOS hides the disk and power use of other users' processes, which include some system ones, so those lists leave them out, or show them as idle inside an app. Power counts the CPU only.
- macOS tells which app started a process only for your own processes. Others count for the app they sit in, or get their own row with a gear.
- On macOS 27, dragging may only work in Settings.

Sensor readings come from [macmon](https://github.com/vladkens/macmon). It uses private Apple interfaces, so a macOS update could break a reading. Parts of `src/sys.rs` are adapted from it, under the license in `LICENSE-macmon`.

## Files

The script and Pstats write only inside `~/claude-ws`. Settings are in `~/claude-ws/pstats/settings.json`. macOS may save its own small records elsewhere, such as menu bar icon positions.
