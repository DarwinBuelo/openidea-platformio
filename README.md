# PlatformIO for OpenIDEA

An OpenIDEA plugin that brings [PlatformIO Core](https://platformio.org) into the IDE — build, upload, monitor, and manage boards and libraries for embedded projects without leaving the editor or relying on VS Code. It drives the real `pio` binary through a bottom-docked tool window, keyed terminals, and status bar items.

## Features

### Core setup
- **Install Python 3** — Homebrew on macOS, apt/dnf/pacman on Linux.
- **Install PlatformIO Core** — downloads the official installer into `~/.platformio`; reuses an existing install if present.
- **Show / Upgrade Core Version** — runs `pio --version` / `pio upgrade`.
- Runs Core through the system `python3` (on `PATH`). On Linux/macOS it uses `sh`; on Windows it automatically selects the first installed executable in priority order: MSYS2 Bash, PowerShell 7 (`pwsh`), Windows PowerShell 5.1 (`powershell.exe`), then CMD (`cmd.exe`).

### Daily project loop
- **Build**, **Upload**, **Clean**, **Test**, **Check** - execute immediately in keyed terminals against the approved `pio` binary, using the shell's non-interactive command invocation.
- **Upload and Monitor** — uploads, then opens the serial monitor if the upload succeeds.
- **Monitor** — interactive serial monitor in its own terminal tab.
- **Full Clean**, **Run Target…**, **Run any `pio` command** — for everything Core can do.
- **Active environment switcher** — one click, remembered per project; every task passes `-e <env>` explicitly.

### Boards & libraries
- **Add Board** — append an environment to `platformio.ini` via `pio project init -b <board>` (searchable browser over `pio boards`).
- **Detect Board** - matches connected USB devices against installed board definitions' USB IDs, suggests candidates, and asks before adding or activating an environment; when detection is inconclusive, offers configured boards from `platformio.ini` plus a separate Browse all boards option.
- **Add Library** — search and install libraries via `pio lib search` / `pio lib install`.
- **Remove Environment** — delete an `[env:…]` section.

### Code intelligence
- **Update Code Index** — generates `compile_commands.json` (via `pio run -t compiledb`) so the IDE's C/C++ support resolves `#include <Arduino.h>` and library headers. Auto-runs on first view open when missing.

### Project management
- **Set Port** — pick a serial port from `pio device list` (or `auto`), stored per project.
- **New Project** — scaffold a project from a board + framework with sample code.
- **Terminal** - open a shell with `pio` on `PATH`; the tool window's shell selector offers `sh` on Linux/macOS and the detected Windows shells (`MSYS2`, `pwsh`, `powershell`, `cmd.exe`, `Cygwin`).
- **Shell selection** - automatic by default using the Windows priority above; an explicit choice is persisted globally and unavailable choices fall back to the next automatic choice.

## Requirements

- OpenIDEA `^1.4`
- Python 3 (installable from the plugin if missing)
- PlatformIO Core (installable from the plugin into `~/.platformio`)

## Installation

Build the plugin and link it into the IDE:

```sh
cargo test                       # logic, against the SDK's mock host
openidea-plugin build            # → dist/plugin.wasm, validated like an install
openidea-plugin link             # load this folder in the IDE (Settings › Plugins)
```

`plugin.toml` declares the commands, so they appear in Find Action before the code is loaded. Capabilities the code needs are declared there too and approved on install.

## First run

1. If Python 3 is missing, run **PlatformIO: Install Python 3** first (Homebrew on macOS, apt/dnf/pacman on Linux).
2. Run **PlatformIO: Install PlatformIO Core**, which downloads the official installer into `~/.platformio`.
3. Approve `process:python3` and the shell grant for your platform (`process:sh` on Linux/macOS, `process:cmd.exe` on Windows; `process:powershell.exe`, `process:pwsh.exe` or `process:bash.exe` for alternate shells) in Settings › Plugins.

The plugin runs Core through the system `python3` (on `PATH`). Shell grants are optional because they are platform-specific; only the shell you use for Monitor, tasks, and the integrated Terminal needs to be approved. Build/Upload/Clean/Test still run through the selected shell, so approve that shell if prompted. On Windows, approving `process:cmd.exe` also lets shell discovery detect MSYS2 and Cygwin; without it PowerShell and PowerShell 7 are still detected directly.

## Usage

Feature testing needs a project with a `platformio.ini` open (e.g. `~/Documents/PlatformIO/Projects/c3bridge`). Open the **PlatformIO** tool window (bottom dock) — it lists every tool grouped by category and shows the active environment and status.

- Switch environments with the environment buttons or **Select Environment**.
- Build / Upload / Monitor from the toolbar buttons, status bar, or Find Action.
- Pick the shell with the **Shell** selector in the tool window. Choose **Automatic** to return to the detected priority order; the tool-window picker takes precedence over the `shell` setting once used.
- Run **Update Code Index** (Code Index button) after building so IntelliSense resolves includes.

## Capabilities

The plugin requests these capabilities (approved on install):

| Capability | Purpose |
|---|---|
| `project.read` / `project.write` | Read/write project files (`platformio.ini`, index files) |
| `process:python3` | Run Core through the system Python (required) |
| `process:sh` | Default shell on Linux/macOS (optional, platform-specific) |
| `process:cmd.exe` | Default shell on Windows (optional, platform-specific) |
| `process:powershell.exe` / `process:pwsh.exe` | Windows PowerShell / PowerShell 7 terminal choices when selected (optional) |
| `process:bash.exe` | Detected MSYS2 / Cygwin terminal choices when selected (optional) |
| `fs.read:~/.platformio` | Detect an existing Core install (required) |
| `storage` | Persist active env, port, command history per project (required) |

## Development

- Language: Rust, compiled to WebAssembly (`wasm32-wasip2`).
- SDK: `openidea-plugin` (pinned to tag `v0.1.45`).
- Pure logic is kept separate from host calls so it can be unit tested natively with `cargo test`.
- Manifest: `plugin.toml` (commands, views, file icons, capabilities).

## Notes

- The tool window icon uses the official PlatformIO mark copied from the VS Code extension. Before publishing anywhere, check PlatformIO's brand terms or swap in an original mark; the extension is Apache-2.0, which allows copying the file with attribution but grants no right to the PlatformIO trademark.
- `publish = false` — not published to a registry; install locally via `openidea-plugin link`.

## License

This plugin's own source code is licensed under the Apache License, Version 2.0
(see [LICENSE](LICENSE)). Upstream components retain their own licenses:
PlatformIO Core and its toolchains/packages are Apache-2.0, and the PlatformIO
mark copied into `icons/platformio.svg` is used with attribution under the
extension's Apache-2.0 terms (the PlatformIO trademark itself is not granted).