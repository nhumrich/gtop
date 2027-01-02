mod collect;
mod config;
mod history;
mod sample;
mod ui;

use std::process::ExitCode;
use std::time::{Duration, Instant};

use ui::state::{Action, CpuView, Hit, Input, State};
use ui::theme::{Rgb, Theme};

/// Rates and per-core load need two samples, so the second one comes early.
const WARM_UP: Duration = Duration::from_millis(250);

const HELP: &str = "otop - a clean system monitor for terminals with Kitty graphics

Usage: otop [options]

Options:
  --interval <ms>        sample interval, 250 to 5000 (default 1000)
  --config <file>        read settings from this file
                         (default: $XDG_CONFIG_HOME/otop/config.toml
                          or ~/.config/otop/config.toml)
  --demo                 use fake data
  --snapshot <file.svg>  write one frame as SVG and exit
  --size <COLSxROWS>     size for --snapshot (default 160x45)
  --tree                 start in the process tree
  --boxes                start in the treemap (by CPU or memory, as the sort)
  --per-core             show process CPU as a share of one core
  --heatmap              show the CPU card as a per-core heatmap
  --stacked              show the CPU card as stacked CPU by program (wins over --heatmap)
  --record               record the last 10 minutes of CPU, memory, GPU and
                         network in the background, for the graphs to start with
  --details              open the detail pane of the first row in --snapshot
  --help                 show this help
  --version              show the version

Settings file keys: sort, reverse, interval, tree, boxes, per_core, heatmap, stacked.
Flags override the file.

Press ? in the app for the keys.";

struct Args {
    interval: Option<u32>,
    config: Option<String>,
    demo: bool,
    snapshot: Option<String>,
    size: (u16, u16),
    details: bool,
    tree: bool,
    boxes: bool,
    per_core: bool,
    heatmap: bool,
    stacked: bool,
}

enum Parsed {
    Run(Args),
    Record,
    Exit(String),
}

fn parse_args(args: &[String]) -> Result<Parsed, String> {
    let mut out = Args { interval: None, config: None, demo: false, snapshot: None, size: (160, 45), details: false, tree: false, boxes: false, per_core: false, heatmap: false, stacked: false };
    if args.iter().any(|a| a == "--record") {
        return if args.len() == 1 { Ok(Parsed::Record) } else { Err("--record takes no other option".to_owned()) };
    }
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let mut value = |name: &str| it.next().cloned().ok_or_else(|| format!("{name} needs a value"));
        match arg.as_str() {
            "--help" | "-h" => return Ok(Parsed::Exit(HELP.to_owned())),
            "--version" | "-V" => return Ok(Parsed::Exit(format!("otop {}", env!("CARGO_PKG_VERSION")))),
            "--demo" => out.demo = true,
            "--details" => out.details = true,
            "--tree" => out.tree = true,
            "--boxes" => out.boxes = true,
            "--per-core" => out.per_core = true,
            "--heatmap" => out.heatmap = true,
            "--stacked" => out.stacked = true,
            "--interval" => {
                let v = value("--interval")?;
                let ms: u32 = v.parse().map_err(|_| format!("bad interval: {v}"))?;
                out.interval = Some(ms.clamp(250, 5000));
            }
            "--config" => {
                out.config = Some(value("--config")?);
            }
            "--snapshot" => out.snapshot = Some(value("--snapshot")?),
            "--size" => {
                let v = value("--size")?;
                let (c, r) = v.split_once('x').ok_or_else(|| format!("bad size: {v}"))?;
                out.size = (
                    c.parse().map_err(|_| format!("bad size: {v}"))?,
                    r.parse().map_err(|_| format!("bad size: {v}"))?,
                );
            }
            other => return Err(format!("unknown option: {other}")),
        }
    }
    Ok(Parsed::Run(out))
}

/// Fake or live data behind one interface.
#[allow(clippy::large_enum_variant)]
enum Source {
    Demo(ui::demo::Demo),
    Live(Box<collect::Collector>),
}

