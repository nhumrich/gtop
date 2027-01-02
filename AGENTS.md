# AGENTS.md

This file provides guidance to coding agents when working with code in this repository.

otop is a system monitor for the terminal, for Linux only. It needs a terminal with the Kitty graphics protocol. The crate, binary and GitHub repo are named `otop`; the local folder can still be named `gtop`.

## Commands

    cargo clippy --locked --all-targets -- -D warnings    # CI fails on any warning
    cargo test --locked
    cargo test ui::tree                                   # one module
    cargo test collapse_of_a_reused_pid_is_ignored        # one test
    cargo test --release -- --ignored --nocapture         # timing of sampling and rendering

The code is not formatted with default `rustfmt` settings. Do not run `cargo fmt` on it: it rewrites lines you did not change.

The app needs an interactive terminal, so `cargo run` fails in a tool shell. To see a frame, write a snapshot and convert it:

    cargo run --release -- --demo --size 160x45 --snapshot /tmp/f.svg </dev/null
    rsvg-convert /tmp/f.svg -o /tmp/f.png

To make the README screenshots again, run `scripts/screenshots.sh`. It needs `rsvg-convert` and Python with Pillow, and it writes `assets/*.png` from the clean demo data.

Add `--tree`, `--boxes`, `--heatmap`, `--per-core` or `--details` to choose the view. Without `--demo` the snapshot shows the real processes of this machine, so do not publish it.

## Architecture

Data moves one way: `Source` (live `collect::Collector` or fake `ui::demo::Demo`) → `sample::Snapshot` → `ui::render(snapshot, state, size, cell, theme)` → `Scene` → `present` in `main.rs`, or `ui::svg` for snapshots.

- `main.rs` is the only file that talks to the terminal; `ui/` uses `tgk` only to measure text. It changes tgk events to `state::Input`, runs the returned `state::Action` (quit, kill), and owns the timer.
- `collect.rs` does all reads of `/proc`, `/sys` and `sysinfo`. Process refresh is split over threads because it is the slowest part. A missing source must not stop the others.
- `history.rs` is `otop --record`: it writes a ring of samples to `$XDG_RUNTIME_DIR/otop/history`, and the live source loads it before the first frame. Treat the file as untrusted input. If you change what a slot holds, raise `VERSION`. A missing sample is NaN, and graphs leave it empty.
- `sample.rs` is plain data with no I/O, so tests can build any state.
- `ui/state.rs` is pure: `State::update(Input, &Snapshot) -> Action`. It cannot read `/proc`. When it needs process details it sets a refresh request, and `service` in `main.rs` reads them and gives them back with `set_details`.
- `ui/layout.rs` decides where each card goes and never draws. `ui/panels.rs` has one function for each card. The table card also shows `detail`, `tree` and `boxes`.

A `Scene` has two layers: a `tiny-skia` pixmap for shapes, and text runs on the cell grid that the terminal prints over it. It also holds the click areas (`hits`); the last one added wins.

### Rules that span files

- **Size data goes to the state before each render.** `ui::table_fit` computes the page size, visible sort columns and room for the boxes. Both `event_loop` and `write_snapshot` pass these to `State`. If you add a value that depends on the size, add it in both.
- **A process is a pid plus its start time.** The kernel reuses pids. Kill, folds, CPU averages and details all compare `start`.
- **Text runs must not overlap, leave the screen or hold control characters.** Tests in `ui/mod.rs` render at many sizes to check this. Add new views to them. The `Canvas` text functions clean their input; text that skips them needs `format::clean`.
- **All colours come from `Theme`**, which derives them from the terminal background and foreground. Check light and dark.
- **A new start option** needs changes in `parse_args`, `HELP` and `initial_state` (`main.rs`), `KEYS`, `parse` and `apply` (`config.rs`), and the README tables. Flags override the file.
- **A new key** needs changes in `State::update`, the help window and footer (`panels.rs`), and the README.

## Release

Set the version in `Cargo.toml`, build so that `Cargo.lock` changes too, commit, then push a tag `vX.Y.Z`. `.github/workflows/release.yml` fails if the tag and the version differ. It tests, builds static musl binaries for x86_64 and aarch64, makes the GitHub release, then updates the AUR package `otop-bin` with `.github/scripts/aur-update.sh`. Tags with a hyphen skip the AUR.

The archive names are used by the release workflow, the AUR script and the PKGBUILD in the AUR repo. Change them together.
