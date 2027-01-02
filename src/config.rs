//! Optional settings file. otop reads it and never writes it.

use std::path::{Path, PathBuf};

use crate::ui::state::{CpuView, SortKey, State};

const SORT_NAMES: &str = "cpu, cpu-direct, mem, pid, name, user, threads or command";

pub const KEYS: [&str; 8] = ["sort", "reverse", "interval", "tree", "boxes", "per_core", "heatmap", "stacked"];

#[derive(Debug, Default, PartialEq)]
pub struct Config {
    pub sort: Option<SortKey>,
    /// `sort = "cpu-direct"`: rank CPU by the current value, not the smoothed one.
    pub cpu_direct: bool,
    pub reverse: bool,
    pub interval: Option<u32>,
    pub tree: bool,
    pub boxes: bool,
    pub per_core: bool,
    pub heatmap: bool,
    pub stacked: bool,
}

/// `$XDG_CONFIG_HOME/otop/config.toml`, else `~/.config/otop/config.toml`.
/// An empty variable counts as unset, as the XDG spec says.
pub fn default_path(xdg: Option<&str>, home: Option<&str>) -> Option<PathBuf> {
    let base = match (xdg.filter(|v| !v.is_empty()), home.filter(|v| !v.is_empty())) {
        (Some(x), _) => PathBuf::from(x),
        (None, Some(h)) => Path::new(h).join(".config"),
        (None, None) => return None,
    };
    Some(base.join("otop").join("config.toml"))
}

/// A missing file is fine unless the user named it with `--config`.
pub fn load(path: &Path, required: bool) -> Result<Config, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => parse(&text, path),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !required => Ok(Config::default()),
        Err(e) => Err(format!("{}: cannot read: {e}", path.display())),
    }
}

pub fn parse(text: &str, path: &Path) -> Result<Config, String> {
    let at = path.display();
    let table: toml::Table = toml::from_str(text).map_err(|e| format!("{at}: {}", e.to_string().trim_end()))?;
    let mut out = Config::default();
    for (key, value) in &table {
        let bad = |want: &str| format!("{at}: key `{key}`: {want}, found {}", value.type_str());
        match key.as_str() {
            "sort" => {
                let name = value.as_str().ok_or_else(|| bad("expected a string"))?;
                out.sort = Some(sort_key(name).ok_or_else(|| {
                    format!("{at}: key `sort`: unknown value \"{name}\", expected {SORT_NAMES}")
                })?);
                out.cpu_direct = name == "cpu-direct";
            }
            "reverse" => out.reverse = value.as_bool().ok_or_else(|| bad("expected true or false"))?,
            "tree" => out.tree = value.as_bool().ok_or_else(|| bad("expected true or false"))?,
            "boxes" => out.boxes = value.as_bool().ok_or_else(|| bad("expected true or false"))?,
            "per_core" => out.per_core = value.as_bool().ok_or_else(|| bad("expected true or false"))?,
            "heatmap" => out.heatmap = value.as_bool().ok_or_else(|| bad("expected true or false"))?,
            "stacked" => out.stacked = value.as_bool().ok_or_else(|| bad("expected true or false"))?,
            "interval" => {
                let ms = value.as_integer().ok_or_else(|| bad("expected a whole number of milliseconds"))?;
                let ms = u32::try_from(ms).ok().filter(|ms| (250..=5000).contains(ms));
                out.interval = Some(ms.ok_or_else(|| format!("{at}: key `interval`: must be from 250 to 5000 (ms)"))?);
            }
            other => {
                return Err(format!("{at}: unknown key `{other}`, expected one of: {}", KEYS.join(", ")));
            }
        }
    }
    Ok(out)
}

fn sort_key(name: &str) -> Option<SortKey> {
    match name {
        "cpu" | "cpu-direct" => Some(SortKey::Cpu),
        "mem" | "memory" => Some(SortKey::Mem),
        "pid" => Some(SortKey::Pid),
        "name" => Some(SortKey::Name),
        "user" => Some(SortKey::User),
        "threads" => Some(SortKey::Threads),
        "command" => Some(SortKey::Command),
        _ => None,
    }
}

