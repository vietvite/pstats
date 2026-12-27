# Pstats

Live Mac stats in the menu bar, for an M4 Pro on macOS 15.7 or later. Up to 10 stats sit close together. Click one to open a panel with the details.

## Build and run

Keep this folder inside `~/claude-ws`, then:

```sh
./build.sh
open Pstats.app
```

You need Apple's command line tools (`xcode-select --install`). If Rust is missing, the script installs it inside this folder.

To check the sensors in the terminal: `Pstats.app/Contents/MacOS/pstats --print`

## Where things are

- `src/stats.rs`: the stats, how each value reads, what counts as a problem, and the settings rules, with tests
- `src/ui.rs`: the menu bar item, the panel and the settings window
- `src/main.rs`: startup and the sensor loop
- `build.sh`: tests, builds and signs `Pstats.app`

Sensor readings come from [macmon](https://github.com/vladkens/macmon). It uses private Apple interfaces, so a macOS update could break a reading.

## Files

The script and Pstats write only inside `~/claude-ws`. Settings are in `~/claude-ws/pstats/settings.json`. macOS may save its own small records elsewhere, such as menu bar icon positions.
