# AGENTS.md

## What this is

Task Manager Plus is a Windows system monitor and diagnostics app written in Rust. It has a
desktop GUI (`taskmanager-plus-gui`, egui/eframe), a CLI (`taskmanager-plus`), a pure-logic
core library, and Windows system collectors.

## Commands

```bash
cargo build --release            # release CLI + GUI binaries in target/release
cargo test --workspace           # all unit, integration and CLI tests
cargo clippy --workspace --all-targets -- -D warnings
cargo run --release -p tmp-gui -- --data-dir %TEMP%\taskmanager-rs-demo
cargo run --release -p tmp-cli -- health --plain-english --verbose
```

The CLI and GUI both accept `--data-dir <dir>` to isolate settings away from
`%AppData%\TaskManagerPlus` (use this in scripts and tests). `--json` works on every CLI
command. `--portable` stores settings next to the executable.

## Layout

- `crates/tmp-core` — pure logic, no Windows calls: `formatting`, `csv`, `color`, `theme`,
  `rules` (engine + model), `health_history`, `event_kb`, `paths`, `read_only`. Bundled
  JSON/text resources live in `crates/tmp-core/resources` and are embedded with
  `include_str!`.
- `crates/tmp-sys` — Windows collectors: `processes`, `services` (SCM APIs), `startup`
  (registry + Startup folders), `system` (registry, disks, NTFS dirty bit), `sampler`
  (live metrics), `bag` (builds the rule metric bag plus the unavailable-metric set).
- `crates/tmp-cli` — `taskmanager-plus` binary, Markdown/HTML report rendering, CLI tests.
- `crates/tmp-gui` — `taskmanager-plus-gui` egui app; pure testable state lives in
  `src/state.rs`, the egui view in `src/main.rs`.

## Conventions

- Degrade to unknown, never fabricate. If a collector has no data source (thermal sensors,
  hard-fault rate, adapter errors, SMART health, driver count, multiple-AV), omit the metric
  key and add it to the unavailable set from `tmp-sys::bag::build_metric_bag`. Rules touching
  it show under "Could not check". Keep new metrics consistent with this.
- Rules engine semantics live in `tmp-core/src/rules`: condition trees (`all`/`any`/`not`),
  case-insensitive `MetricBag`, composite rules via `finding.<id>.fired`, sustained rules via
  `HistorySnapshot`, aggregate leaves via an `AggregateFn` provider, overrides in
  `rules-overrides.json`, suppressions in `suppressions.json`. Tests are in
  `tmp-core/tests/rules_engine.rs`; add behavior tests there when changing evaluation.
- GUI navigation is defined once in `tmp-gui/src/state.rs` (`GROUPS`, `NavState`) and tested
  there. Tabs without a real view show the placeholder view; keep the placeholder honest
  instead of rendering fake data.
- Theme colors come from `tmp-core/src/theme.rs` (seven families, saturation 0–2,
  color-blind-safe alert triples). Every family must pass WCAG AA in `theme validate`.
- Persisted state paths go through `tmp-core::paths::AppPaths`; writes use atomic temp-file
  rename and the reparse-point guard in `paths.rs`.
- No C#/.NET, XAML or PowerShell app code lives in this repo. Release binaries are built by
  `.github/workflows/release.yml` on `v*` tags; CI runs tests, clippy and a release build.

## Graphify knowledge graph

- Keep the repo's `graphify-out/` knowledge graph present and up to date. If `graphify-out/`
  is missing or empty, run the graphify skill to create it; if it exists, run its incremental
  update after code changes (`graphify update .`). `graphify-out/` is gitignored and is never
  committed.

## Finishing work

- Keep this `AGENTS.md` current; if a `CLAUDE.md` exists, update it to match this file.
- Ensure tests and Clippy pass locally before committing.
- As the last step of every task, refresh graphify, commit and push the finished changes to
  GitHub, then watch the triggered GitHub Actions runs and fix any failures before reporting
  done.
