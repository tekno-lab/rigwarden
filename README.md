<p align="center">
  <img src="assets/icon.png" width="96" alt="RigWarden icon">
</p>

<h1 align="center">RigWarden</h1>

<p align="center">
  A lightweight Windows PC monitor: memory, network, graphics, storage and hardware health, with limits you set.<br>
  See <b>what</b> is using your PC, <b>when</b> it happened, and rein it in.
</p>

> RigWarden is the successor to [RamCapper](https://github.com/tekno-lab/ramcapper), rebuilt in **Rust**.
>
> **Coming from RamCapper?** Run RigWarden and it asks the running RamCapper to quit, then copies your history and settings across (the originals are left in place). **Settings → Install** also removes the installed RamCapper and keeps "start with Windows" on if you had it.

## Features

### Memory
- **Live dashboard** – system gauge plus a stacked timeline of the top apps (5 min → 3 days). Hover for exact values at any moment; limiter actions are marked on the timeline. Gaps while RigWarden (or the PC) was off are shown as gaps, not as a line joining the two ends.
- **Per-app view** – processes grouped by executable with icons, trend sparklines, 5-minute change and per-process drill-down. **Optimize now** trims idle memory from every reachable process.
- **Limiter** – set a limit per app (all its processes combined) with one of four actions:
  | Action | What it does |
  |---|---|
  | **Alert** | Logs an event and shows a toast. |
  | **Trim** | Returns the app's idle memory to Windows (safe, app keeps running). |
  | **Hard cap** | Windows enforces a working-set ceiling per process (limit ÷ process count). The app pages instead of growing; no crash. |
  | **Terminate** | Ends the app after it stays over its limit for N checks (2 s each). |
- **Emergency auto-trim** – trims every reachable process when system RAM crosses a threshold you choose.
- **Kill** – end an app (all its processes) straight from the app list.

### Network *(opt-in)*
Four tabs, in plain language:

- **Apps** – which apps are using the network, with **Limit**, **Block** and **End app** beside each. With administrator rights it also shows each app's download and upload speed, busiest first (Windows ETW).
- **Devices** – who else is on your local network, named by what they are (router, phone, smart plug, printer…), with new devices marked. Found by hostname (NetBIOS, mDNS, router DNS), UPnP description, a MAC-vendor database and a light port check. **Rename** any of them.
- **Limits** – apps that are blocked (Windows Firewall rule) or upload-limited (Windows QoS). Both need administrator rights; Windows can't limit download speed natively.
- **All connections** – the technical view: what each app is connected to, on the internet, your network or this PC, with a filter for each connection state (established, listening, time wait…).

### GPU
- **GPU tab** – every graphics card (NVIDIA, AMD, Intel) with live utilization, a 5-minute history chart, video-memory use and engine breakdown (3D, Copy, Video…), plus a table showing **how much of each card every app is using** (usage and VRAM per card). Same sortable / hideable columns. No admin needed.

### Installs *(opt-in)*
- **Install monitor (like IObit's)** – watches Windows' list of installed programs and the installers while they run, and logs every **install, update and removal** with time, version and publisher. Each install gets a **footprint**: the folders, auto-start entries, services, scheduled tasks, Start menu shortcuts and registry keys it added. After an uninstall RigWarden reports **leftovers** that are still on the PC. Browse all installed programs (sortable, hideable columns), open their folders or start their own uninstaller. Everything is read-only – nothing is deleted.

### Health
- **One verdict per part** – each disk, the processor, each graphics card and the battery show **Good / Warning / Problem / Can't measure**, grouped by hardware with Windows event log notes at the bottom, with what was measured, what it should be and what to do.
- **Disks** – NVMe health log and SATA SMART table (wear, bad sectors, temperature, power-on hours), free space and Windows' drive error log. No administrator rights needed.
- **Graphics** – temperature, throttling and driver resets. **Battery** – capacity left compared with new, charge cycles.
- **Optional 5 / 10 minute load tests** – processor (every core, each result checked) and graphics (a Direct3D compute load on the card you pick, every answer checked). Plugged in only, with a Stop button and automatic stop when too hot or when the window is closed.
- **CPU temperature (Intel and AMD Ryzen)** – needs the free, signed [PawnIO](https://pawnio.eu) driver. Nothing is installed unless you press the button, which runs `winget install --id namazso.PawnIO`; reading it needs administrator rights. Without it the processor is judged on speed, test errors and Windows' hardware error log.
- **Progress bar** – shows how far the check is and which part it is on.
- **Shows its criteria** – the page lists what is and isn't tested, and every card has **What is checked** with its exact Warning and Problem limits. RAM is not tested and drives get no surface scan (it reads the health data the drive reports).
- **Limits per processor model** – warnings and the test's automatic stop follow the chip's own maximum (read from Intel chips; by model series for AMD), so a processor built to run at 95 °C is not reported as faulty for doing so. At light load the check watches the temperature for 10 seconds and warns only if it stayed high, not for a brief spike. Tested on a Ryzen 7 4800H laptop; the Intel reading has not been tried on real hardware yet.

### Storage *(opt-in)*
- Scan a drive or folder to see what takes the most space: drill-down folders, largest files, breakdown by file type. Read-only.

### App experience
- **Turn features off** – **Settings → Features** has a switch for Limiter, Network, GPU, Health, Installs, Storage and the stats bar. A feature that is off stops working in the background and is marked *Off* in the menu; turning the Limiter off lifts its hard caps and keeps your rules. Network, Installs and Storage start off. The other Settings tabs are **General**, **Stats bar** and **Install & data**.
- **One page per tab** – sidebar navigation with separate pages for Memory, Limiter, Network, Storage, Events and Settings; live system RAM and RigWarden's own resource use are always visible in the sidebar.
- **Sortable tables with hideable columns** – click a header to sort; the ⋯ menu at the right of a table's header shows or hides columns. Your choices are remembered.
- **Notch stats bar** – a one-line notch that slides down from the top edge of the screen when you minimize the dashboard: RAM % with a live sparkline and used/total, total CPU, GPU usage, live download and upload speed (with icons) and your biggest app. It flashes limiter actions, pulses red when memory is critical, restores the dashboard on click and has a right-click menu. Choose when it shows (whenever the window is hidden / only when minimized / when all apps are minimized or you are on the desktop / always / off) in Settings. Set its opacity, and choose whether it stays visible or **pops out only when the mouse reaches the screen edge** it sits on. Place it on the bottom (just above the taskbar, the default), top, left or right edge – the side positions switch to a vertical dock layout with progress bars.
- **Tray icon** – RigWarden keeps running when you close its window; the notification-area icon opens the dashboard (click) or quits (right-click). Start with `--no-tray` to disable it.
- **Close window vs. Quit** – *Close window* only closes the dashboard (monitoring and limits keep running); *Quit* exits completely.
- **Single instance** – starting RigWarden again, or clicking the tray icon, focuses the open window instead of opening another. A newer version automatically replaces an older one that is still running.
- **Shortcuts** – add RigWarden to the Start menu or desktop from **Settings**, then pin it to the taskbar from there (Windows does not let apps pin themselves).
- **Administrator mode** – restart elevated from the app (UAC prompt) to manage elevated/system processes, see per-app bandwidth and create network limits.
- **Optional installer (like AnyDesk)** – the portable `.exe` works as-is, and **Settings → Install RigWarden** can also install it to `C:\Program Files\RigWarden` with a Start menu entry, optional desktop shortcut and auto-start, plus an "Apps & features" uninstall entry. Your history moves with it (installed copies keep data in `%APPDATA%\RigWarden`). **Uninstall** removes everything and can keep or delete your data.
- **Portable** – single `.exe`, no installer. History and settings live in a folder you choose, which can be moved from Settings.
- **Safe by design** – clipboard owners are never trimmed, critical Windows processes can't be ended, and nothing is reachable from the network: the only listener, on `127.0.0.1`, answers "show yourself" and "quit" for a second copy of the program.

## Quick start

### Download
Grab `RigWarden.exe` from the [Releases](../../releases) page and run it. It opens its own native window (no web browser or web engine); it keeps running in the background (tray icon) until you press **Quit**.

> The executable is not code-signed, so Windows SmartScreen may warn on first run ("More info → Run anyway"). Building it yourself (below) gives you the same program.

## How to compile

**Prerequisites:** Windows 10/11 x64 · [Rust](https://rustup.rs) (stable, MSVC toolchain) · Visual Studio Build Tools with the C++ workload and a Windows SDK.

```bat
build.bat
```

This runs `cargo build --release` and copies the result to **`dist\RigWarden.exe`** (about 14 MB). The vendor database, the icon and the sensor modules are built into the exe.

Run the tests with `cargo test`. Among them, `tests/python_health.json` holds what the Python version answered for a few hundred health-check cases, and the Rust verdicts must match it (regenerate with `python tools/make_fixtures.py <Python RigWarden folder>`).

| Problem | Fix |
|---|---|
| `link.exe` not found | Install the C++ workload in Visual Studio Build Tools. |
| Replacing a running exe fails | Press **Quit** in RigWarden (or run `kill.bat`) first. |

### Regenerating the icon (optional)

The icon source is `assets/icon.svg`. To rebuild `assets/rigwarden.ico` and `assets/icon.png` (needs Python, `pip install pillow` and Microsoft Edge):

```bash
python tools/make_icon.py
```

## Usage

| Command | Effect |
|---|---|
| `RigWarden.exe` | Start (or just show the window if already running). |
| `RigWarden.exe --admin` | Relaunch elevated (UAC prompt). Needed to trim, cap or end elevated/system processes. |
| `RigWarden.exe --data "E:\RigWardenData"` | Use a specific data folder. |
| `RigWarden.exe --no-open` | Run in the background without opening a window. |
| `RigWarden.exe --no-tray` | Don't show the notification-area icon. |
| `RigWarden.exe --install` | Install to Program Files (UAC prompt). Add `--no-desktop`, `--no-startup` to skip those. |
| `RigWarden.exe --uninstall` | Remove an installed copy (also used by Windows' "Apps & features"). `--purge` deletes history and settings. |

You can also restart as administrator and move the data folder from the **Settings** tab.

`kill.bat` stops a running RigWarden.

### Data location

`history.db` (3 days of memory history, events, known devices) and `config.json` (limits and switches) are stored, in order of priority:

1. `--data DIR`
2. `RIGWARDEN_DATA` environment variable
3. the folder saved from **Settings** (pointer in `datadir.txt` next to the exe, or `%APPDATA%\RigWarden`)
4. next to the program

`RIGWARDEN_PORT` changes the local port used to find a copy that is already running (default `8765`).

## How it works

- A sampler thread reads per-process memory (`NtQuerySystemInformation`) every 2 s and stores the top apps in SQLite every 5 s.
- The window is drawn with [egui](https://github.com/emilk/egui) and calls the program's own functions directly. A small server on `127.0.0.1` only answers who is running, "show yourself" and "quit", so a second launch can hand over to the first.
- Trimming uses `EmptyWorkingSet`; hard caps use `SetProcessWorkingSetSizeEx` with the hard-max flag; both are skipped for clipboard-related processes.
- App memory shown is the **working set**, shared pages included, so a trim is visible immediately; an app with many processes therefore reads higher than in Task Manager. RigWarden's own figure is its private working set, as Task Manager shows it.

## Limitations

- Windows only.
- Per-app bandwidth needs administrator rights (it uses an ETW trace); without them only whole-machine throughput and connection counts are shown.
- Without administrator rights, protected and elevated processes can't be trimmed, capped or ended.
- Local-network discovery is a ping sweep of your own `/24` plus the ARP table, so devices that block ping and haven't talked to you recently may not appear.

## Project layout

```
src/main.rs       start-up, single instance          src/server.rs    what the window can ask for and do
src/ui/           the window, one file per page      src/gpuload.rs   graphics load test
src/monitor.rs    sampler, limiter, history          src/procs.rs     processes, memory, CPU, battery
src/net.rs        connections, limits                src/devices.rs   local-network discovery
src/bandwidth.rs  per-app bandwidth (ETW)            src/gpu.rs       GPU counters
src/health.rs     hardware readers, load tests       src/verdicts.rs  health verdicts and decoders
src/installs.rs   install monitor                    src/storage.rs   disk-usage scan
src/pill.rs       notch stats bar (draw.rs: GDI+)    src/tray.rs      tray icon
src/install.rs    installer, shortcuts, auto-start   src/life.rs      quit, restart, data folder
assets/           icons, vendor database, sensor modules
tools/            icon, vendor-database and test-case generators
```

## Antivirus warnings

The optional CPU temperature driver (PawnIO) is not part of RigWarden.exe: it is installed only if you ask for it, from its publisher through winget, and can be removed in Apps & features. A few security products may still dislike hardware-access drivers.

`RigWarden.exe` is an **unsigned** program, and unsigned programs are a common source of antivirus *false positives*. RigWarden also does things monitoring tools legitimately do (trim and end other processes, read per-process network/GPU counters, optionally scan your LAN or add firewall rules), which some heuristics dislike. What it does to stay out of the way:

- **Nothing is persistent unless you choose it.** "Start with Windows" and the installer are opt-in; auto-start is a normal shortcut in your Startup folder (no Run-registry entry), and it can be removed in Settings.
- No executable packing, no scripts with `ExecutionPolicy Bypass`, no simulated key presses; shortcuts are created with the Windows shell API.
- Nothing is sent anywhere (no telemetry, no update checks), and the one local listener takes no commands beyond "show" and "quit".
- The exe has proper file properties and an application manifest that asks for no extra rights. GitHub shows each release file's SHA-256.
- Blocking an app uses Windows Firewall's own interface, and uninstalling runs no helper commands. Only the upload throttle still uses PowerShell, because Windows offers no simple interface for it.

If your antivirus still complains: check that the SHA-256 on the release page matches your download, read or build the source yourself (see *How to compile*), add an exclusion for the exe, and – best of all – report it as a false positive to your vendor (most have a web form). A code-signing certificate is the real long-term fix and is on the wishlist.

## License

The `assets/pawnio` sensor modules are separate, unmodified works by namazso under the **LGPL-2.1-or-later** (licence and source link in that folder).

RigWarden is **source-available, free for non-commercial use**, under the [PolyForm Noncommercial License 1.0.0](LICENSE).

You may use, modify and share it for personal use, learning, research, hobby projects, and non-profit/educational/government organizations. **Commercial use is not permitted** (including use inside a for-profit business, or bundling it into a paid product or service). For a commercial license, please open an issue or contact the author.

Note: because it restricts commercial use, this is not an OSI-approved "open source" license.
