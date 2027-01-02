# Over-the-top Top

otop is a system monitor for the terminal. It shows CPU, memory, GPU, network, disks and processes in one calm screen.

otop uses tgk. tgk draws graphs as pixels behind sharp terminal text. The result looks like a small desktop app inside the terminal.

![otop with the process list](assets/list.png)

The list shows a small CPU graph on each row. Press `Enter` for details, `t` for the tree, `b` for boxes.

| | |
|---|---|
| ![otop with the detail pane open](assets/details.png)<br>The detail pane shows more about one process. | ![otop with the process tree](assets/tree.png)<br>The tree shows which process started which. Fold a branch with `[`. |
| ![otop with boxes sized by CPU](assets/boxes-cpu.png)<br>Boxes by CPU: one box for each program. | ![otop with boxes sized by memory](assets/boxes-memory.png)<br>Boxes by memory. |
| ![otop with the CPU card as a heatmap](assets/heatmap.png)<br>The heatmap shows every core over time. | ![otop with the mouse over a disk](assets/hover.png)<br>Move the mouse over a disk to see its size and speed. |
| ![otop on a light background](assets/light.png)<br>otop takes its colours from the terminal, light or dark. | ![otop with the CPU card as a stacked graph](assets/stacked.png)<br>The stacked graph shows which program used the CPU, also after the program has ended. |

## Requirements

- A terminal that supports the Kitty graphics protocol, for example Ghostty, kitty, herdr.
- Linux.
- Rust 1.100 or later, only to build from source.

## Install

On Arch Linux, install `otop-bin` from the AUR:

    yay -S otop-bin

