# gtop

gtop is a system monitor for the terminal. It shows CPU, memory, GPU, network, disks and processes in one calm screen.

gtop uses tgk. tgk draws graphs as pixels behind sharp terminal text. The result looks like a small desktop app inside the terminal.

![gtop with the process list](assets/list.png)

The detail pane shows more about one process:

![gtop with the detail pane open](assets/details.png)

The tree shows which process started which:

![gtop with the process tree](assets/tree.png)

## Requirements

- A terminal that supports the Kitty graphics protocol, for example Ghostty or kitty.
- Linux.
- Rust 1.100 or later, only to build from source.

## Install

Download the archive for your machine from the [releases page](https://github.com/nhumrich/gtop/releases). There is one for x86_64 and one for aarch64. Each binary is static and needs no libraries. Unpack it and put `gtop` in a folder on your `PATH`:

    tar xzf gtop-*.tar.gz
    install -Dm755 gtop-*/gtop ~/.local/bin/gtop

Or build it from source:

    cargo install --path .

## Run

    gtop
    gtop --interval 500
    gtop --demo

## Keys

| Key | Action |
| --- | --- |
| j k, Up Down, PgUp PgDn, Home End | Move the selection |
| Mouse wheel | Scroll the list |
| Click a row | Select the process |
| Click a header | Sort by that column. Click again to reverse. |
| Left Right | Sort by the previous or next column (PID, NAME, COMMAND, USER, THR, CPU, MEM). Hidden columns are skipped. THR shows when the window is 120 columns or wider. |
| c m p n | Sort by CPU, memory, PID or name. `c` sorts CPU in the mode you used last. |
| C | Sort by CPU and switch between lazy and direct. Lazy ranks by a CPU average with a 10 s time constant, so rows do not jump at each sample. Direct ranks by the current value. The CPU column always shows the current value. The title shows the mode while CPU is the sort. |
| Enter | Open the detail pane for the selected process. Enter on the same process closes it. Enter on another process shows that one. |
| t | Switch between the list and the process tree |
| [ ] | In the tree: fold or unfold the selected branch. `[` on a process with no children folds its parent. |
| i | Show process CPU as a share of the whole machine or of one core (can pass 100) |
| / | Filter. Enter keeps the filter. Esc clears it. |
| x | Send TERM to the selected process (asks first) |
| X | Send KILL to the selected process (asks first) |
| Space | Pause or resume |
| + - | Longer or shorter sample interval (250 ms to 5 s) |
| ? | Show help |
| Esc | Close the open window, then the filter input, then the detail pane, then clear the filter, then quit |
| q, Ctrl+C | Quit |

In the tree, each child sits under its parent and the siblings follow the active sort. A folded branch shows `+N`, the count of hidden processes. Its CPU and MEM are its own values. With a filter, the tree shows the matches and their parents (dimmed). Folds do not hide a match. The CPU column header reads CORE% in per-core mode. The CPU card does not change.

The default sort is memory, largest first. The detail pane shows the name, PID, state, user, parent, run time, threads, CPU history, memory, disk rates and totals, working directory, and the full command. A dash means the system hides the value. The pane stays open with an "exited" label when the process ends.

## Flags

| Flag | Meaning |
| --- | --- |
| `--interval <ms>` | Sample interval. Default 1000. |
| `--config <file>` | Read settings from this file. An error if the file is missing. |
| `--demo` | Use fake data. |
| `--tree` | Start in the process tree. |
| `--per-core` | Start with CPU as a share of one core. |
| `--snapshot <file.svg>` | Write one frame as an SVG file and exit. |
| `--size <COLSxROWS>` | Frame size for `--snapshot`. Default 160x45. |
| `--help` | Show help. |
| `--version` | Show the version. |

## Settings file

gtop reads `$XDG_CONFIG_HOME/gtop/config.toml`. If `XDG_CONFIG_HOME` is not set, it reads `~/.config/gtop/config.toml`. Use `--config <file>` to read another file. A missing default file is fine. gtop never writes the file. `--demo` and `--snapshot` read it too.

    sort = "mem"       # cpu (lazy), cpu-direct, mem, pid, name, user, threads or command
    reverse = false    # true reverses the normal direction of that sort
    interval = 1000    # 250 to 5000, in milliseconds
    tree = false       # start in the process tree
    per_core = false   # show process CPU as a share of one core

Flags override the file. An unknown key or a bad value prints the file, the key and the reason, and gtop exits with a non-zero code before it draws anything.

## Release

Set `version` in `Cargo.toml`, run `cargo build` to update `Cargo.lock`, and commit. Then push a tag with the same version:

    git tag v0.1.0
    git push origin main v0.1.0

GitHub Actions tests and builds the binaries, then creates the release.

## License

MIT. See [LICENSE](LICENSE).
