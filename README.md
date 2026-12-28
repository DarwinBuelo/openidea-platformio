# PlatformIO for OpenIDEA

An OpenIDEA plugin that brings [PlatformIO Core](https://platformio.org) into the IDE — build, upload, monitor, and manage boards and libraries for embedded projects without leaving the editor or relying on VS Code. It drives the real `pio` binary through a bottom-docked tool window, keyed terminals, and status bar items.

## Features

### Core setup
- **Detect existing Core** — runs the approved `pio` executable directly (`process:pio`), so an existing install on `PATH` (including Homebrew's `/opt/homebrew/bin/pio`) works without shell detection. If `pio` is not on OpenIDEA's `PATH`, choose its executable in **Settings › Plugins › PlatformIO**.
- **Install PlatformIO Core** — downloads the official installer into `~/.platformio`; reuses an existing install if present.
- **Install Python 3** — Homebrew on macOS, apt/dnf/pacman on Linux (optional; uses `process:sh`).
- **Show / Upgrade Core Version** — runs `pio --version` / `pio upgrade`.

### Daily project loop
- **Build**, **Upload**, **Clean**, **Test**, **Check** — run in keyed terminals against the approved `pio` binary, one reusable tab per operation.
- **Upload and Monitor** — uploads, then opens the serial monitor if the upload succeeds.
- **Monitor** — interactive serial monitor in its own terminal tab.
- **Full Clean**, **Run Target…**, **Run any `pio` command** — for everything Core can do.
- **Active environment switcher** — one click, remembered per project; every task passes `-e <env>` explicitly.

### Boards & libraries
- **Add Board** — append an environment to `platformio.ini` via `pio project init -b <board>` (searchable browser over `pio boards`).
- **Detect Board** — uses esptool to identify the connected chip.
- **Add Library** — search and install libraries via `pio lib search` / `pio lib install`.
- **Remove Environment** — delete an `[env:…]` section.

### Code intelligence
- **Update Code Index** — generates `compile_commands.json` (via `pio run -t compiledb`) so the IDE's C/C++ support resolves `#include <Arduino.h>` and library headers. Auto-runs on first view open when missing.

### Project management
- **Set Port** — pick a serial port from `pio device list` (or `auto`), stored per project.
- **New Project** — scaffold a project from a board + framework with sample code.
- **Terminal** — open a shell with `pio` on `PATH` (optional `process:sh`).

## Requirements

- OpenIDEA `^1.4`
- PlatformIO Core — an existing install on `PATH` (for example Homebrew's `/opt/homebrew/bin/pio`) is used directly through `process:pio`; if it is elsewhere, pick its executable in Settings › Plugins. Otherwise it can be installed from the plugin into `~/.platformio`.
- Python 3 only for installing Core (optional)

## Installation

Build the plugin and link it into the IDE:

```sh
cargo test                       # logic, against the SDK's mock host
openidea-plugin build            # → dist/plugin.wasm, validated like an install
openidea-plugin link             # load this folder in the IDE (Settings › Plugins)
```

`plugin.toml` declares the commands, so they appear in Find Action before the code is loaded. Capabilities the code needs are declared there too and approved on install.

## First run

1. Approve the required `process:pio` capability in **Settings › Plugins › PlatformIO**.
2. If PlatformIO Core is already installed (for example with `brew install platformio`), OpenIDEA resolves `pio` on `PATH` and the plugin uses it directly. If it is not on `PATH`, choose `/opt/homebrew/bin/pio` (or your install path) as the executable for `process:pio` in Settings › Plugins › PlatformIO.
3. Otherwise, run **PlatformIO: Install PlatformIO Core**, which downloads the official installer into `~/.platformio`. That needs the optional `process:python3` grant; **Install Python 3** needs the optional `process:sh` grant.

The plugin drives `pio` directly with `process:pio`; it does not need `process:sh` for build, upload, monitor, check, test, or library commands.

## Usage

Feature testing needs a project with a `platformio.ini` open (e.g. `~/Documents/PlatformIO/Projects/c3bridge`). Open the **PlatformIO** tool window (bottom dock) — it lists every tool grouped by category and shows the active environment and status.

- Switch environments with the environment buttons or **Select Environment**.
- Build / Upload / Monitor from the toolbar buttons, status bar, or Find Action.
- Run **Update Code Index** (Code Index button) after building so IntelliSense resolves includes.

## Capabilities

The plugin requests these capabilities (approved on install):

| Capability | Purpose |
|---|---|
| `project.read` / `project.write` | Read/write project files (`platformio.ini`, index files) |
| `process:pio` (required) | Run PlatformIO Core directly; OpenIDEA resolves it from `PATH` or lets you choose its executable in Settings › Plugins |
| `process:python3` (optional) | Install PlatformIO Core from the official installer |
| `process:sh` (optional) | Install Python 3, open the Terminal shell, and run esptool for chip detection |
| `fs.read:~/.platformio` | Read Core's packages/boards and detect a venv install |
| `storage` | Persist active env, port, command history per project |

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