On other systems, download the archive for your machine from the [releases page](https://github.com/nhumrich/otop/releases). There is one for x86_64 and one for aarch64. Each binary is static and needs no libraries. Unpack it and put `otop` in a folder on your `PATH`:

    tar xzf otop-*.tar.gz
    install -Dm755 otop-*/otop ~/.local/bin/otop

Or build it from source:

    cargo install --path .

## Run

    otop
    otop --interval 500
    otop --demo

## Keys

| Key | Action |
| --- | --- |
| j k, Up Down, PgUp PgDn, Home End | Move the selection |
| Mouse wheel | Scroll the list |
| Click a row | Select the process |
| Click a header | Sort by that column. Click again to reverse. |
| Hover a disk | Show its full mount name, used and total size, space available to users, percent used, and read and write rates. |
| Left Right | Sort by the previous or next column (PID, NAME, COMMAND, USER, THR, CPU, MEM). Hidden columns are skipped. THR shows when the window is 120 columns or wider. In the boxes, they switch between CPU and memory. |
| c m p n | Sort by CPU, memory, PID or name. `c` sorts CPU in the mode you used last. In the boxes, `c` and `m` also change what the box size shows. `p` and `n` do nothing there. |
| C | Sort by CPU and switch between lazy and direct. Lazy ranks by a CPU average with a 10 s time constant, so rows do not jump at each sample. Direct ranks by the current value. The CPU column always shows the current value. The title shows the mode while CPU is the sort. |
| Enter | Open the detail pane for the selected process. Enter on the same process closes it. Enter on another process shows that one. |
| t | Switch between the list and the process tree |
| [ ] | In the tree: fold or unfold the selected branch. `[` on a process with no children folds its parent. |
| b | Switch between the list and the boxes: one box per program. The size is the CPU of all its processes when the sort is CPU, and the memory for every other sort. |
| h | Switch the CPU card between the graph and a heatmap: one row per core, newest at the right |
| s | Switch the CPU card between the graph and a stacked graph of CPU by program. The five programs with the most CPU in the shown time get a band each; the rest are "other". The top of the stack is the total CPU. A legend with the current percent of each band replaces the core bars. A grey band "not recorded" shows time from before otop started. Only one CPU view is active at a time |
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

The card title shows the size: `boxes   memory` or `boxes   cpu`. In CPU mode, a box shows the name, the CPU percent of the program (the sum of its processes, as in the CPU column, with the process count), and its memory. The size uses the lazy CPU average, also when the sort is direct, so boxes do not jump at each sample. `i` changes the percent to a share of one core. Programs that show 0.0 share the "N more" box with programs too small to read. If all programs are idle, the boxes show only that box. In memory mode, programs too small to read share the "N more" box. Memory that processes share counts once for each process, so a program with many processes can look larger than it is. The boxes are view only: keys that act on a process do nothing there, but `c`, `C` and `m` still change the sort, and `←` `→` switch between CPU and memory. `t` goes to the tree.

Each process row has a small CPU graph next to the CPU number. It shows the last 16 samples of that process, newest at the right. Each graph scales to the highest value in its own window. A peak below 10% does not fill the graph, so small changes stay flat. The line turns warm when the CPU is high. A new process starts with an empty graph.

The network card shows the total traffic since boot and the peak download and upload rates since otop started. Recorded history does not count for the peak. When the card is too narrow, otop drops the peak and keeps the scale label.

The default sort is memory, largest first. The detail pane shows the name, PID, state, user, parent, run time, threads, CPU history, memory, disk rates and totals, working directory, and the full command. A dash means the system hides the value. The pane stays open with an "exited" label when the process ends.

## Flags

| Flag | Meaning |
| --- | --- |
| `--interval <ms>` | Sample interval. Default 1000. |
| `--config <file>` | Read settings from this file. An error if the file is missing. |
| `--demo` | Use fake data. |
| `--tree` | Start in the process tree. |
| `--boxes` | Start in the boxes. |
| `--per-core` | Start with CPU as a share of one core. |
| `--heatmap` | Start with the CPU card as a heatmap. |
| `--stacked` | Start with the CPU card as a stacked graph by program. If you also set `--heatmap`, the stacked graph wins. |
| `--record` | Record system load in the background. See [History](#history). Takes no other flag. |
| `--snapshot <file.svg>` | Write one frame as an SVG file and exit. |
| `--size <COLSxROWS>` | Frame size for `--snapshot`. Default 160x45. |
| `--help` | Show help. |
| `--version` | Show the version. |

## Settings file

otop reads `$XDG_CONFIG_HOME/otop/config.toml`. If `XDG_CONFIG_HOME` is not set, it reads `~/.config/otop/config.toml`. Use `--config <file>` to read another file. A missing default file is fine. otop never writes the file. `--demo` and `--snapshot` read it too.

    sort = "mem"       # cpu (lazy), cpu-direct, mem, pid, name, user, threads or command
    reverse = false    # true reverses the normal direction of that sort
    interval = 1000    # 250 to 5000, in milliseconds
    tree = false       # start in the process tree
    boxes = false      # start in the boxes
    per_core = false   # show process CPU as a share of one core
    heatmap = false    # show the CPU card as a heatmap
    stacked = false    # show the CPU card as a stacked graph by program (wins over heatmap)

Flags override the file. An unknown key or a bad value prints the file, the key and the reason, and otop exits with a non-zero code before it draws anything.

## History

The graphs start empty each time you open otop. To open otop with history already there, run the recorder in the background. It is off by default, and it costs nothing when it is off.

The recorder takes one sample each second and keeps the last 10 minutes of:

- CPU, in total and for each core
- memory
- GPU load
- network download and upload rates

The recorder lets an idle second GPU sleep. For that it reads an idle GPU less often, so it can miss the first seconds of load on it.

It does not record processes or disks. The file is `$XDG_RUNTIME_DIR/otop/history`. It has a fixed size, about 80 KB on a machine with 24 threads. It is in memory, only you can read it, and it is gone when you log out or restart.

With the AUR package, turn the recorder on for your user:

    systemctl --user enable --now otop-record

With another install, copy `otop-record.service` from the archive (in the source it is in `systemd/`) and put the path of your `otop` in it first:

    mkdir -p ~/.config/systemd/user
    sed "s|/usr/bin/otop|$(command -v otop)|" otop-record.service > ~/.config/systemd/user/otop-record.service
    systemctl --user daemon-reload
    systemctl --user enable --now otop-record

After an update of otop, run `systemctl --user restart otop-record`. To turn the recorder off, run `systemctl --user disable --now otop-record`. Without systemd, start `otop --record` in any other way.

otop reads the file once, when it starts. Time with no recording, such as sleep, shows as a gap in the graphs. In the heatmap a gap looks the same as an idle core. How far back you see depends on the sample interval and the width of the card: at 1 s, a card 100 columns wide shows a little over 3 minutes. `--demo` does not use the file.

## License

MIT. See [LICENSE](LICENSE).
