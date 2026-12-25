# Task Manager Plus — Rust rebuild

A Rust port of the diagnostic core of **Task Manager Plus** (the original C# / WPF app in
`../src/TaskManagerPlus`). It ships as a desktop GUI (`taskmanager-plus-gui`, egui/eframe)
and a CLI (`taskmanager-plus`), backed by a pure-logic library (`tmp-core`) and Windows
system collectors (`tmp-sys`).

This is a working vertical slice, not full parity with the 18-tab WPF app. See
[Scope](#scope) for what is ported and what is still missing.

## Build and test

```bash
cd rust
cargo build --release
cargo test --workspace
cargo clippy --workspace --all-targets
```

The release binaries are `rust/target/release/taskmanager-plus.exe` (CLI) and
`rust/target/release/taskmanager-plus-gui.exe` (desktop GUI).

Tests cover every module: 125 tests across unit tests, the rules-engine integration
suite (`crates/tmp-core/tests/rules_engine.rs`), CLI end-to-end tests
(`crates/tmp-cli/tests/cli.rs`), and GUI state tests (`crates/tmp-gui/src/state.rs`).
Live collector tests read real Windows data (processes, services, startup entries,
system inventory) and are read-only.

## Desktop GUI

```bash
cargo run --release -p tmp-gui -- --data-dir %TEMP%\taskmanager-rs-demo
```

`taskmanager-plus-gui` reproduces the original shell: six group pills across the top
(Summary, Hardware, Activity, System, Diagnostics, Security), a leaf tab row for groups
with more than one tab, a Colors side panel (theme family, saturation slider,
color-blind-safe alerts, palette swatches, persisted to `theme-gui.json`), a status bar,
live 1-second refresh on a background sampler thread, and Ctrl+1..9 shortcuts.

Working tabs: **Summary** (CPU/Memory/Services/Network/Storage/System tiles with CPU and
memory sparklines, the live Health Check card with findings, evidence, suggested actions,
could-not-check and suppressed lists, and top processes), **Processes** (filter, sort by
CPU/Memory/Name/PID, full table), **Services** (state filter, failed-only filter, table),
**Startup** (refreshable table), and **System** (OS/CPU/memory inventory and volume usage
bars). The other 13 leaf tabs show a clearly labelled "not ported yet" placeholder with a
button back to Summary.

The original app always runs elevated; the Rust port works unelevated too and degrades
honestly (for example the NTFS dirty-bit query shows "unknown" when access is denied).

## Commands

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
`--portable` mirrors the original `--portable` / `portable.marker` behavior.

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
| `tmp-core` | Pure logic, no Windows calls: `formatting` (bytes/rates/span ladders), `csv` (quoted CSV splitter), `color` + `theme` (HSL saturation, WCAG luminance/contrast, seven palette families, color-blind-safe alert triples), `rules` (the full JSON rules engine), `health_history` (aggregate-over-history), `event_kb` (bundled Event ID knowledge base + overrides), `paths` (normal/portable/technician mode, atomic + reparse-guarded writes), `read_only` |
| `tmp-sys` | Windows collectors: `processes` (sysinfo), `services` (Win32 SCM `EnumServicesStatusExW` + `QueryServiceConfigW`), `startup` (registry + Startup folders + StartupApproved), `system` (registry OS/CPU, sysinfo disks, NTFS dirty bit via `DeviceIoControl`), `sampler` (live metrics), `bag` (rules metric bag + unavailable-metric set) |
| `tmp-cli` | `taskmanager-plus` CLI binary, report rendering (Markdown/HTML), integration tests |
| `tmp-gui` | `taskmanager-plus-gui` desktop app (egui/eframe), pure testable `state` module, live tabs |

The built-in rule pack (`tmp-core/resources/built-in-pack.json`), Event ID knowledge base,
pool-tag list and known-problem-driver seed list are copied verbatim from the C#
project's embedded resources. Rules are loaded from `<settings>/Rules` exactly like the
original: the built-in pack is version-seeded (`PackVersion` 2), `user-overrides.json`
loads last and replaces matching ids, and malformed packs only disable themselves.

## Ported behavior highlights

- **Rules engine** — condition trees (`all`/`any`/`not`/leaf, `eq/ne/lt/lte/gt/gte/exists`),
  case-insensitive metric bag, two-pass composite rules via `finding.<id>.fired`,
  sustained conditions (`SustainedForSeconds` against rolling CPU/RAM/disk history),
  aggregate-over-history leaves (`max`/`mean`/`p95`/`countAbove`), enable/severity overrides,
  snooze/permanent suppressions, `{metric}` placeholder resolution (lenient for bodies,
  strict for `ImpactTemplate`), condition-reading capture, evidence de-duplication,
  `CouldNotCheck` routing for unavailable metrics and undecided dependencies, user rule
  save/import/export with corrupt-file backups.
- **Degrade to unknown, never fabricate** — collectors without a data source in this port
  (thermal sensors, hard-fault rate, network adapter errors, SMART health, outdated driver
  count, multiple-AV) mark their metric keys unavailable instead of reporting zeros, so
  rules referencing them show up under "Could not check".
- **Themes** — all seven families, saturation 0–2, color-blind-safe sets picked by WCAG
  luminance of the saturation-adjusted background, contrast validation against all three
  surfaces. `theme validate` passes for every family in both alert modes.
- **Reports** — Markdown and HTML (HTML-escaped) with system inventory, volumes, live
  metrics, sorted findings, evidence/impact/counter-evidence/actions, suppressed findings
  and could-not-check list.

## Scope

Ported and tested: the pure core services above, the Health Check rules engine and rule
pack lifecycle, the Event ID knowledge base, theme/color math, and read-only collectors
for the Summary, Processes, Services, Startup, System and Health tabs, plus reports and
navigation metadata.

Not yet ported (the rest of the original app): interactive controls
(process actions, service control, startup toggles, remediation execution, registry change
journal, restore points, quarantine), the remaining 13 tabs' views, collectors and diagnostics
(Events/Event Viewer, Stability, Security, Troubleshoot, Responsiveness, Devices & Drivers,
Windows Health, GPU/Energy & Thermals sensors), CSV logging, remote monitor, tray
hotkey/auto-update, and the full remediation action catalog. Those are the natural next
increments; `tmp-sys` and `tmp-core` are structured so new collectors and services slot in
beside the existing ones and add their metric keys to `tmp-sys::bag::build_metric_bag`.