/// Sets the start state. The caller applies flags afterwards, so flags win.
pub fn apply(config: &Config, state: &mut State) {
    if let Some(key) = config.sort {
        state.sort = key;
        state.desc = key.default_desc();
    }
    state.cpu_lazy = !config.cpu_direct;
    if config.reverse {
        state.desc = !state.desc;
    }
    state.tree = config.tree;
    state.boxes = config.boxes;
    state.per_core = config.per_core;
    state.cpu_view = if config.stacked {
        CpuView::Stacked
    } else if config.heatmap {
        CpuView::Heatmap
    } else {
        CpuView::Graph
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(text: &str) -> Result<Config, String> {
        parse(text, Path::new("/x/otop/config.toml"))
    }

    #[test]
    fn empty_file_gives_defaults() {
        assert_eq!(p("").unwrap(), Config::default());
    }

    #[test]
    fn reads_every_key() {
        let c = p("sort = \"cpu\"\nreverse = true\ninterval = 500\ntree = true\nboxes = true\nper_core = true\nheatmap = true\nstacked = true\n").unwrap();
        assert_eq!(
            c,
            Config { sort: Some(SortKey::Cpu), cpu_direct: false, reverse: true, interval: Some(500), tree: true, boxes: true, per_core: true, heatmap: true, stacked: true }
        );
    }

    #[test]
    fn cpu_is_lazy_and_cpu_direct_is_not() {
        let mut s = State::new(1000);
        apply(&p("sort = \"cpu\"").unwrap(), &mut s);
        assert!(s.sort == SortKey::Cpu && s.cpu_lazy);
        apply(&p("sort = \"cpu-direct\"").unwrap(), &mut s);
        assert!(s.sort == SortKey::Cpu && !s.cpu_lazy);
        apply(&p("sort = \"mem\"").unwrap(), &mut s);
        assert!(s.cpu_lazy, "other sorts keep the default");
        assert!(p("sort = \"x\"").unwrap_err().contains("cpu-direct"));
    }

    #[test]
    fn command_is_a_sort_name() {
        assert_eq!(p("sort = \"command\"").unwrap().sort, Some(SortKey::Command));
        assert!(p("sort = \"x\"").unwrap_err().contains("command"));
    }

    #[test]
    fn threads_is_a_sort_name() {
        assert_eq!(p("sort = \"threads\"").unwrap().sort, Some(SortKey::Threads));
        assert!(p("sort = \"x\"").unwrap_err().contains("threads"));
    }

    #[test]
    fn unknown_key_names_file_and_key() {
        let e = p("colour = 3").unwrap_err();
        assert!(e.contains("/x/otop/config.toml") && e.contains("unknown key `colour`") && e.contains("per_core"), "{e}");
    }

    #[test]
    fn stacked_beats_heatmap_when_both_are_set() {
        let mut st = State::new(1000);
        apply(&p("heatmap = true\nstacked = true\n").unwrap(), &mut st);
        assert_eq!(st.cpu_view, CpuView::Stacked);
        apply(&p("heatmap = true\n").unwrap(), &mut st);
        assert_eq!(st.cpu_view, CpuView::Heatmap);
        apply(&p("").unwrap(), &mut st);
        assert_eq!(st.cpu_view, CpuView::Graph);
    }

    #[test]
    fn bad_values_name_file_and_key() {
        for (text, key) in [
            ("sort = \"size\"", "sort"),
            ("sort = 3", "sort"),
            ("reverse = \"yes\"", "reverse"),
            ("tree = 1", "tree"),
            ("per_core = \"x\"", "per_core"),
            ("heatmap = 1", "heatmap"),
            ("stacked = 1", "stacked"),
            ("interval = 10", "interval"),
            ("interval = 99999", "interval"),
            ("interval = -5", "interval"),
            ("interval = 1.5", "interval"),
            ("interval = \"fast\"", "interval"),
        ] {
            let e = p(text).unwrap_err();
            assert!(e.contains("/x/otop/config.toml") && e.contains(&format!("`{key}`")), "{text}: {e}");
        }
    }

    #[test]
    fn syntax_error_names_the_file() {
        let e = p("sort = ").unwrap_err();
        assert!(e.starts_with("/x/otop/config.toml: "), "{e}");
    }

    #[test]
    fn xdg_wins_then_home_and_empty_counts_as_unset() {
        let t = |x, h| default_path(x, h).map(|p| p.display().to_string());
        assert_eq!(t(Some("/c"), Some("/h")).as_deref(), Some("/c/otop/config.toml"));
        assert_eq!(t(None, Some("/h")).as_deref(), Some("/h/.config/otop/config.toml"));
        assert_eq!(t(Some(""), Some("/h")).as_deref(), Some("/h/.config/otop/config.toml"));
        assert_eq!(t(None, None), None);
    }

    #[test]
    fn missing_file_is_fine_unless_required() {
        let path = Path::new("/nonexistent-dir-for-otop-test/config.toml");
        assert_eq!(load(path, false).unwrap(), Config::default());
        assert!(load(path, true).unwrap_err().contains("/nonexistent-dir-for-otop-test/config.toml"));
    }

    #[test]
    fn boxes_key_parses_and_applies() {
        assert!(p("boxes = true").unwrap().boxes);
        assert!(!p("").unwrap().boxes);
        assert!(p("boxes = \"yes\"").unwrap_err().contains("`boxes`"));
        let mut s = State::new(1000);
        apply(&Config { boxes: true, ..Config::default() }, &mut s);
        assert!(s.boxes);
    }

    #[test]
    fn apply_sets_sort_direction_and_modes() {
        let mut s = State::new(1000);
        apply(&Config { sort: Some(SortKey::Name), reverse: true, tree: true, ..Config::default() }, &mut s);
        assert_eq!(s.sort, SortKey::Name);
        assert_eq!(s.desc, !SortKey::Name.default_desc());
        assert!(s.tree && !s.per_core);
        let mut d = State::new(1000);
        apply(&Config::default(), &mut d);
        assert_eq!((d.sort, d.desc), (SortKey::Mem, true));
    }
}