impl Source {
    fn sample(&mut self) -> &sample::Snapshot {
        match self {
            Self::Demo(d) => d.sample(),
            Self::Live(c) => c.sample(),
        }
    }

    /// The first sample, after the recorded history if there is one.
    fn first_sample(&mut self, interval_ms: u32) -> &sample::Snapshot {
        match self {
            Self::Demo(d) => d.sample(),
            Self::Live(c) => {
                c.sample();
                let next = history::now_ms() + WARM_UP.as_millis() as i64;
                let runtime = std::env::var_os("XDG_RUNTIME_DIR");
                let rows = history::load(runtime.as_deref(), &c.machine(), next, interval_ms);
                c.insert_history(&rows)
            }
        }
    }

    fn details(&mut self, pid: u32, start: Option<u64>) -> Option<sample::Details> {
        match self {
            Self::Demo(d) => d.details(pid).filter(|d| start.is_none_or(|s| s == d.start)),
            Self::Live(c) => c.details(pid, start),
        }
    }

    fn kill(&self, pid: u32, start: u64, force: bool) -> Result<(), String> {
        match self {
            Self::Demo(_) => Ok(()),
            Self::Live(_) => collect::kill(pid, start, force),
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let parsed = match parse_args(&args) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("otop: {e}\nTry --help.");
            return ExitCode::from(2);
        }
    };
    let result = match parsed {
        Parsed::Exit(text) => {
            println!("{text}");
            Ok(())
        }
        Parsed::Record => history::record(std::env::var_os("XDG_RUNTIME_DIR").as_deref()),
        Parsed::Run(args) => match settings(&args) {
            Ok(config) => match &args.snapshot {
                Some(path) => write_snapshot(&args, &config, path),
                None => run(&args, &config),
            },
            Err(e) => Err(e),
        },
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("otop: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Reads the settings file before the screen changes, so an error prints to a normal terminal.
fn settings(args: &Args) -> Result<config::Config, String> {
    let env = |name| std::env::var(name).ok();
    match &args.config {
        Some(path) => config::load(std::path::Path::new(path), true),
        None => match config::default_path(env("XDG_CONFIG_HOME").as_deref(), env("HOME").as_deref()) {
            Some(path) => config::load(&path, false),
            None => Ok(config::Config::default()),
        },
    }
}

/// File first, then flags, so a flag wins.
fn initial_state(args: &Args, config: &config::Config) -> State {
    let mut state = State::new(args.interval.or(config.interval).unwrap_or(1000));
    config::apply(config, &mut state);
    state.tree |= args.tree;
    state.boxes |= args.boxes;
    state.per_core |= args.per_core;
    if args.stacked {
        state.cpu_view = CpuView::Stacked;
    } else if args.heatmap && state.cpu_view != CpuView::Stacked {
        state.cpu_view = CpuView::Heatmap;
    }
    state
}

/// The demo has 360 samples before the first one. They go to the program history too, so the stacked view
/// is full at once.
fn source(args: &Args, state: &mut State) -> Source {
    if args.demo {
        Source::Demo(ui::demo::Demo::observed(false, &mut |snap| state.record_programs(snap)))
    } else {
        Source::Live(Box::default())
    }
}

/// After recorded history, the next live sample replaces the first one, so its programs must not take a place.
fn record_first(state: &mut State, snap: &sample::Snapshot, demo: bool) {
    if demo || snap.cpu.usage.values().len() <= 1 {
        state.record_programs(snap);
    }
}

fn write_snapshot(args: &Args, config: &config::Config, path: &str) -> Result<(), String> {
    let mut state = initial_state(args, config);
    let mut src = source(args, &mut state);
    let mut snap = src.first_sample(state.interval_ms).clone();
    state.smooth_cpu(&snap, 0.0);
    record_first(&mut state, &snap, args.demo);
    // Live CPU needs a real interval. The demo has none, so it takes enough samples to fill the row graphs.
    if args.demo {
        for _ in 0..ui::state::CPU_TRAIL {
            snap = src.sample().clone();
            state.smooth_cpu(&snap, 1.0);
            state.record_programs(&snap);
        }
    } else {
        std::thread::sleep(WARM_UP);
        snap = src.sample().clone();
        state.smooth_cpu(&snap, WARM_UP.as_secs_f32());
        state.record_programs(&snap);
    }
    if args.details {
        state.update(Input::Enter, &snap);
        service(&mut src, &mut state);
    }
    let fit = ui::table_fit(args.size.0, args.size.1, &snap, state.pane.is_some());
    state.set_boxes_room(fit.boxes);
    state.set_page(fit.page);
    state.set_columns(fit.sorts);
    let theme = Theme::new(None, None);
    let scene = ui::render(&snap, &state, args.size, (20, 40), &theme);
    let svg = ui::svg::to_svg(&scene, &theme)?;
    std::fs::write(path, svg).map_err(|e| format!("cannot write {path}: {e}"))
}

/// Reads `/proc` details at once when the state asks for them.
fn service(src: &mut Source, state: &mut State) {
    if let Some((pid, start)) = state.take_refresh() {
        let details = src.details(pid, start);
        state.set_details(pid, details);
    }
}

fn rgb(c: tgk::Rgba8) -> Rgb {
    Rgb(c.r, c.g, c.b)
}

fn to_tgk(c: Rgb) -> tgk::Rgba8 {
    tgk::Rgba8::opaque(c.0, c.1, c.2)
}

fn input_from_key(key: &tgk::term::KeyEvent) -> Option<Input> {
    if key.kind == tgk::term::KeyKind::Release {
        return None;
    }
    let ctrl = key.modifiers.contains(tgk::term::Modifiers::CTRL);
    let typed = || {
        let from_text = key.text.as_deref().and_then(|t| {
            let mut chars = t.chars();
            chars.next().filter(|_| chars.next().is_none())
        });
        from_text.or(key.shifted.filter(|_| key.modifiers.contains(tgk::term::Modifiers::SHIFT))).or(key.base)
    };
    match &key.key {
        tgk::term::Key::Char(c) if ctrl => Some(Input::Ctrl(c.to_ascii_lowercase())),
        tgk::term::Key::Char(c) => {
            let ch = typed().unwrap_or(*c);
            Some(Input::Char(if ch == '=' { '+' } else { ch }))
        }
        tgk::term::Key::Escape => Some(Input::Esc),
        tgk::term::Key::Enter => Some(Input::Enter),
        tgk::term::Key::Backspace => Some(Input::Backspace),
        tgk::term::Key::Up => Some(Input::Up),
        tgk::term::Key::Down => Some(Input::Down),
        tgk::term::Key::Left => Some(Input::Left),
        tgk::term::Key::Right => Some(Input::Right),
        tgk::term::Key::PageUp => Some(Input::PageUp),
        tgk::term::Key::PageDown => Some(Input::PageDown),
        tgk::term::Key::Home => Some(Input::Home),
        tgk::term::Key::End => Some(Input::End),
        tgk::term::Key::Keypad(tgk::term::KeypadKey::Add) => Some(Input::Char('+')),
        tgk::term::Key::Keypad(tgk::term::KeypadKey::Subtract) => Some(Input::Char('-')),
        _ => None,
    }
}

fn run(args: &Args, config: &config::Config) -> Result<(), String> {
    // Ctrl+C must reach the app, so it stops being copy-or-quit.
    let shortcuts = tgk::Shortcuts { copy: None, ..tgk::Shortcuts::default() };
    let options = tgk::Options::default()
        .dynamic_resolution(tgk::DynamicResolution::Off)
        .shortcuts(shortcuts);
    let mut app = tgk::App::open(options).map_err(|e| e.to_string())?;
    let result = event_loop(&mut app, args, config);
    let closed = app.close().map_err(|e| e.to_string());
    result.and(closed)
}

fn event_loop(app: &mut tgk::App, args: &Args, config: &config::Config) -> Result<(), String> {
    let err = |e: tgk::AppError| e.to_string();
    let surface = app
        .add_surface(
            tgk::DisplayMode::Fullscreen { chrome_rows: 0 },
            tgk::SurfaceOptions::default().interactive(true),
            None,
        )
        .map_err(err)?;
    let mut state = initial_state(args, config);
    let mut src = source(args, &mut state);
    let mut snap = src.first_sample(state.interval_ms).clone();
    state.smooth_cpu(&snap, 0.0);
    record_first(&mut state, &snap, args.demo);
    let mut last_sample = Instant::now();
    let mut next_sample = last_sample + WARM_UP;
    let mut scene: Option<ui::Scene> = None;
    // Last pointer cell, to find what lies under it again after a new frame.
    let mut pointer: Option<(u16, u16)> = None;
    app.request_redraw(surface).map_err(err)?;

    loop {
        let step = app.next(Some(next_sample.min(state.notice.as_ref().map_or(next_sample, |n| n.until)))).map_err(err)?;
        let now = Instant::now();
        let mut dirty = false;
        let mut action = Action::None;
        let (cols, rows, cell) = geometry(app, surface);
        match step {
            tgk::Step::Exit(_) => return Ok(()),
            tgk::Step::Timeout => {}
            tgk::Step::Event(event) => match event {
                tgk::Event::Redraw(_) | tgk::Event::Resized(_) => dirty = true,
                tgk::Event::Input(_, tgk::InputEvent::Key(key)) => {
                    if let Some(input) = input_from_key(&key) {
                        action = state.update(input, &snap);
                        service(&mut src, &mut state);
                        dirty = true;
                    }
                }
                tgk::Event::Input(_, tgk::InputEvent::Wheel(w)) if w.delta_y != 0 => {
                    let lines = (w.delta_y / cell.1.max(1) as i32).clamp(-5, 5);
                    let lines = if lines == 0 { w.delta_y.signum() } else { lines };
                    action = state.update(Input::Wheel(lines), &snap);
                    service(&mut src, &mut state);
                    dirty = true;
                }
                tgk::Event::Input(_, tgk::InputEvent::Pointer(p)) => {
                    if let tgk::PointerKind::Press(tgk::term::MouseButton::Left) = p.kind {
                        let hit = scene.as_ref().and_then(|s| {
                            let col = (p.position.x / cell.0.max(1)) as u16;
                            let row = (p.position.y / cell.1.max(1)) as u16;
                            s.hit_at(col, row)
                        });
                        pointer = Some(((p.position.x / cell.0.max(1)) as u16, (p.position.y / cell.1.max(1)) as u16));
                        if let Some(hit) = hit.filter(|h| !matches!(h, Hit::Disk(_))) {
                            action = state.update(Input::Click(hit), &snap);
                            service(&mut src, &mut state);
                            dirty = true;
                        }
                    } else if matches!(p.kind, tgk::PointerKind::Move) {
                        let over = scene.as_ref().and_then(|s| {
                            s.hit_at((p.position.x / cell.0.max(1)) as u16, (p.position.y / cell.1.max(1)) as u16)
                        });
                        let shape = if matches!(over, Some(Hit::Header(_)) | Some(Hit::Row(_))) {
                            tgk::PointerShape::Pointer
                        } else {
                            tgk::PointerShape::Default
                        };
                        let _ = app.set_pointer_shape(surface, shape);
                        pointer = Some(((p.position.x / cell.0.max(1)) as u16, (p.position.y / cell.1.max(1)) as u16));
                        // A frame costs milliseconds, so only a change of the hovered disk redraws.
                        let before = state.hover.clone();
                        state.update(Input::Hover(over), &snap);
                        dirty |= state.hover != before;
                    } else if matches!(p.kind, tgk::PointerKind::Leave) {
                        pointer = None;
                        dirty |= state.hover.take().is_some();
                    }
                }
                _ => {}
            },
            _ => {}
        }

        match action {
            Action::None => {}
            Action::Quit => return Ok(()),
            Action::Kill { pid, start, name, force } => {
                let signal = if force { "KILL" } else { "TERM" };
                let (text, ok) = match src.kill(pid, start, force) {
                    Ok(()) => (format!("sent {signal} to {} ({pid})", ui::format::clean(&name)), true),
                    Err(e) => (e, false),
                };
                state.set_notice(text, ok, now + Duration::from_secs(4));
                dirty = true;
            }
        }

        if now >= next_sample {
            if !state.paused {
                snap = src.sample().clone();
                state.smooth_cpu(&snap, now.duration_since(last_sample).as_secs_f32());
                state.record_programs(&snap);
                last_sample = now;
                state.update(Input::Tick, &snap);
                service(&mut src, &mut state);
                dirty = true;
            }
            next_sample = now + Duration::from_millis(u64::from(state.interval_ms));
        }
        if state.expire(now) {
            dirty = true;
        }
        if dirty {
            let fit = ui::table_fit(cols, rows, &snap, state.pane.is_some());
            state.set_boxes_room(fit.boxes);
            state.set_page(fit.page);
            state.set_columns(fit.sorts);
            state.refit(&snap);
            let caps = app.capabilities();
            let theme = Theme::new(caps.background.map(rgb), caps.foreground.map(rgb));
            let mut built = ui::render(&snap, &state, (cols, rows), cell, &theme);
            // The disks may have moved under a still pointer, so look again; the second frame settles it.
            let under = pointer.and_then(|(c, r)| built.hit_at(c, r));
            let before = state.hover.clone();
            state.update(Input::Hover(under), &snap);
            if state.hover != before {
                built = ui::render(&snap, &state, (cols, rows), cell, &theme);
            }
            present(app, surface, &built).map_err(err)?;
            scene = Some(built);
        }
    }
}

fn geometry(app: &tgk::App, surface: tgk::SurfaceId) -> (u16, u16, (u32, u32)) {
    let (cols, rows) = app.surface_cells(surface).map_or((0, 0), |c| (c.cols, c.rows));
    let cell = app.cell_size().map_or((10, 20), |c| (c.width_px, c.height_px));
    (cols, rows, cell)
}

fn present(app: &mut tgk::App, surface: tgk::SurfaceId, scene: &ui::Scene) -> Result<(), tgk::AppError> {
    let size = tgk::PixelSize::new(scene.pixmap.width(), scene.pixmap.height());
    if size.width == 0 || size.height == 0 {
        return Ok(());
    }
    let mut buffer = tgk::FrameBuffer::new(size, tgk::PixelFormat::Rgba8, tgk::AlphaMode::Premultiplied);
    buffer.pixels_mut().copy_from_slice(scene.pixmap.data());
    buffer.damage_mut().set_rect(tgk::PixelRect::from_size(size));

    let layer = app.text();
    layer.clear();
    for run in &scene.text {
        let mut style = tgk::TextStyle::new().fg(to_tgk(run.style.fg));
        if run.style.bold {
            style = style.with(tgk::TextAttributes::BOLD);
        }
        layer.print(run.col, run.row, &run.text, style);
    }
    app.present(surface, tgk::FrameHandle::owned(buffer))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn parses_flags() {
        let Ok(Parsed::Run(a)) = parse_args(&args(&["--demo", "--interval", "100", "--size", "80x24"])) else {
            panic!("should parse");
        };
        assert!(a.demo);
        assert_eq!(a.interval, Some(250));
        assert_eq!(a.size, (80, 24));
    }

    #[test]
    fn record_is_a_mode_of_its_own() {
        assert!(matches!(parse_args(&args(&["--record"])), Ok(Parsed::Record)));
        assert!(parse_args(&args(&["--record", "--demo"])).is_err());
        assert!(parse_args(&args(&["--interval", "500", "--record"])).is_err());
        assert!(HELP.contains("--record"));
    }

    fn run_args(list: &[&str]) -> Args {
        match parse_args(&args(list)) {
            Ok(Parsed::Run(a)) => a,
            _ => panic!("should parse"),
        }
    }

    #[test]
    fn config_flag_takes_a_path() {
        assert_eq!(run_args(&["--config", "/tmp/c.toml"]).config.as_deref(), Some("/tmp/c.toml"));
        assert!(parse_args(&args(&["--config"])).is_err());
    }

    #[test]
    fn flags_override_the_file() {
        let file = config::Config { interval: Some(2000), tree: true, per_core: false, ..config::Config::default() };
        let s = initial_state(&run_args(&[]), &file);
        assert_eq!((s.interval_ms, s.tree, s.per_core), (2000, true, false));
        let s = initial_state(&run_args(&["--interval", "500", "--per-core"]), &file);
        assert_eq!((s.interval_ms, s.per_core), (500, true));
    }

    #[test]
    fn heatmap_comes_from_the_flag_or_the_file() {
        let off = config::Config::default();
        assert_eq!(initial_state(&run_args(&[]), &off).cpu_view, CpuView::Graph);
        assert_eq!(initial_state(&run_args(&["--heatmap"]), &off).cpu_view, CpuView::Heatmap);
        let file = config::Config { heatmap: true, ..config::Config::default() };
        assert_eq!(initial_state(&run_args(&[]), &file).cpu_view, CpuView::Heatmap);
    }

    #[test]
    fn a_first_sample_that_will_be_replaced_adds_no_programs() {
        let mut snap = sample::Snapshot::default();
        snap.cpu.usage.push(10.0);
        let recorded = |snap: &sample::Snapshot, demo| {
            let mut state = State::new(1000);
            record_first(&mut state, snap, demo);
            state.programs.len()
        };
        assert_eq!(recorded(&snap, false), 1, "no recorded history: the first sample stays");
        snap.cpu.usage.push(20.0);
        assert_eq!(recorded(&snap, false), 0, "the next sample replaces it");
        assert_eq!(recorded(&snap, true), 1, "the demo keeps every sample");
    }

    #[test]
    fn stacked_comes_from_the_flag_or_the_file_and_wins_over_heatmap() {
        let off = config::Config::default();
        assert_eq!(initial_state(&run_args(&["--stacked"]), &off).cpu_view, CpuView::Stacked);
        assert_eq!(initial_state(&run_args(&["--stacked", "--heatmap"]), &off).cpu_view, CpuView::Stacked);
        let file = config::Config { stacked: true, ..config::Config::default() };
        assert_eq!(initial_state(&run_args(&[]), &file).cpu_view, CpuView::Stacked);
        assert_eq!(initial_state(&run_args(&["--heatmap"]), &file).cpu_view, CpuView::Stacked);
        let heat = config::Config { heatmap: true, ..config::Config::default() };
        assert_eq!(initial_state(&run_args(&["--stacked"]), &heat).cpu_view, CpuView::Stacked);
    }

    #[test]
    fn boxes_flag_starts_in_boxes_and_beats_the_file() {
        assert!(run_args(&["--boxes"]).boxes);
        assert!(!run_args(&[]).boxes);
        assert!(initial_state(&run_args(&["--boxes"]), &config::Config::default()).boxes);
        let file = config::Config { boxes: true, ..config::Config::default() };
        assert!(initial_state(&run_args(&[]), &file).boxes);
        assert!(HELP.contains("--boxes") && HELP.contains("boxes"));
    }

    #[test]
    fn rejects_bad_input() {
        assert!(parse_args(&args(&["--nope"])).is_err());
        assert!(parse_args(&args(&["--interval"])).is_err());
        assert!(parse_args(&args(&["--size", "80"])).is_err());
    }
}
