# Task Manager Plus

A Windows system monitor and diagnostics app written in Rust. It ships a desktop GUI
(`taskmanager-plus-gui`, egui/eframe) and a CLI (`taskmanager-plus`), backed by a
pure-logic library (`tmp-core`) and Windows system collectors (`tmp-sys`).

## Build and test

```bash
cargo build --release
cargo test --workspace
cargo clippy --workspace --all-targets
```

The release binaries are `target/release/taskmanager-plus.exe` (CLI) and
`target/release/taskmanager-plus-gui.exe` (desktop GUI).

Tests cover every module: 125 tests across unit tests, the rules-engine integration
suite (`crates/tmp-core/tests/rules_engine.rs`), CLI end-to-end tests
(`crates/tmp-cli/tests/cli.rs`), and GUI state tests (`crates/tmp-gui/src/state.rs`).
Live collector tests read real Windows data (processes, services, startup entries,
system inventory) and are read-only.

## Desktop GUI

```bash
cargo run --release -p tmp-gui -- --data-dir %TEMP%\taskmanager-rs-demo
```

The GUI has six group pills across the top (Summary, Hardware, Activity, System,
Diagnostics, Security), a leaf tab row for groups with more than one tab, a Colors side
panel (theme family, saturation slider, color-blind-safe alerts, palette swatches,
persisted to `theme-gui.json`), a status bar, live 1-second refresh on a background
sampler thread, and Ctrl+1..9 shortcuts.

Working tabs:

- **Summary** — CPU/Memory/Services/Network/Storage/System tiles with CPU and memory
  sparklines, the live Health Check card with findings, evidence, suggested actions,
  could-not-check and suppressed lists, and top processes.
- **Processes** — filter, sort by CPU/Memory/Name/PID, full table.
- **Services** — state filter, failed-only filter, table.
- **Startup** — refreshable table of Run/RunOnce entries and Startup folders.
- **System** — OS/CPU/memory inventory and volume usage bars.

The other 13 leaf tabs show a clearly labelled "not implemented yet" placeholder with a
button back to Summary.

The app works unelevated and degrades honestly: for example the NTFS dirty-bit query
shows "unknown" when access is denied.

## CLI

```text
taskmanager-plus [--json] [--portable] [--data-dir <dir>] <COMMAND>

summary                 Live CPU/memory/pagefile/network/services overview
processes               Process list (--sort cpu|memory|name|pid, --top N, --filter TEXT)
services                Windows services (--state running|stopped|..., --failed-only)
startup                 Run/RunOnce registry entries and Startup folders
system                  OS/CPU/memory/volume inventory
health                  Evaluate the Health Check rules (--rules-dir, --snapshot FILE,
                        --plain-english, --verbose)
report                  Markdown or HTML diagnostic report (--format md|html, --out FILE)
theme                   list | show <mode> | validate  (--saturation, --color-blind-safe)
events                  lookup <provider> <event-id> | serious
tabs                    Print the six-group / eighteen-tab navigation tree
rules                   validate | export-user <out>
```

`--data-dir` isolates all persisted state (settings, rules, history, suppressions) so
tests and demos never touch `%AppData%\TaskManagerPlus`. `--json` works on every command.
`--portable` stores settings next to the executable instead (a `portable.marker` file
next to the executable also selects portable mode).

Examples:

```bash
taskmanager-plus health --plain-english --verbose
taskmanager-plus report --format html --out report.html
taskmanager-plus health --snapshot metric-bag.json
taskmanager-plus theme validate
taskmanager-plus events lookup Microsoft-Windows-Ntfs 98
```

## Workspace layout

| Crate | Contents |
|---|---|
| `tmp-core` | Pure logic, no Windows calls: `formatting` (bytes/rates/span ladders), `csv` (quoted CSV splitter), `color` + `theme` (HSL saturation, WCAG luminance/contrast, seven palette families, color-blind-safe alert triples), `rules` (the JSON rules engine), `health_history` (aggregate-over-history), `event_kb` (bundled Event ID knowledge base + overrides), `paths` (normal/portable/technician mode, atomic + reparse-guarded writes), `read_only` |
| `tmp-sys` | Windows collectors: `processes`, `services` (Win32 SCM `EnumServicesStatusExW` + `QueryServiceConfigW`), `startup` (registry + Startup folders + StartupApproved), `system` (registry OS/CPU, disks, NTFS dirty bit via `DeviceIoControl`), `sampler` (live metrics), `bag` (rules metric bag + unavailable-metric set) |
| `tmp-cli` | `taskmanager-plus` CLI binary, report rendering (Markdown/HTML), integration tests |
| `tmp-gui` | `taskmanager-plus-gui` desktop app (egui/eframe), testable `state` module, live tabs |

Bundled resources under `crates/tmp-core/resources` (built-in rule pack, Event ID knowledge
base, pool-tag list, known-problem-driver seed list) are embedded into the binary. Rules
are loaded from `<settings>/Rules`: the built-in pack is version-seeded (`PackVersion` 2),
`user-overrides.json` loads last and replaces matching ids, and malformed packs only disable
themselves.

## Rules engine

- Condition trees (`all`/`any`/`not`/leaf, `eq/ne/lt/lte/gt/gte/exists`) evaluated against a
  case-insensitive metric bag.
- Two-pass composite rules via `finding.<id>.fired` synthetic metrics.
- Sustained conditions (`SustainedForSeconds`) against rolling CPU/RAM/disk history.
- Aggregate-over-history leaves (`max`/`mean`/`p95`/`countAbove`) over
  `health-history.jsonl`.
- Enable/severity overrides (`rules-overrides.json`) and snooze/permanent suppressions
  (`suppressions.json`).
- `{metric}` placeholder resolution (lenient for bodies, strict for `ImpactTemplate`),
  condition-reading capture, evidence de-duplication, and `CouldNotCheck` routing for
  unavailable metrics and undecided dependencies.
- User rule save/import/export with corrupt-file backups.

Collectors without a data source mark their metric keys unavailable instead of reporting
zeros, so rules referencing them show up under "Could not check". This applies to thermal
sensors, hard-fault rate, network adapter errors, SMART health, outdated driver count and
multiple-AV detection.

## Themes

All seven families (Dark, Light, Green, Amber, Blue, Monochrome, High Contrast) support
saturation 0–2 and color-blind-safe alert triples selected by WCAG luminance of the
saturation-adjusted background. `theme validate` checks contrast for every family in both
alert modes.

## Not implemented yet

Interactive controls (process actions, service control, startup toggles, remediation
execution, registry change journal, restore points, quarantine), the remaining 13 tabs'
views and diagnostics (Events, Stability, Security, Troubleshoot, Responsiveness, Devices
& Drivers, Windows Health, GPU, Energy & Thermals), CSV logging, remote monitor, tray hotkey
and auto-update.
