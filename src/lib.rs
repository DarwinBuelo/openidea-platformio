//! PlatformIO for OpenIDEA: one tool window listing everything the plugin does,
//! driving PlatformIO Core through keyed terminals and the approved `pio` binary.

mod boards;
mod ini;
mod shell;
mod tools;

use openidea_plugin::views::{Body, Button, View, ViewEvent, Viewport, Views};
use openidea_plugin::{Error, Invocation, NotificationLevel, PickItem, Plugin, host, register_plugin};

const VIEW: &str = "platformio";

/// Runs the plugin's own installed PlatformIO Core (in ~/.platformio) through
/// the system python3, which is on PATH and needs no path prompt. The grant is
/// on python3 only; Core itself is invoked by absolute path inside the shim.
fn pio_args(root: &str, args: &[String]) -> Vec<String> {
    let platform = shell::Platform::from_root(root);
    let mut v = vec!["-c".to_string(), shell::python_shim(platform)];
    v.extend(args.iter().cloned());
    v
}

/// Returns the first installed PlatformIO Core executable for the host
/// platform, checking both `penv/bin` and `penv/Scripts`.
fn existing_pio_path(root: &str) -> Option<String> {
    let platform = shell::Platform::from_root(root);
    shell::find_pio(shell::DEFAULT_CORE_DIR, platform, |path| {
        host::fs::stat(path).is_ok()
    })
}

/// The installed Core executable, or the conventional platform default when
/// discovery finds nothing yet.
fn pio_path_for(root: &str) -> String {
    let platform = shell::Platform::from_root(root);
    existing_pio_path(root).unwrap_or_else(|| shell::default_pio_path(shell::DEFAULT_CORE_DIR, platform))
}

/// Reusable interactive shell with both PlatformIO virtualenv directories on
/// PATH, using the requested shell.
#[allow(dead_code)]
fn pio_terminal_shell_for(root: &str, selected: shell::Shell) -> host::Command {
    let platform = shell::Platform::from_root(root);
    host::Command {
        program: selected.program().to_string(),
        args: selected.interactive_args(platform),
        env: Vec::new(),
    }
}

/// Default interactive shell wrapper used when no selection is needed.
#[allow(dead_code)]
fn pio_terminal_shell(root: &str) -> host::Command {
    let platform = shell::Platform::from_root(root);
    pio_terminal_shell_for(root, platform.default_shell())
}

/// Keyed terminals are reused by key without comparing commands, so alternate
/// shells get their own key to ensure commands run through the chosen shell.
fn pio_terminal_key_for(platform: shell::Platform, selected: shell::Shell) -> String {
    if selected == platform.default_shell() {
        "pio".to_string()
    } else {
        format!("pio:{}", selected.id())
    }
}

#[allow(dead_code)]
fn pio_terminal_key(root: &str, selected: shell::Shell) -> String {
    pio_terminal_key_for(shell::Platform::from_root(root), selected)
}

/// Opens a keyed terminal running a shell command directly. PlatformIO commands
/// use the shell's non-interactive command arguments (no injected text and no
/// manual Enter); Monitor and the Terminal command use the interactive form.
fn open_shell_session(
    key: &str,
    title: &str,
    selected: shell::Shell,
    executable: Option<&str>,
    args: Vec<String>,
) -> Result<String, Error> {
    // Prefer the discovered executable's absolute path. If the host has only the
    // declared `process:<program>` grant, fall back to that declared name (the
    // host then launches its approved pinned binary).
    if let Some(path) = executable.filter(|path| !path.eq_ignore_ascii_case(selected.program())) {
        let command = host::Command {
            program: path.to_string(),
            args: args.clone(),
            env: Vec::new(),
        };
        match host::open_terminal_session(key, title, &command) {
            Ok(id) => return Ok(id),
            Err(Error::Denied(_)) | Err(Error::NotFound(_)) | Err(Error::Failed(_)) => {}
            Err(error) => return Err(error),
        }
    }
    let command = host::Command {
        program: selected.program().to_string(),
        args,
        env: Vec::new(),
    };
    host::open_terminal_session(key, title, &command)
}

/// Runs a one-shot command through the platform's default shell.
fn run_shell(root: &str, command: &str) -> Result<openidea_plugin::ProcessOutput, Error> {
    let platform = shell::Platform::from_root(root);
    let selected = platform.default_shell();
    host::run_process(selected.program(), &selected.command_args(command), None)
}

/// Finds a program on PATH using the platform shell's native lookup command.
fn locate_command(root: &str, program: &str) -> Option<String> {
    let platform = shell::Platform::from_root(root);
    let command = match platform.default_shell() {
        shell::Shell::Sh => format!("command -v {program}"),
        _ => format!("where {program}"),
    };
    let out = run_shell(root, &command).ok()?;
    if out.status != Some(0) {
        return None;
    }
    let path = out.stdout.lines().next().unwrap_or("").trim();
    if path.is_empty() {
        None
    } else {
        Some(path.to_string())
    }
}

/// Command written into the PlatformIO terminal for the requested shell.
fn pio_command_path_for(root: &str, selected: shell::Shell) -> String {
    selected.command_path(&pio_path_for(root))
}

/// Default command path wrapper used when no selection is needed.
#[allow(dead_code)]
fn pio_command_path(root: &str) -> String {
    let platform = shell::Platform::from_root(root);
    pio_command_path_for(root, platform.default_shell())
}

/// Detects the host platform and installed Windows shells by actually invoking
/// `cmd.exe`, rather than inferring the operating system from the project path.
/// A successfully launched `cmd.exe` means the host is Windows; otherwise it is
/// treated as Unix (Linux/macOS).
fn detect_host_shells() -> (shell::Platform, Vec<shell::DetectedShell>) {
    let probe = shell::windows_shell_probe_command();
    let out = host::run_process(
        shell::Shell::Cmd.program(),
        &shell::Shell::Cmd.command_args(&probe),
        None,
    );
    match out {
        Ok(out) => (
            shell::Platform::Windows,
            shell::parse_shell_probe_output(shell::Platform::Windows, &out.stdout),
        ),
        Err(_) => (shell::Platform::Unix, Vec::new()),
    }
}

/// Detects installed alternate shells for the shell-selection UI.
#[allow(dead_code)]
fn detect_available_shells(_root: &str) -> Vec<shell::DetectedShell> {
    detect_host_shells().1
}

const SHELL_STORAGE_KEY: &str = "shell";
const SHELL_SETTING_KEY: &str = "shell";
const SHELL_AUTO: &str = "auto";

fn explicit_shell_choice(value: Option<String>) -> Option<String> {
    value
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty() && !v.eq_ignore_ascii_case(SHELL_AUTO))
}

/// The user's global shell selection. The plugin storage value is updated by
/// the picker; the declared `shell` setting can supply an initial choice.
fn stored_shell_choice() -> Option<String> {
    explicit_shell_choice(host::storage::get(SHELL_STORAGE_KEY).ok().flatten())
        .or_else(|| explicit_shell_choice(host::setting_string(SHELL_SETTING_KEY)))
}

/// Resolves the shell to use for a project: the saved choice when available,
/// otherwise the first installed shell by automatic priority.
fn selected_shell_and_path(_root: &str) -> (shell::Platform, shell::Shell, Option<String>) {
    let (platform, detected) = detect_host_shells();
    let stored = stored_shell_choice();
    let (selected, path) =
        shell::resolve_shell_with_path(platform, &detected, stored.as_deref());
    (platform, selected, path)
}

#[allow(dead_code)]
fn selected_shell_for(root: &str) -> shell::Shell {
    selected_shell_and_path(root).1
}

/// Shell picker state: available choices and the resolved selected shell.
fn shell_picker_state(_root: Option<&str>) -> (shell::Platform, Vec<shell::Shell>, shell::Shell) {
    let (platform, detected) = detect_host_shells();
    let available = shell::available_shells(platform, &detected);
    let stored = stored_shell_choice();
    let selected = shell::resolve_shell(platform, &detected, stored.as_deref());
    (platform, available, selected)
}

fn persist_shell_choice(_ctx: &Invocation, value: &str) -> Result<(), Error> {
    let (platform, detected) = detect_host_shells();
    let selected = shell::resolve_shell(platform, &detected, Some(value));
    host::storage::set(SHELL_STORAGE_KEY, selected.id())?;
    host::refresh_view(VIEW);
    Ok(())
}

#[derive(Default)]
pub struct Main;

impl Plugin for Main {
    fn activate(&mut self, _ctx: &openidea_plugin::Context) -> Result<(), Error> {
        // Owned terminal completions need no `events` capability.
        let _ = host::subscribe(openidea_plugin::EventKind::TerminalExited);
        Ok(())
    }

    fn run_command(
        &mut self,
        id: &str,
        ctx: &Invocation,
        _arg: Option<&str>,
    ) -> Result<Option<String>, Error> {
        self.execute(id, ctx).map_err(explain)
    }

    fn handle_events(&mut self, events: &[openidea_plugin::Event], _ctx: &Invocation) {
        for event in events {
            let Some(exited) = event.terminal_exited() else { continue };
            if exited.key == "monitor" || exited.key == "pio" || exited.key.starts_with("pio:") {
                // OpenIDEA hides the terminal tool window when its last tab exits;
                // bring this plugin's pane back instead of leaving the bottom dock
                // collapsed. The terminal session itself has already ended.
                let _ = host::reveal_view(VIEW);
            }
        }
    }
}

impl Views for Main {
    fn render(
        &mut self,
        _view: &str,
        _viewport: Option<Viewport>,
        ctx: &Invocation,
    ) -> Result<View, Error> {
        // Resolve project + ini.
        let (project, root, ini, saved) = match ctx.project() {
            Some(p) => match p.root() {
                Ok(r) => match p.read_file("platformio.ini") {
                    Ok(t) => (Some(p), Some(r.clone()), Some(ini::parse(&t)), saved_env(&r)),
                    Err(_) => (Some(p), Some(r), None, None),
                },
                Err(_) => (Some(p), None, None, None),
            },
            None => (None, None, None, None),
        };

        // Auto-generate the code index (compile_commands.json) on first view
        // open, so include paths are available without manual steps.
        if let (Some(p), Some(r)) = (&project, &root) {
            let flag = format!("compiledb:{}", r);
            let clangd_missing = p.read_file(".clangd").is_err();
            let cc_missing = p.read_file("compile_commands.json").is_err();
            if clangd_missing || cc_missing {
                let _task = host::begin_task("Indexing project", true);
                let env = active_env(p, r);
                let mut cargs = vec!["run".to_string()];
                if !env.is_empty() {
                    cargs.push("-e".to_string());
                    cargs.push(env.clone());
                }
                cargs.push("-t".to_string());
                cargs.push("compiledb".to_string());
                let out = p.run_process("python3", &pio_args(&r, &cargs), None);
                if let Ok(o) = out {
                    if o.status == Some(0) {
                        write_clangd_config(p);
                        let _ = host::storage::set(&flag, "1");
                    }
                }
            }
        }

        let active_name = match (&project, &root, &ini) {
            (Some(_p), Some(_r), Some(i)) => i.active(saved.as_deref()).map(|e| e.name.clone()),
            _ => None,
        };
        let active_env_obj = match (&ini, &active_name) {
            (Some(i), Some(n)) => i.envs.iter().find(|e| e.name == *n).cloned(),
            _ => None,
        };
        let active_env_name = active_name.clone().unwrap_or_default();
        let has_env = active_env_obj.is_some();
        let env_count = ini.as_ref().map(|i| i.envs.len()).unwrap_or(0);

        // Build an HTML board-details view (themed).
        // Build an HTML board-details view (themed). Single scroll container
        // inside the iframe so there's no double scrollbar with the panel.
        let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");

        let env_buttons = match &ini {
            Some(i) => i
                .envs
                .iter()
                .map(|e| {
                    let active = active_name.as_deref() == Some(e.name.as_str());
                    format!(
                        r#"<button class="env{}" data-env="{}">{}</button>"#,
                        if active { " active" } else { "" },
                        esc(&e.name),
                        esc(&e.name)
                    )
                })
                .collect::<Vec<_>>()
                .join(""),
            None => String::new(),
        };

        let (_shell_platform, shell_choices, selected_shell) =
            shell_picker_state(root.as_deref());
        let shell_options = shell_choices
            .iter()
            .map(|choice| {
                let selected = if *choice == selected_shell { " selected" } else { "" };
                format!(
                    r#"<option value="{id}"{selected}>{label}</option>"#,
                    id = esc(choice.id()),
                    label = esc(choice.label()),
                )
            })
            .collect::<String>();

        let board_details_html = match &active_env_obj {
            Some(e) => {
                let info = board_info(e.platform.as_deref().unwrap_or(""), e.board());
                let mut rows: Vec<(String, String)> = Vec::new();
                rows.push(("Environment".to_string(), e.name.clone()));
                rows.push(("Board".to_string(), e.board().to_string()));
                if let Some(info) = &info {
                    if !info.name.is_empty() {
                        rows.push(("Board name".to_string(), info.name.clone()));
                    }
                    if !info.mcu.is_empty() {
                        rows.push(("MCU".to_string(), info.mcu.clone()));
                    }
                    if !info.vendor.is_empty() {
                        rows.push(("Vendor".to_string(), info.vendor.clone()));
                    }
                }
                if let Some(p) = &e.platform {
                    if !p.is_empty() {
                        rows.push(("Platform".to_string(), p.clone()));
                    }
                }
                if let Some(f) = &e.framework {
                    if !f.is_empty() {
                        rows.push(("Framework".to_string(), f.clone()));
                    }
                }
                if let Some(s) = &e.monitor_speed {
                    if !s.is_empty() {
                        rows.push(("Baud rate".to_string(), format!("{} baud", s)));
                    }
                }
                let rows_html: String = rows
                    .iter()
                    .map(|(k, v)| {
                        format!(
                            r#"<div class="row"><span class="k">{}</span><span class="v">{}</span></div>"#,
                            esc(k),
                            esc(v)
                        )
                    })
                    .collect();
                format!(
                    r#"<div class="board"><div class="title">Active board</div>{}</div>"#,
                    rows_html
                )
            }
            None => r#"<div class="board"><div class="title">No environment</div><div class="row"><span class="v">Add a board to create an environment.</span></div></div>"#.to_string(),
        };

        let status = match ctx.project() {
            None => "No project is open".to_string(),
            Some(_) => match &ini {
                None => "No platformio.ini at the project root".to_string(),
                Some(i) if i.envs.is_empty() => "No [env:…] sections — add a board to create one".to_string(),
                Some(_) => {
                    let a = active_env_name.clone();
                    let a = if a.is_empty() { "—".to_string() } else { a };
                    format!("{} · {} environment{}", a, env_count, if env_count == 1 { "" } else { "s" })
                }
            },
        };

        // Board browser modal (searchable list of all boards).
        let board_browser_open = root
            .as_ref()
            .map(|r| {
                host::storage::get(&format!("board-browser:{}", r))
                    .ok()
                    .flatten()
                    .as_deref()
                    == Some("1")
            })
            .unwrap_or(false);
        let modal_boards: Vec<boards::Board> = if board_browser_open {
            if let Some(p) = &project {
                match p.run_process("python3", &pio_args(root.as_deref().unwrap_or(""), &["boards".to_string(), "--json-output".to_string()]), None) {
                    Ok(out) if out.status == Some(0) => boards::parse_boards(&out.stdout),
                    _ => Vec::new(),
                }
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };
        let modal_items: String = modal_boards
            .iter()
            .map(|b| {
                format!(
                    r#"<div class="board-item" data-id="{id}" data-search="{id} {name} {platform}">{label}</div>"#,
                    id = esc(&b.id),
                    name = esc(&b.name),
                    platform = esc(&b.platform),
                    label = esc(&format!("{} — {}", b.id, b.name))
                )
            })
            .collect();
        let modal_html = if board_browser_open {
            format!(
                r#"<div class="modal-backdrop"><div class="modal-card"><div style="display:flex;justify-content:space-between;align-items:center;margin-bottom:8px"><strong>Boards</strong><button id="board-close">✕</button></div><input id="board-search" type="text" placeholder="Search boards…" /><div class="modal-list">{items}</div></div></div>"#,
                items = modal_items
            )
        } else {
            String::new()
        };

        // Library browser modal.
        let lib_browser_open = root
            .as_ref()
            .map(|r| {
                host::storage::get(&format!("lib-browser:{}", r))
                    .ok()
                    .flatten()
                    .as_deref()
                    == Some("1")
            })
            .unwrap_or(false);
        let lib_query = if lib_browser_open {
            root.as_ref()
                .and_then(|r| host::storage::get(&format!("lib-query:{}", r)).ok().flatten())
                .unwrap_or_default()
        } else {
            String::new()
        };
        let lib_results_json = if lib_browser_open {
            root.as_ref()
                .and_then(|r| host::storage::get(&format!("lib-results:{}", r)).ok().flatten())
                .unwrap_or_else(|| "[]".to_string())
        } else {
            "[]".to_string()
        };
        let lib_items: String = {
            let mut out = String::new();
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&lib_results_json) {
                if let Some(arr) = val.as_array() {
                    for item in arr {
                        let name = item.get("name").and_then(|v| v.as_str()).unwrap_or("");
                        let owner = item.get("ownername").and_then(|v| v.as_str()).unwrap_or("");
                        let version = item.get("versionname").and_then(|v| v.as_str()).unwrap_or("");
                        let spec = if owner.is_empty() {
                            name.to_string()
                        } else {
                            format!("{}/{}", owner, name)
                        };
                        let label = if version.is_empty() {
                            format!("{} — {}", spec, item.get("description").and_then(|v| v.as_str()).unwrap_or(""))
                        } else {
                            format!("{} @ {} — {}", spec, version, item.get("description").and_then(|v| v.as_str()).unwrap_or(""))
                        };
                        out.push_str(&format!(
                            r#"<div class="lib-item" data-id="{id}">{label}</div>"#,
                            id = esc(&spec),
                            label = esc(&label)
                        ));
                    }
                }
            }
            out
        };
        let lib_modal_html = if lib_browser_open {
            format!(
                r#"<div class="modal-backdrop"><div class="modal-card"><div style="display:flex;justify-content:space-between;align-items:center;margin-bottom:8px"><strong>Libraries</strong><button id="lib-close">✕</button></div><div style="display:flex;gap:6px;margin-bottom:8px"><input id="lib-search" type="text" placeholder="Search libraries…" value="{q}" /><button id="lib-search-btn">Search</button></div><div class="modal-list">{items}</div></div></div>"#,
                q = esc(&lib_query),
                items = lib_items
            )
        } else {
            String::new()
        };

        let mut html = format!(
            r#"<!DOCTYPE html>
<html><head><meta charset="utf-8"><style>
html,body{{height:100%;margin:0;overflow:hidden;background:var(--openidea-bg);color:var(--openidea-fg);font-family:var(--openidea-font-ui,system-ui,sans-serif);font-size:13px}}
.scroll{{height:100%;overflow-y:auto;padding:16px 18px;box-sizing:border-box}}
.hdr{{font-size:16px;font-weight:600;margin:0 0 16px;color:var(--openidea-fg-strong);letter-spacing:-.01em}}
.sec{{margin-bottom:20px}}
.sectitle{{font-size:10px;text-transform:uppercase;letter-spacing:.14em;color:var(--openidea-fg-muted);margin:0 0 8px;font-weight:600}}
.envs{{display:flex;flex-wrap:wrap;gap:6px;margin-bottom:4px}}
.env{{padding:5px 11px;border:1px solid var(--openidea-border);border-radius:6px;background:var(--openidea-bg-elevated);color:var(--openidea-fg);cursor:pointer;font-size:12px;transition:background .12s,border-color .12s}}
.env:hover{{background:var(--openidea-bg-hover);border-color:var(--openidea-fg-muted)}}
.env.active{{background:var(--openidea-accent);color:var(--openidea-fg-on-accent);border-color:var(--openidea-accent)}}
.shellbar{{display:flex;align-items:center;gap:8px;margin:0 0 14px}}
.shellbar label{{font-size:10px;text-transform:uppercase;letter-spacing:.14em;color:var(--openidea-fg-muted);font-weight:600}}
.shellbar select{{padding:5px 8px;border:1px solid var(--openidea-border);border-radius:6px;background:var(--openidea-bg-elevated);color:var(--openidea-fg);font-size:12px}}
.board{{border:1px solid var(--openidea-border);border-radius:8px;padding:12px 14px;background:var(--openidea-bg-elevated)}}
.board .title{{font-size:10px;text-transform:uppercase;letter-spacing:.14em;color:var(--openidea-fg-muted);margin:0 0 10px;font-weight:600}}
.row{{display:flex;justify-content:space-between;align-items:baseline;padding:5px 0;border-bottom:1px solid var(--openidea-border)}}
.row:last-child{{border-bottom:none}}
.row .k{{color:var(--openidea-fg-muted);font-size:12px}}
.row .v{{color:var(--openidea-fg-strong);font-size:12px;font-weight:500;text-align:right;max-width:60%;word-break:break-word}}
.status{{margin-top:16px;color:var(--openidea-fg-muted);font-size:11px;letter-spacing:.02em}}
.modal-backdrop{{position:fixed;inset:0;background:rgba(0,0,0,.5);backdrop-filter:blur(2px);display:flex;align-items:center;justify-content:center;z-index:20}}
.modal-card{{background:var(--openidea-bg-elevated);border:1px solid var(--openidea-border);border-radius:10px;padding:14px 16px;max-width:560px;width:92%;max-height:78%;display:flex;flex-direction:column;box-shadow:0 12px 32px rgba(0,0,0,.35)}}
.modal-card input{{margin:8px 0;padding:6px 8px;border:1px solid var(--openidea-border);border-radius:4px;background:var(--openidea-bg);color:var(--openidea-fg);font-size:13px}}
.modal-list{{overflow-y:auto;flex:1;border:1px solid var(--openidea-border);border-radius:4px}}
.board-item,.lib-item{{padding:6px 10px;cursor:pointer;border-bottom:1px solid var(--openidea-border);font-size:13px}}
.board-item:hover,.lib-item:hover{{background:var(--openidea-bg-hover)}}
.board-item:last-child{{border-bottom:none}}
</style></head><body><div class="scroll">
<div class="hdr">PlatformIO</div>
<div class="shellbar"><label for="shell-select">Shell</label><select id="shell-select">{shell_options}</select></div>
<div class="sec"><div class="sectitle">Environments (click to switch)</div><div class="envs">{envs}</div></div>
{board}
{modal}
{libmodal}
<div class="status">{status}</div>
<script>
document.querySelectorAll('.env').forEach(el => el.addEventListener('click', () => openidea.postMessage('env:' + el.dataset.env)));
const shellSelect = document.getElementById('shell-select');
if (shellSelect) shellSelect.addEventListener('change', () => openidea.postMessage('shell:' + shellSelect.value));
</script></div></body></html>"#,
            shell_options = shell_options,
            envs = env_buttons,
            board = board_details_html,
            modal = modal_html,
            libmodal = lib_modal_html,
            status = esc(&status)
        );
        // Append board-browser interaction script (braces kept out of format! string).
        let modal_script = r#"<script>
const bs = document.getElementById('board-search');
if (bs) {
  bs.addEventListener('input', () => {
    const q = bs.value.toLowerCase();
    document.querySelectorAll('.board-item').forEach(el => {
      const hay = (el.dataset.search || '').toLowerCase();
      el.style.display = hay.includes(q) ? '' : 'none';
    });
  });
  bs.focus();
}
document.querySelectorAll('.board-item').forEach(el => el.addEventListener('click', () => openidea.postMessage('board:' + el.dataset.id)));
const bc = document.getElementById('board-close');
if (bc) bc.addEventListener('click', () => openidea.postMessage('board-browser:close'));
</script>"#;
        // Insert script before closing body by replacing last occurrence.
        let mut extra_script = String::new();
        if board_browser_open {
            extra_script.push_str(modal_script);
        }
        if lib_browser_open {
            extra_script.push_str(r#"<script>
const lq = document.getElementById('lib-search');
const lbtn = document.getElementById('lib-search-btn');
function doLibSearch() {
  if (lq) openidea.postMessage('lib-search:' + (lq.value || ''));
}
if (lbtn) lbtn.addEventListener('click', doLibSearch);
if (lq) lq.addEventListener('keydown', (e) => { if (e.key === 'Enter') doLibSearch(); });
const lc = document.getElementById('lib-close');
if (lc) lc.addEventListener('click', () => openidea.postMessage('lib-browser:close'));
document.querySelectorAll('.lib-item').forEach(el => el.addEventListener('click', () => openidea.postMessage('lib:' + el.dataset.id)));
</script>"#);
        }
        if !extra_script.is_empty() {
            html = html.replace("</body></html>", &format!("{}</body></html>", extra_script));
        }

        let mut view = View::new(Body::Html(html)).status(&status);
        view.toolbar = vec![
            Button::new("build", "Build").icon("build-project").enabled(has_env),
            Button::new("upload", "Upload").icon("arrow-up").enabled(has_env),
            Button::new("monitor", "Monitor").icon("db-console").enabled(has_env),
            Button::new("check", "Check").icon("green-checkmark").enabled(has_env),
            Button::new("detect-board", "Detect Board").icon("search-history"),
            Button::new("update-index", "Code Index").icon("toolwindow-find"),
            Button::new("add-board", "Add Board").icon("inline-add"),
            Button::new("add-library", "Add Library").icon("add-emoji").enabled(has_env),
            Button::new("remove-env", "Remove Env").icon("diff-remove").enabled(has_env),
            Button::new("terminal", "Terminal").icon("toolwindow-terminal"),
            Button::new("refresh", "Refresh").icon("rerun-filled"),
        ];
        Ok(view)
    }

    fn handle(
        &mut self,
        _view: &str,
        event: ViewEvent,
        ctx: &Invocation,
    ) -> Result<(), Error> {
        match event {
            ViewEvent::Field(key, value) if key == "shell" => {
                persist_shell_choice(ctx, &value)?;
                return Ok(());
            }
            ViewEvent::Field(key, value) if key == "env" => {
                if let Some(project) = ctx.project() {
                    if let Ok(root) = project.root() {
                        host::storage::set(&format!("active-env:{}", root), &value)?;
                        host::refresh_view(VIEW);
                    }
                }
                return Ok(());
            }
            ViewEvent::Message(text) => {
                let text = text.trim();
                if let Some(choice) = text.strip_prefix("shell:") {
                    persist_shell_choice(ctx, choice)?;
                    return Ok(());
                }
                if let Some(name) = text.strip_prefix("env:") {
                    if let Some(project) = ctx.project() {
                        if let Ok(root) = project.root() {
                            host::storage::set(&format!("active-env:{}", root), name)?;
                            host::refresh_view(VIEW);
                        }
                    }
                    return Ok(());
                }
                if let Some(board_id) = text.strip_prefix("board:") {
                    if let Some(project) = ctx.project() {
                        if let Ok(root) = project.root() {
                            let args = vec![
                                "project".to_string(),
                                "init".to_string(),
                                "-b".to_string(),
                                board_id.to_string(),
                                "--no-install-dependencies".to_string(),
                            ];
                            match project.run_process("python3", &pio_args(&root, &args), None) {
                                Ok(out) if out.status == Some(0) => {
                                    host::notify(NotificationLevel::Info, "PlatformIO", &format!("Added environment for board `{}`.", board_id));
                                    update_code_index(&project, &root);
                                }
                                Ok(out) => {
                                    let msg = if out.stderr.trim().is_empty() { out.stdout } else { out.stderr };
                                    host::notify(NotificationLevel::Error, "PlatformIO", &format!("`pio project init` failed:\n{}", msg.trim()));
                                }
                                Err(e) => {
                                    host::notify(NotificationLevel::Error, "PlatformIO", &e.to_string());
                                }
                            }
                            let _ = host::storage::delete(&format!("board-browser:{}", root));
                            host::refresh_view(VIEW);
                        }
                    }
                    return Ok(());
                }
                if text == "board-browser:close" {
                    if let Some(project) = ctx.project() {
                        if let Ok(root) = project.root() {
                            let _ = host::storage::delete(&format!("board-browser:{}", root));
                            host::refresh_view(VIEW);
                        }
                    }
                    return Ok(());
                }
                if let Some(query) = text.strip_prefix("lib-search:") {
                    if let Some(project) = ctx.project() {
                        if let Ok(root) = project.root() {
                            let q = query.trim();
                            let _ = host::storage::set(&format!("lib-query:{}", root), q);
                            let _ = host::storage::set(&format!("lib-query:{}", root), q);
                            // run pio lib search (--json-output); empty query lists the default set
                            let mut search_args = vec!["lib".to_string(), "search".to_string()];
                            if !q.is_empty() {
                                search_args.push(q.to_string());
                            }
                            search_args.push("--json-output".to_string());
                            let out = project.run_process(
                                "python3",
                                &pio_args(&root, &search_args),
                                None,
                            );
                            let results = match out {
                                Ok(o) if o.status == Some(0) => {
                                    // extract items array
                                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&o.stdout) {
                                        v.get("items").cloned().unwrap_or(serde_json::json!([]))
                                    } else {
                                        serde_json::json!([])
                                    }
                                }
                                _ => serde_json::json!([]),
                            };
                            let _ = host::storage::set(&format!("lib-results:{}", root), &results.to_string());
                            host::refresh_view(VIEW);
                        }
                    }
                    return Ok(());
                }
                if let Some(spec) = text.strip_prefix("lib:") {
                    if let Some(project) = ctx.project() {
                        if let Ok(root) = project.root() {
                            install_library_spec(&project, &root, spec.trim());
                            let _ = host::storage::delete(&format!("lib-browser:{}", root));
                            let _ = host::storage::delete(&format!("lib-query:{}", root));
                            let _ = host::storage::delete(&format!("lib-results:{}", root));
                            host::refresh_view(VIEW);
                        }
                    }
                    return Ok(());
                }
                if text == "lib-browser:close" {
                    if let Some(project) = ctx.project() {
                        if let Ok(root) = project.root() {
                            let _ = host::storage::delete(&format!("lib-browser:{}", root));
                            let _ = host::storage::delete(&format!("lib-query:{}", root));
                            let _ = host::storage::delete(&format!("lib-results:{}", root));
                            host::refresh_view(VIEW);
                        }
                    }
                    return Ok(());
                }
                return Ok(());
            }
            ViewEvent::Activate(key) => {
                if let Some(name) = key.strip_prefix("env:") {
                    if name != "none" {
                        if let Some(project) = ctx.project() {
                            if let Ok(root) = project.root() {
                                host::storage::set(&format!("active-env:{}", root), name)?;
                                host::refresh_view(VIEW);
                            }
                        }
                    }
                    return Ok(());
                }
                if tools::find(&key).is_some() {
                    return self.execute(&key, ctx).map_err(explain).map(|_| ());
                }
                Ok(())
            }
            ViewEvent::Button(id) => {
                if id == "refresh" {
                    host::refresh_view(VIEW);
                    return Ok(());
                }
                self.execute(&id, ctx).map_err(explain).map(|_| ())
            }
            _ => Ok(()),
        }
    }
}

impl Main {
    fn execute(&mut self, id: &str, ctx: &Invocation) -> Result<Option<String>, Error> {
        let project = ctx.project().ok_or_else(|| "No project is open".to_string())?;
        let root = project.root()?;
        match id {
            "build" | "upload" | "monitor" | "check" | "clean" | "test" | "upgrade-core" | "run-command" | "upload-monitor" => {
                let env = active_env(&project, &root);
                let (platform, selected_shell, shell_path) = selected_shell_and_path(&root);
                // monitor is long-running/interactive: run the selected shell command
                // directly in the keyed terminal. open_terminal_session keeps the
                // resolved program path native on Windows; open_terminal round-trips it
                // through IPC as a forward-slash path that cmd.exe rejects.
                if id == "monitor" {
                    let shell_cmd = monitor_shell_command(&root, &project, &env, selected_shell);
                    let args = selected_shell
                        .command_args_with_executable(shell_path.as_deref(), &shell_cmd);
                    open_shell_session(
                        "monitor",
                        "Monitor",
                        selected_shell,
                        shell_path.as_deref(),
                        args,
                    )?;
                    return Ok(None);
                }

                let pio = pio_command_path_for(&root, selected_shell);
                let shell_cmd = if id == "run-command" {
                    let line = match host::input("pio command (without 'pio')", None)? {
                        Some(l) => l,
                        None => return Ok(None),
                    };
                    let parts = line.trim();
                    if parts.is_empty() {
                        return Ok(None);
                    }
                    format!("{} {}", pio, parts)
                } else {
                    pio_task_shell_command(id, &pio, &env, &root, selected_shell)
                        .expect("handled task id")
                };

                // Run the command directly through the terminal API using the
                // shell's non-interactive invocation; it starts executing as soon
                // as the PTY exists, with no injected newline/Enter.
                let terminal_key = pio_terminal_key_for(platform, selected_shell);
                let args = finite_task_shell_args(
                    id,
                    selected_shell,
                    shell_path.as_deref(),
                    &shell_cmd,
                )
                .unwrap_or_else(|| {
                    selected_shell.command_args_with_executable(
                        shell_path.as_deref(),
                        &shell_cmd,
                    )
                });
                open_shell_session(
                    &terminal_key,
                    "PlatformIO",
                    selected_shell,
                    shell_path.as_deref(),
                    args,
                )?;
                Ok(None)
            }
            "terminal" => {
                let (platform, selected, selected_path) = selected_shell_and_path(&root);
                let terminal_key = pio_terminal_key_for(platform, selected);
                let args = selected
                    .interactive_args_with_executable(platform, selected_path.as_deref());
                open_shell_session(
                    &terminal_key,
                    "PlatformIO",
                    selected,
                    selected_path.as_deref(),
                    args,
                )?;
                Ok(None)
            }
            "install-python" => {
                install_python(ctx, &root);
                Ok(None)
            }
            "install-core" => {
                install_core(ctx, &project, &root);
                Ok(None)
            }
            "core-version" => {
                let out = project.run_process("python3", &pio_args(&root, &["--version".to_string()]), None)?;
                let msg = if out.stdout.trim().is_empty() {
                    out.stderr.clone()
                } else {
                    out.stdout.clone()
                };
                host::notify(NotificationLevel::Info, "PlatformIO", msg.trim());
                Ok(None)
            }
            "add-board" => {
                open_board_browser(ctx, &project, &root);
                Ok(None)
            }
            "update-index" => {
                update_code_index(&project, &root);
                Ok(None)
            }
            "set-port" => {
                set_port(&project, &root);
                Ok(None)
            }
            "build-check" => {
                build_check(&project, &root);
                Ok(None)
            }
            "remove-env" | "remove-environment" | "delete-env" | "delete-environment" => {
                remove_environment(ctx, &project, &root);
                Ok(None)
            }
            "add-library" | "install-library" | "lib-install" | "add-lib" => {
                open_lib_browser(ctx, &project, &root);
                Ok(None)
            }
            "detect-board" => {
                detect_board(ctx, &project, &root);
                Ok(None)
            }
            _ => Err(format!("unknown command {id}").into()),
        }
    }
}


/// Shell-fragment form of `env_flag`, for use in a reusable `sh` terminal.
fn env_flag_shell(env: &str) -> String {
    if env.is_empty() {
        String::new()
    } else {
        format!(" -e {}", env)
    }
}

fn cmd_arg_is_safe(value: &str) -> bool {
    !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '\\' | '/' | '.' | '_' | '-'))
}

fn project_dir_flag_shell(root: &str, selected_shell: shell::Shell) -> String {
    let root = root.trim();
    if root.is_empty() {
        return String::new();
    }
    let value = match selected_shell {
        // cmd.exe does not understand backslash-escaped quotes produced by the
        // Windows process launcher, so avoid embedding quotes in its command.
        // Safe paths are passed literally; paths needing quoting use `.` because
        // the keyed terminal is opened in the project root and cmd runs with /D.
        shell::Shell::Cmd if !cmd_arg_is_safe(root) => ".".to_string(),
        shell::Shell::Cmd => root.to_string(),
        _ => selected_shell.quote_arg(root),
    };
    format!(" --project-dir {}", value)
}

/// Builds the shell command for automated PlatformIO project tasks. Commands
/// run with `--project-dir` so they do not depend on the terminal's startup
/// directory or shell profile.
fn pio_task_shell_command(
    id: &str,
    pio: &str,
    env: &str,
    root: &str,
    selected_shell: shell::Shell,
) -> Option<String> {
    let dir = project_dir_flag_shell(root, selected_shell);
    Some(match id {
        "build" => format!("{} run{}{}", pio, env_flag_shell(env), dir),
        "upload" => format!(
            "{} run{} -t upload{}{}",
            pio,
            env_flag_shell(env),
            port_flag_shell(root, "upload"),
            dir
        ),
        "check" => format!("{} check{}{}", pio, env_flag_shell(env), dir),
        "clean" => format!("{} run{} -t clean{}", pio, env_flag_shell(env), dir),
        "test" => format!("{} test{}{}", pio, env_flag_shell(env), dir),
        "upload-monitor" => {
            let upload = format!(
                "{} run{} -t upload{}{}",
                pio,
                env_flag_shell(env),
                port_flag_shell(root, "upload"),
                dir
            );
            let monitor = format!(
                "{} device monitor{}{}{}",
                pio,
                env_flag_shell(env),
                port_flag_shell(root, "monitor"),
                dir
            );
            match selected_shell {
                shell::Shell::PowerShell | shell::Shell::Pwsh => {
                    format!("{}; if ($LASTEXITCODE -eq 0) {{ {} }}", upload, monitor)
                }
                _ => format!("{} && {}", upload, monitor),
            }
        }
        "upgrade-core" => format!("{} upgrade", pio),
        _ => return None,
    })
}

const FINITE_COMMAND_HOLD_SECONDS: u32 = 10;

fn finite_task_name(id: &str) -> Option<&'static str> {
    match id {
        "build" => Some("Build"),
        "upload" => Some("Upload"),
        "check" => Some("Check"),
        "clean" => Some("Clean"),
        "test" => Some("Test"),
        "upgrade-core" => Some("Upgrade Core"),
        _ => None,
    }
}

fn finite_task_shell_args(
    id: &str,
    selected_shell: shell::Shell,
    executable: Option<&str>,
    shell_cmd: &str,
) -> Option<Vec<String>> {
    finite_task_name(id).map(|name| {
        selected_shell.finite_command_args(
            executable,
            shell_cmd,
            name,
            FINITE_COMMAND_HOLD_SECONDS,
        )
    })
}

fn stored_port(root: &str) -> Option<String> {
    host::storage::get(&format!("port:{}", root)).ok().flatten()
}

fn port_flag_shell(root: &str, kind: &str) -> String {
    match stored_port(root) {
        Some(p) if !p.is_empty() => {
            if kind == "upload" {
                format!(" --upload-port {}", p)
            } else if kind == "monitor" {
                format!(" -p {}", p)
            } else {
                String::new()
            }
        }
        _ => String::new(),
    }
}

fn monitor_shell_command(
    root: &str,
    project: &openidea_plugin::host::Project,
    env: &str,
    selected_shell: shell::Shell,
) -> String {
    let pio = pio_command_path_for(root, selected_shell);
    format!(
        "{} device monitor{}{}{}{}",
        pio,
        env_flag_shell(env),
        port_flag_shell(root, "monitor"),
        monitor_baud_flag_shell(project, root),
        project_dir_flag_shell(root, selected_shell)
    )
}

fn monitor_baud_flag_shell(project: &openidea_plugin::host::Project, root: &str) -> String {
    let env_name = active_env(project, root);
    if let Ok(text) = project.read_file("platformio.ini") {
        let ini = ini::parse(&text);
        if let Some(env) = ini.envs.iter().find(|e| e.name == env_name) {
            if let Some(speed) = &env.monitor_speed {
                let speed = speed.trim();
                if !speed.is_empty() {
                    return format!(" -b {}", speed);
                }
            }
        }
    }
    String::new()
}

fn build_check(project: &openidea_plugin::host::Project, root: &str) {
    let env = active_env(project, root);
    let mut args = vec!["run".to_string()];
    if !env.is_empty() {
        args.push("-e".to_string());
        args.push(env.clone());
    }
    let _task = host::begin_task("Build & check", true);
    let out = project.run_process("python3", &pio_args(root, &args), None);
    match out {
        Ok(o) if o.status == Some(0) => {
            host::notify(NotificationLevel::Info, "PlatformIO", "Build succeeded — no missing headers.");
        }
        Ok(o) => {
            let msg = if o.stderr.trim().is_empty() { o.stdout.clone() } else { o.stderr.clone() };
            let err_count = msg.lines().filter(|l| l.to_lowercase().contains("error:")).count();
            let snippet: String = msg.lines().take(12).collect::<Vec<_>>().join("\n");
            host::notify(
                NotificationLevel::Error,
                "PlatformIO",
                &format!("Build failed ({} error(s)):\n{}", err_count, snippet),
            );
        }
        Err(e) => {
            host::notify(NotificationLevel::Error, "PlatformIO", &e.to_string());
        }
    }
}

const AUTO_PORT_KEY: &str = "auto";

fn port_picker_items(devices: &[boards::Device]) -> Vec<PickItem> {
    let mut items = vec![PickItem {
        key: AUTO_PORT_KEY.to_string(),
        label: "Auto (PlatformIO detection)".to_string(),
        description: Some("Use PlatformIO's automatic serial port detection".to_string()),
    }];
    items.extend(devices.iter().map(|d| PickItem {
        key: d.port.clone(),
        label: d.port.clone(),
        description: Some(d.description.clone()),
    }));
    items
}

fn set_port(project: &openidea_plugin::host::Project, root: &str) {
    let out = match project.run_process("python3", &pio_args(root, &["device".to_string(), "list".to_string(), "--json-output".to_string()]), None) {
        Ok(o) if o.status == Some(0) => o.stdout,
        Ok(o) => {
            let msg = if o.stderr.trim().is_empty() { o.stdout } else { o.stderr };
            host::notify(NotificationLevel::Error, "PlatformIO", &format!("`pio device list` failed:\n{}", msg.trim()));
            return;
        }
        Err(e) => {
            host::notify(NotificationLevel::Error, "PlatformIO", &e.to_string());
            return;
        }
    };
    let devices = boards::parse_devices(&out);
    let items = port_picker_items(&devices);
    match host::pick("Serial port", &items) {
        Ok(Some(selection)) if selection == AUTO_PORT_KEY => {
            let _ = host::storage::delete(&format!("port:{}", root));
            host::notify(
                NotificationLevel::Info,
                "PlatformIO",
                "Serial port: Auto (PlatformIO detection)",
            );
        }
        Ok(Some(selection)) => {
            let _ = host::storage::set(&format!("port:{}", root), &selection);
            host::notify(
                NotificationLevel::Info,
                "PlatformIO",
                &format!("Selected port: {}", selection),
            );
        }
        _ => {}
    }
}

fn active_env(project: &openidea_plugin::host::Project, root: &str) -> String {
    let saved = host::storage::get(&format!("active-env:{}", root)).ok().flatten();
    let text = project.read_file("platformio.ini").unwrap_or_default();
    let ini = ini::parse(&text);
    ini.active(saved.as_deref())
        .map(|e| e.name.clone())
        .unwrap_or_default()
}

fn saved_env(root: &str) -> Option<String> {
    host::storage::get(&format!("active-env:{}", root)).ok().flatten()
}

fn board_info(platform: &str, board: &str) -> Option<boards::BoardInfo> {
    if platform.is_empty() || board.is_empty() {
        return None;
    }
    let path = format!("~/.platformio/platforms/{}/boards/{}.json", platform, board);
    let text = host::fs::read_file(&path).ok()?;
    boards::parse_board_info(&text)
}

fn explain(err: Error) -> Error {
    let msg = err.to_string();
    if msg.to_lowercase().contains("denied") {
        if msg.contains("process:sh") || msg.contains("process:cmd.exe") {
            "Shell is not approved. Open Settings › Plugins › PlatformIO and approve the default shell grant (`process:sh` on Linux/macOS, `process:cmd.exe` on Windows).".into()
        } else {
            "Python 3 is not approved. Open Settings › Plugins › PlatformIO and approve `process:python3` (it is on PATH).".into()
        }
    } else {
        err
    }
}

// ---------- install python ----------

fn install_python(_ctx: &Invocation, root: &str) {
    let platform = shell::Platform::from_root(root);

    // Already available?
    if let Some(path) = locate_command(root, "python3") {
        host::notify(NotificationLevel::Info, "PlatformIO", &format!("Python 3 already available: {}", path));
        return;
    }

    if platform == shell::Platform::Windows {
        host::notify(
            NotificationLevel::Error,
            "PlatformIO",
            "Unsupported platform for automatic Python install. Install Python 3 from https://www.python.org/downloads/, then retry.",
        );
        return;
    }

    let os = run_shell(root, "uname -s")
        .ok()
        .map(|o| o.stdout.trim().to_string())
        .unwrap_or_default();

    let pkg_cmd: Option<&str> = match os.as_str() {
        "Darwin" => {
            // Homebrew?
            let brew = locate_command(root, "brew");
            if brew.is_none() {
                host::notify(
                    NotificationLevel::Error,
                    "PlatformIO",
                    "Python 3 is missing and Homebrew was not found. Install Homebrew (https://brew.sh) or Python from https://www.python.org/downloads/, then retry.",
                );
                return;
            }
            Some("brew install python3")
        }
        "Linux" => {
            // Pick a package manager.
            let has = |name: &str| locate_command(root, name).is_some();
            if has("apt-get") {
                Some("sudo apt-get update && sudo apt-get install -y python3")
            } else if has("dnf") {
                Some("sudo dnf install -y python3")
            } else if has("pacman") {
                Some("sudo pacman -S --noconfirm python")
            } else {
                host::notify(
                    NotificationLevel::Error,
                    "PlatformIO",
                    "Python 3 is missing and no supported package manager (apt-get/dnf/pacman) was found. Install Python from https://www.python.org/downloads/, then retry.",
                );
                return;
            }
        }
        _ => {
            host::notify(
                NotificationLevel::Error,
                "PlatformIO",
                "Unsupported platform for automatic Python install. Install Python 3 from https://www.python.org/downloads/, then retry.",
            );
            return;
        }
    };

    let Some(pkg_cmd) = pkg_cmd else { return };
    let confirmed = host::confirm(
        "Install Python 3",
        &format!("This runs `{}` in a terminal (may require sudo). Continue?", pkg_cmd),
    )
    .unwrap_or(false);
    if !confirmed {
        return;
    }

    let selected = platform.default_shell();
    let cmd = host::Command {
        program: selected.program().to_string(),
        args: selected.command_args(pkg_cmd),
        env: Vec::new(),
    };
    match host::open_terminal_session("install-python", "Install Python 3", &cmd) {
        Ok(_) => {
            host::notify(
                NotificationLevel::Info,
                "PlatformIO",
                "Python 3 installation started in a terminal. When it finishes, run Install PlatformIO Core.",
            );
        }
        Err(e) => {
            host::notify(NotificationLevel::Error, "PlatformIO", &e.to_string());
        }
    }
}

// ---------- install core ----------

fn install_core(ctx: &Invocation, project: &openidea_plugin::host::Project, root: &str) {
    // Python 3 is required to run the installer and Core.
    let python_ok = locate_command(root, "python3").is_some();
    if !python_ok {
        host::notify(
            NotificationLevel::Error,
            "PlatformIO",
            "Python 3 is required. Run 'Install Python 3' first, then retry.",
        );
        return;
    }

    // Already installed? Check both virtualenv layout directories and both
    // Windows executable names.
    if let Some(installed_path) = existing_pio_path(root) {
        // Try to report the version if the grant allows it.
        match project.run_process("python3", &pio_args(root, &["--version".to_string()]), None) {
            Ok(out) if out.status == Some(0) => {
                let msg = if out.stdout.trim().is_empty() { out.stderr } else { out.stdout };
                host::notify(NotificationLevel::Info, "PlatformIO", &format!("Core already installed: {}", msg.trim()));
                return;
            }
            _ => {
                host::notify(
                    NotificationLevel::Info,
                    "PlatformIO",
                    &format!("Core is already installed at {}. Grant process:python3 to that path to use it.", installed_path),
                );
                return;
            }
        }
    }

    let confirmed = host::confirm(
        "Install PlatformIO Core",
        "This downloads and installs PlatformIO Core into ~/.platformio (a few minutes, needs network). Continue?",
    )
    .unwrap_or(false);
    if !confirmed {
        return;
    }

    let script = "import os,runpy,tempfile,urllib.request\n\
                  url='https://raw.githubusercontent.com/platformio/platformio-core-installer/master/get-platformio.py'\n\
                  dst=os.path.join(tempfile.gettempdir(),'get-platformio.py')\n\
                  print('Downloading',url)\n\
                  urllib.request.urlretrieve(url,dst)\n\
                  print('Running installer...')\n\
                  runpy.run_path(dst,run_name='__main__')\n";
    let cmd = host::Command {
        program: "python3".to_string(),
        args: vec!["-c".to_string(), script.to_string()],
        env: Vec::new(),
    };
    match host::open_terminal_session("install-core", "Install PlatformIO Core", &cmd) {
        Ok(_) => {
            host::notify(
                NotificationLevel::Info,
                "PlatformIO",
                "Installation started in a terminal. When it finishes, the plugin will use Core from ~/.platformio/penv (bin or Scripts).",
            );
        }
        Err(e) => {
            host::notify(NotificationLevel::Error, "PlatformIO", &e.to_string());
        }
    }
    let _ = ctx;
}

fn open_board_browser(_ctx: &Invocation, _project: &openidea_plugin::host::Project, root: &str) {
    let _ = host::storage::set(&format!("board-browser:{}", root), "1");
    host::refresh_view(VIEW);
}

fn add_board_dialog(_ctx: &Invocation, project: &openidea_plugin::host::Project, root: &str) {
    let boards_json = match project.run_process("python3", &pio_args(root, &["boards".to_string(), "--json-output".to_string()]), None) {
        Ok(out) if out.status == Some(0) => out.stdout,
        Ok(out) => {
            let msg = if out.stderr.trim().is_empty() { out.stdout } else { out.stderr };
            host::notify(NotificationLevel::Error, "PlatformIO", &format!("`pio boards` failed:\n{}", msg.trim()));
            return;
        }
        Err(e) => {
            host::notify(NotificationLevel::Error, "PlatformIO", &e.to_string());
            return;
        }
    };
    let boards = boards::parse_boards(&boards_json);

    let board_items: Vec<PickItem> = boards
        .iter()
        .map(|b| PickItem {
            key: b.id.clone(),
            label: format!("{} — {}", b.id, b.name),
            description: Some(format!("{} · {}", b.platform, b.summary())),
        })
        .collect();

    if board_items.is_empty() {
        host::notify(NotificationLevel::Info, "PlatformIO", "No boards match that search.");
        return;
    }

    let board_id = match host::pick("Board", &board_items) {
        Ok(Some(b)) => b,
        _ => return,
    };

    let args = vec![
        "project".to_string(),
        "init".to_string(),
        "-b".to_string(),
        board_id.clone(),
        "--no-install-dependencies".to_string(),
    ];
    match project.run_process("python3", &pio_args(root, &args), None) {
        Ok(out) if out.status == Some(0) => {
            host::notify(NotificationLevel::Info, "PlatformIO", &format!("Added environment for board `{}`.", board_id));
            host::refresh_view(VIEW);
        }
        Ok(out) => {
            let msg = if out.stderr.trim().is_empty() {
                out.stdout
            } else {
                out.stderr
            };
            host::notify(NotificationLevel::Error, "PlatformIO", &format!("`pio project init` failed:\n{}", msg.trim()));
        }
        Err(e) => {
            host::notify(NotificationLevel::Error, "PlatformIO", &e.to_string());
        }
    }
}

fn write_clangd_config(project: &openidea_plugin::host::Project) {
    let root = project.root().unwrap_or_default();
    // Derive the toolchain include dirs from PlatformIO's core dir so clangd
    // (which uses a host target) can find newlib headers such as sys/reent.h.
    let core_dir = match project.run_process("python3", &pio_args(&root, &["system".to_string(), "info".to_string(), "--json-output".to_string()]), None) {
        Ok(o) if o.status == Some(0) => {
            let v: serde_json::Value = serde_json::from_str(&o.stdout).unwrap_or_default();
            v.get("core_dir")
                .and_then(|c| c.get("value"))
                .and_then(|v| v.as_str())
                .unwrap_or("~/.platformio")
                .to_string()
        }
        _ => "~/.platformio".to_string(),
    };
    // ~ won't expand inside .clangd, so resolve to an absolute home path.
    let core_dir = if core_dir.starts_with('~') {
        // Fall back: ask the selected shell to expand.
        let platform = shell::Platform::from_root(&root);
        let selected = platform.default_shell();
        let expanded = selected.command_path(&core_dir);
        run_shell(&root, &format!("echo {}", expanded))
            .ok()
            .map(|o| o.stdout.trim().to_string())
            .unwrap_or(core_dir)
    } else {
        core_dir
    };

    let mut add: Vec<String> = Vec::new();
    // Make project-local headers (including ../hal.h style includes) resolvable.
    add.push("-I.".to_string());
    // Avoid clangd stopping after too many errors while indexing.
    add.push("-ferror-limit=0".to_string());

    // Add include paths for installed libraries (and their transitive deps),
    // which live under .pio/libdeps/<env>/, plus the project's own lib/.
    if let Ok(root) = project.root() {
        let env = active_env(project, &root);
        let mut bases: Vec<String> = Vec::new();
        if !env.is_empty() {
            bases.push(format!("{}/.pio/libdeps/{}", root, env));
        } else {
            bases.push(format!("{}/.pio/libdeps", root));
        }
        bases.push(format!("{}/lib", root));
        bases.push(format!("{}/include", root));
        bases.push(format!("{}/src", root));
        for base in &bases {
            add.push(format!("-I{}", base));
            if let Ok(entries) = host::fs::read_dir(base) {
                for e in entries {
                    if e.kind == openidea_plugin::FileKind::Directory {
                        let dir = format!("{}/{}", base, e.name);
                        add.push(format!("-I{}", dir));
                        for sub in ["src", "include", "inc", "lib"] {
                            let subp = format!("{}/{}", dir, sub);
                            // Only add if it exists (read_dir/stat); best-effort push.
                            add.push(format!("-I{}", subp));
                        }
                    }
                }
            }
        }
    }

    // Arduino / framework headers (Arduino.h, etc.) live under
    // <core_dir>/packages/framework-*/. Add their include roots.
    let packages_dir = format!("{}/packages", core_dir);
    if let Ok(entries) = host::fs::read_dir(&packages_dir) {
        for e in entries {
            if e.kind != openidea_plugin::FileKind::Directory {
                continue;
            }
            if !e.name.starts_with("framework-") && !e.name.starts_with("tool-") {
                // still consider framework dirs
            }
            if !e.name.starts_with("framework-") {
                continue;
            }
            let fw = format!("{}/{}", packages_dir, e.name);
            add.push(format!("-I{}", fw));
            // Scan for include-ish subdirs recursively a couple levels.
            let mut stack = vec![fw.clone()];
            for _ in 0..3 {
                let mut next = Vec::new();
                for dir in &stack {
                    if let Ok(subs) = host::fs::read_dir(dir) {
                        for se in subs {
                            if se.kind == openidea_plugin::FileKind::Directory {
                                let name = se.name.as_str();
                                if name == "cores" || name == "variants" || name == "libraries"
                                    || name == "include" || name == "inc" || name == "src"
                                    || name.starts_with("esp32") || name.starts_with("esp8266")
                                {
                                    let p = format!("{}/{}", dir, name);
                                    add.push(format!("-I{}", p));
                                    next.push(p);
                                }
                            }
                        }
                    }
                }
                stack = next;
            }
        }
    }

    // Toolchain include paths. Each toolchain has a different triple dir and
    // ships its C/C++ standard headers under several locations (picolibc, the
    // gcc c++ headers, ...). Add all of them so clangd can resolve <cctype>
    // and friends.
    let toolchains: &[(&str, &str)] = &[
        ("toolchain-riscv32-esp", "riscv32-esp-elf"),
        ("toolchain-xtensa-esp-elf", "xtensa-esp-elf"),
    ];
    for (tc, triple) in toolchains {
        let base = format!("{}/packages/{}", core_dir, tc);
        let triple_dir = format!("{}/{}", base, triple);
        // Direct include dirs.
        for sub in ["include", "sys-include"] {
            add.push(format!("-I{}/{}", triple_dir, sub));
        }
        // picolibc.
        let picolibc = format!("{}/picolibc/{}", base, triple);
        add.push(format!("-I{}/include", picolibc));
        add.push(format!("-I{}/picolibc/include", base));
        // C++ standard library headers (versioned dir).
        let cpp_dir = format!("{}/include/c++", triple_dir);
        if let Ok(entries) = host::fs::read_dir(&cpp_dir) {
            for e in entries {
                if e.kind == openidea_plugin::FileKind::Directory {
                    let vdir = format!("{}/{}", cpp_dir, e.name);
                    add.push(format!("-I{}", vdir));
                    // target-specific subdir, e.g. xtensa-esp-elf/.
                    let target_sub = format!("{}/{}", vdir, triple);
                    add.push(format!("-I{}", target_sub));
                    if let Ok(subs) = host::fs::read_dir(&vdir) {
                        for se in subs {
                            if se.kind == openidea_plugin::FileKind::Directory {
                                add.push(format!("-I{}/{}", vdir, se.name));
                            }
                        }
                    }
                }
            }
        }
        // picolibc c++ headers too.
        let picolibc_cpp = format!("{}/picolibc/{}/include/c++", base, triple);
        if let Ok(entries) = host::fs::read_dir(&picolibc_cpp) {
            for e in entries {
                if e.kind == openidea_plugin::FileKind::Directory {
                    add.push(format!("-I{}/{}", picolibc_cpp, e.name));
                }
            }
        }
    }

    // Preserve any user-provided CompileFlags.Add entries from an existing
    // .clangd so custom defines/flags survive an automatic or manual index
    // update instead of being overwritten.
    if let Ok(existing) = project.read_file(".clangd") {
        for entry in extract_clangd_add_entries(&existing) {
            if !add.contains(&entry) {
                add.push(entry);
            }
        }
    }

    let remove = "[-m*, -f*, -W*, -O*, -g*, -gdwarf-*, -stack-protector*, -no-round-trip-args, -fdeprecated-macro, -ferror-limit*, -fmax-type-align=*, -fcommon, -fblocks, -fencode-extended-block-signature, -fregister-global-dtors-with-atexit, -fskip-odr-check-in-gmf, -fcxx-exceptions, -fexceptions, -fno-cxx-modules, -fno-implicit-modules, -fno-rtti, -fdwarf2-cfi-asm, -fstack-check, -mdarwin-stkchk-strong-link, -fcoverage-compilation-dir=*, -fdebug-compilation-dir=*, -fdepfile-entry=*, -fsyntax-only, -x, c++, -std=*]";
    // Determine the compiler driver to query for system include paths, so
    // clangd uses the toolchain's own standard headers (fixes va_list etc.).
    let compiler = if let Ok(text) = project.read_file("compile_commands.json") {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&text) {
            if let Some(arr) = val.as_array() {
                if let Some(first) = arr.first() {
                    if let Some(cmd) = first.get("command").and_then(|c| c.as_str()) {
                        let driver = cmd.split_whitespace().next().unwrap_or("");
                        // Resolve a bare driver name to its full path.
                        if driver.contains('/') {
                            driver.to_string()
                        } else {
                            let mut found = String::new();
                            for tc in ["toolchain-riscv32-esp", "toolchain-xtensa-esp-elf"] {
                                let p = format!("{}/packages/{}/bin/{}", core_dir, tc, driver);
                                if host::fs::stat(&p).is_ok() {
                                    found = p;
                                    break;
                                }
                            }
                            if found.is_empty() { driver.to_string() } else { found }
                        }
                    } else { String::new() }
                } else { String::new() }
            } else { String::new() }
        } else { String::new() }
    } else { String::new() };

    let compiler_line = if compiler.is_empty() {
        String::new()
    } else {
        format!("  Compiler: {}\n", compiler)
    };

    let clangd = format!(
        "CompileFlags:\n{}  CompilationDatabase: .\n  Add: [{}]\n  Remove: {}\n",
        compiler_line,
        add.join(", "),
        remove
    );
    // Preserve top-level sections from an existing .clangd that the plugin does
    // not manage (e.g. Diagnostics) instead of deleting them.
    let mut final_clangd = clangd;
    if let Ok(existing) = project.read_file(".clangd") {
        let extra = preserve_clangd_sections(&existing);
        if !extra.trim().is_empty() {
            final_clangd.push('\n');
            final_clangd.push_str(&extra);
        }
    }
    let _ = project.write_file(".clangd", &final_clangd);
}

fn update_code_index(project: &openidea_plugin::host::Project, root: &str) {
    let _task = host::begin_task("Update code index", true);
    let env = active_env(project, root);
    let mut cargs = vec!["run".to_string()];
    if !env.is_empty() {
        cargs.push("-e".to_string());
        cargs.push(env.clone());
    }
    cargs.push("-t".to_string());
    cargs.push("compiledb".to_string());
    let out = project.run_process("python3", &pio_args(root, &cargs), None);
    match out {
        Ok(o) if o.status == Some(0) => {
            write_clangd_config(project);
            host::notify(
                NotificationLevel::Info,
                "PlatformIO",
                "Code index updated (compile_commands.json). Reopen the source file to refresh IntelliSense.",
            );
        }
        Ok(o) => {
            let msg = if o.stderr.trim().is_empty() { o.stdout } else { o.stderr };
            host::notify(
                NotificationLevel::Error,
                "PlatformIO",
                &format!("`pio run -t compiledb` failed:\n{}", msg.trim()),
            );
        }
        Err(e) => {
            host::notify(NotificationLevel::Error, "PlatformIO", &e.to_string());
        }
    }
    let _ = root;
}

// ---------- remove environment ----------

fn remove_environment(_ctx: &Invocation, project: &openidea_plugin::host::Project, root: &str) {
    let text = match project.read_file("platformio.ini") {
        Ok(t) => t,
        Err(e) => {
            host::notify(NotificationLevel::Error, "PlatformIO", &e.to_string());
            return;
        }
    };
    let ini = ini::parse(&text);
    if ini.envs.is_empty() {
        host::notify(NotificationLevel::Info, "PlatformIO", "No environments to remove.");
        return;
    }
    let items: Vec<PickItem> = ini
        .envs
        .iter()
        .map(|e| PickItem {
            key: e.name.clone(),
            label: e.name.clone(),
            description: Some(e.board().to_string()),
        })
        .collect();
    let env = match host::pick("Environment to remove", &items) {
        Ok(Some(e)) => e,
        _ => return,
    };
    let confirmed = host::confirm(
        "Remove environment",
        &format!("Remove environment `{}` from platformio.ini?", env),
    )
    .unwrap_or(false);
    if !confirmed {
        return;
    }
    let new_text = ini::remove_env(&text, &env);
    if let Err(e) = project.write_file("platformio.ini", &new_text) {
        host::notify(NotificationLevel::Error, "PlatformIO", &e.to_string());
        return;
    }
    let new_ini = ini::parse(&new_text);
    if let Some(first) = new_ini.envs.first() {
        let saved = saved_env(root);
        let still = saved
            .as_ref()
            .map(|s| new_ini.envs.iter().any(|e| e.name == *s))
            .unwrap_or(false);
        if !still {
            let _ = host::storage::set(&format!("active-env:{}", root), &first.name);
        }
    } else {
        let _ = host::storage::delete(&format!("active-env:{}", root));
    }
    host::notify(NotificationLevel::Info, "PlatformIO", &format!("Removed environment `{}`.", env));
    host::refresh_view(VIEW);
}

// ---------- add library ----------

fn open_lib_browser(_ctx: &Invocation, project: &openidea_plugin::host::Project, root: &str) {
    let _ = host::storage::set(&format!("lib-browser:{}", root), "1");
    let _ = host::storage::set(&format!("lib-query:{}", root), "");
    // Populate with the default library list.
    let out = project.run_process(
        "python3",
        &pio_args(root, &["lib".to_string(), "search".to_string(), "--json-output".to_string()]),
        None,
    );
    let results = match out {
        Ok(o) if o.status == Some(0) => {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&o.stdout) {
                v.get("items").cloned().unwrap_or(serde_json::json!([]))
            } else {
                serde_json::json!([])
            }
        }
        _ => serde_json::json!([]),
    };
    let _ = host::storage::set(&format!("lib-results:{}", root), &results.to_string());
    host::refresh_view(VIEW);
}

fn install_library_spec(project: &openidea_plugin::host::Project, root: &str, spec: &str) {
    let env = active_env(project, root);
    let _task = host::begin_task("Installing library", true);
    let mut args = vec!["pkg".to_string(), "install".to_string(), "-l".to_string(), spec.to_string()];
    if !env.is_empty() {
        args.push("-e".to_string());
        args.push(env.clone());
    }
    match project.run_process("python3", &pio_args(root, &args), None) {
        Ok(out) if out.status == Some(0) => {
            host::notify(NotificationLevel::Info, "PlatformIO", &format!("Installed library `{}`.", spec));
            update_code_index(project, root);
            host::refresh_view(VIEW);
        }
        Ok(out) => {
            let msg = if out.stderr.trim().is_empty() {
                out.stdout
            } else {
                out.stderr
            };
            host::notify(
                NotificationLevel::Error,
                "PlatformIO",
                &format!("Failed to install `{}`:\n{}", spec, msg.trim()),
            );
        }
        Err(e) => {
            host::notify(NotificationLevel::Error, "PlatformIO", &e.to_string());
        }
    }
}

// ---------- detect board ----------

fn existing_env_for_board(project: &openidea_plugin::host::Project, board_id: &str) -> Option<String> {
    let text = project.read_file("platformio.ini").ok()?;
    let parsed = ini::parse(&text);
    parsed
        .envs
        .into_iter()
        .find(|env| env.board() == board_id)
        .map(|env| env.name)
}

const BROWSE_ALL_BOARDS_KEY: &str = "browse-all";

/// `(environment, board)` pairs explicitly configured in `platformio.ini`.
/// Environments without a non-empty `board =` value are skipped.
fn configured_board_choices_from_text(text: &str) -> Vec<(String, String)> {
    ini::parse(text)
        .envs
        .into_iter()
        .filter_map(|env| {
            let board = env.board.as_deref()?.trim();
            if board.is_empty() {
                None
            } else {
                Some((env.name, board.to_owned()))
            }
        })
        .collect()
}

fn configured_board_choices(project: &openidea_plugin::host::Project) -> Vec<(String, String)> {
    project
        .read_file("platformio.ini")
        .ok()
        .map(|text| configured_board_choices_from_text(&text))
        .unwrap_or_default()
}

fn activate_configured_environment(root: &str, env_name: &str, board_id: &str) {
    let _ = host::storage::set(&format!("active-env:{}", root), env_name);
    host::notify(
        NotificationLevel::Info,
        "PlatformIO",
        &format!("Activated configured environment `{}` (board `{}`).", env_name, board_id),
    );
    host::refresh_view(VIEW);
}

/// Offers configured boards first when USB detection is inconclusive, then
/// any ambiguous USB candidates, plus a separate entry to browse every board.
fn pick_inconclusive_board(
    ctx: &Invocation,
    project: &openidea_plugin::host::Project,
    root: &str,
    candidates: &[boards::Candidate],
) {
    let configured = configured_board_choices(project);

    if candidates.is_empty() && configured.is_empty() {
        host::notify(
            NotificationLevel::Info,
            "PlatformIO",
            "No connected device matched a known board definition. Choose a board manually.",
        );
        add_board_dialog(ctx, project, root);
        return;
    }

    let mut items: Vec<PickItem> = configured
        .iter()
        .map(|(env, board)| PickItem {
            key: env.clone(),
            label: format!("Configured board: {} (environment {})", board, env),
            description: Some("From platformio.ini — configured, not physically detected".to_string()),
        })
        .collect();

    for candidate in candidates {
        items.push(PickItem {
            key: format!("{}::{}", candidate.board.platform, candidate.board.id),
            label: format!("USB match: {}", candidate_label(candidate)),
            description: Some(format!(
                "{} · {} · {} (physically detected USB ID)",
                candidate.board.platform, candidate.port, candidate.usb_id
            )),
        });
    }

    items.push(PickItem {
        key: BROWSE_ALL_BOARDS_KEY.to_string(),
        label: "Browse all boards…".to_string(),
        description: Some("Open the full board picker".to_string()),
    });

    let selected = match host::pick("Select board", &items) {
        Ok(Some(selected)) => selected,
        _ => return,
    };

    if selected == BROWSE_ALL_BOARDS_KEY {
        add_board_dialog(ctx, project, root);
        return;
    }
    if let Some((env, board)) = configured.iter().find(|(env, _)| env == &selected) {
        activate_configured_environment(root, env, board);
        return;
    }
    if let Some(candidate) = candidates
        .iter()
        .find(|c| format!("{}::{}", c.board.platform, c.board.id) == selected)
    {
        apply_board_selection(project, root, &candidate.board.id);
    }
}

fn scan_hwid_index(project: &openidea_plugin::host::Project, root: &str) -> boards::HwidIndex {
    // Core dir.
    let core_dir = {
        let out = project.run_process(
            "python3",
            &pio_args(root, &["system".to_string(), "info".to_string(), "--json-output".to_string()]),
            None,
        );
        match out {
            Ok(o) if o.status == Some(0) => {
                let v: serde_json::Value = serde_json::from_str(&o.stdout).unwrap_or_default();
                v.get("core_dir")
                    .and_then(|c| c.get("value"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("~/.platformio")
                    .to_string()
            }
            _ => "~/.platformio".to_string(),
        }
    };

    // Build the hwid index from the platforms folder.
    let mut index = boards::HwidIndex::default();
    let platforms_dir = format!("{}/platforms", core_dir);
    if let Ok(platforms) = host::fs::read_dir(&platforms_dir) {
        for plat in platforms {
            if plat.kind != openidea_plugin::FileKind::Directory {
                continue;
            }
            let boards_dir = format!("{}/platforms/{}/boards", core_dir, plat.name);
            let Ok(files) = host::fs::read_dir(&boards_dir) else { continue };
            for f in files {
                if !f.name.ends_with(".json") {
                    continue;
                }
                let path = format!("{}/{}", boards_dir, f.name);
                let Ok(text) = host::fs::read_file(&path) else { continue };
                let id = f.name.trim_end_matches(".json");
                index.add(&plat.name, id, &text);
            }
        }
    }
    index
}

fn candidate_label(candidate: &boards::Candidate) -> String {
    let board = &candidate.board;
    if board.name.is_empty() {
        board.id.clone()
    } else {
        format!("{} — {}", board.id, board.name)
    }
}

fn apply_board_selection(project: &openidea_plugin::host::Project, root: &str, board_id: &str) {
    // If the board is already an environment, just activate it.
    if let Some(env_name) = existing_env_for_board(project, board_id) {
        let _ = host::storage::set(&format!("active-env:{}", root), &env_name);
        host::notify(
            NotificationLevel::Info,
            "PlatformIO",
            &format!("Activated environment `{}` for connected board `{}`.", env_name, board_id),
        );
        host::refresh_view(VIEW);
        return;
    }

    let args = vec![
        "project".to_string(),
        "init".to_string(),
        "-b".to_string(),
        board_id.to_string(),
        "--no-install-dependencies".to_string(),
    ];
    match project.run_process("python3", &pio_args(root, &args), None) {
        Ok(out) if out.status == Some(0) => {
            host::notify(
                NotificationLevel::Info,
                "PlatformIO",
                &format!("Added environment for detected board `{}`.", board_id),
            );
            host::refresh_view(VIEW);
        }
        Ok(out) => {
            let msg = if out.stderr.trim().is_empty() { out.stdout } else { out.stderr };
            host::notify(
                NotificationLevel::Error,
                "PlatformIO",
                &format!("`pio project init` failed:\n{}", msg.trim()),
            );
        }
        Err(e) => {
            host::notify(NotificationLevel::Error, "PlatformIO", &e.to_string());
        }
    }
}

fn detect_board(ctx: &Invocation, project: &openidea_plugin::host::Project, root: &str) {
    let _task = host::begin_task("Detect board", true);

    let index = scan_hwid_index(project, root);

    let devices = match project.run_process(
        "python3",
        &pio_args(root, &["device".to_string(), "list".to_string(), "--json-output".to_string()]),
        None,
    ) {
        Ok(out) if out.status == Some(0) => boards::parse_devices(&out.stdout),
        Ok(out) => {
            let msg = if out.stderr.trim().is_empty() { out.stdout } else { out.stderr };
            host::notify(NotificationLevel::Error, "PlatformIO", &format!("`pio device list` failed:\n{}", msg.trim()));
            return;
        }
        Err(e) => {
            host::notify(NotificationLevel::Error, "PlatformIO", &e.to_string());
            return;
        }
    };

    match boards::identify(&devices, &index) {
        boards::Detection::Unique(candidate) => {
            let board = &candidate.board;
            let existing = existing_env_for_board(project, &board.id);
            let action = match existing {
                Some(env) => format!("Activate existing environment `{}`?", env),
                None => format!("Add an environment for `{}` to platformio.ini?", board.id),
            };
            let body = format!(
                "Detected board {} ({}) on {} via USB ID {}.\n\n{}",
                candidate_label(&candidate),
                board.platform,
                candidate.port,
                candidate.usb_id,
                action
            );
            if host::confirm("Detect Board", &body).unwrap_or(false) {
                apply_board_selection(project, root, &board.id);
            }
        }
        boards::Detection::Ambiguous(candidates) => {
            pick_inconclusive_board(ctx, project, root, &candidates);
        }
        boards::Detection::Unknown => {
            pick_inconclusive_board(ctx, project, root, &[]);
        }
    }
}

register_plugin!(Main, views);

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;

    #[test]
    fn lists_environments_tasks_boards_core() {
        let host = MockHost::install()
            .with_capabilities(&["project.read", "process:python3", "fs.read:~/.platformio", "storage"]);
        host.set_project_root(Some("/project"));
        host.open_editor(
            "/project/platformio.ini",
            "ini",
            "[platformio]\ndefault_envs = c3\n\n[env:c3]\nplatform = espressif32\nboard = esp32-c3-devkitm-1\nframework = arduino\n",
            &[],
        );
        let view = Main.render("platformio", None, &host.invocation()).unwrap();
        let Body::Html(_) = view.body else { panic!("html") };
        assert_eq!(view.status.as_deref(), Some("c3 · 1 environment"));
    }

    #[test]
    fn activating_an_environment_saves_it() {
        let host = MockHost::install()
            .with_capabilities(&["project.read", "process:python3", "fs.read:~/.platformio", "storage"]);
        host.set_project_root(Some("/project"));
        host.open_editor("/project/platformio.ini", "ini", "[env:a]\n[env:b]\n", &[]);
        Main.handle("platformio", ViewEvent::Activate("env:b".into()), &host.invocation()).unwrap();
        assert_eq!(host.storage().get("active-env:/project").map(|s| s.as_str()), Some("b"));
    }

    #[test]
    fn says_when_platformio_ini_is_missing() {
        let host = MockHost::install()
            .with_capabilities(&["project.read", "process:python3", "fs.read:~/.platformio", "storage"]);
        host.set_project_root(Some("/project"));
        let view = Main.render("platformio", None, &host.invocation()).unwrap();
        assert_eq!(view.status.as_deref(), Some("No platformio.ini at the project root"));
    }

    #[test]
    fn core_version_runs_pio() {
        let host = MockHost::install()
            .with_capabilities(&["project.read", "process:python3", "fs.read:~/.platformio", "storage"]);
        host.set_project_root(Some("/project"));
        host.open_editor("/project/platformio.ini", "ini", "[env:x]\n", &[]);
        host.on_process("python3", |args, _| {
            if args.ends_with(&["--version".to_string()]) {
                Ok(openidea_plugin::ProcessOutput { status: Some(0), stdout: "PlatformIO Core, version 6.2.0\n".into(), stderr: String::new() })
            } else {
                Ok(openidea_plugin::ProcessOutput { status: Some(0), stdout: String::new(), stderr: String::new() })
            }
        });
        Main.run_command("core-version", &host.invocation(), None).unwrap();
        assert!(host.notifications()[0].body.contains("6.2.0"));
    }

    #[test]
    fn detect_board_adds_matching_environment() {
        let host = MockHost::install()
            .with_capabilities(&["project.read", "process:python3", "fs.read:/Users/dbuelo/.platformio", "storage"]);
        host.set_project_root(Some("/project"));
        host.open_editor("/project/platformio.ini", "ini", "[env:x]\n", &[]);
        host.on_process("python3", |args, _| {
            if args.ends_with(&["device".to_string(), "list".to_string(), "--json-output".to_string()]) {
                Ok(openidea_plugin::ProcessOutput {
                    status: Some(0),
                    stdout: r#"[{"port":"/dev/cu.usbmodem1","description":"USB","hwid":"239A:80ED"}]"#.into(),
                    stderr: String::new(),
                })
            } else if args.ends_with(&["system".to_string(), "info".to_string(), "--json-output".to_string()]) {
                Ok(openidea_plugin::ProcessOutput {
                    status: Some(0),
                    stdout: r#"{"core_dir":{"title":"d","value":"/Users/dbuelo/.platformio"}}"#.into(),
                    stderr: String::new(),
                })
            } else if args.iter().any(|a| a == "init") {
                Ok(openidea_plugin::ProcessOutput {
                    status: Some(0),
                    stdout: "ok\n".into(),
                    stderr: String::new(),
                })
            } else {
                Ok(openidea_plugin::ProcessOutput { status: Some(0), stdout: String::new(), stderr: String::new() })
            }
        });
        host.add_external_file(
            "/Users/dbuelo/.platformio/platforms/espressif32/boards/adafruit.json",
            r#"{"build":{"hwids":[["0x239A","0x80ED"]]}}"#,
        );
        host.answer_next_prompt(Some(&[]));
        Main.run_command("detect-board", &host.invocation(), None).unwrap();
        let bodies: Vec<_> = host.notifications().iter().map(|n| n.body.clone()).collect();
        assert!(bodies.iter().any(|b| b.contains("Added environment")), "{:?}", bodies);
        assert!(host.process_runs().iter().any(|run| {
            run.args.iter().any(|a| a == "init")
                && run.args.windows(2).any(|w| w[0] == "-b" && w[1] == "adafruit")
        }));
    }

    fn detect_host(platformio_ini: &str) -> MockHost {
        let host = MockHost::install().with_capabilities(&[
            "project.read",
            "process:python3",
            "fs.read:/Users/dbuelo/.platformio",
            "storage",
        ]);
        host.set_project_root(Some("/project"));
        host.open_editor("/project/platformio.ini", "ini", platformio_ini, &[]);
        host
    }

    fn detect_process_handler(board_id: Option<&'static str>, device: &'static str) -> impl Fn(&[String], Option<&str>) -> Result<openidea_plugin::ProcessOutput, openidea_plugin::Error> {
        move |args, _| {
            if args.ends_with(&["device".to_string(), "list".to_string(), "--json-output".to_string()]) {
                Ok(openidea_plugin::ProcessOutput {
                    status: Some(0),
                    stdout: device.into(),
                    stderr: String::new(),
                })
            } else if args.ends_with(&["system".to_string(), "info".to_string(), "--json-output".to_string()]) {
                Ok(openidea_plugin::ProcessOutput {
                    status: Some(0),
                    stdout: r#"{"core_dir":{"title":"d","value":"/Users/dbuelo/.platformio"}}"#.into(),
                    stderr: String::new(),
                })
            } else if args.ends_with(&["boards".to_string(), "--json-output".to_string()]) {
                let board = board_id.unwrap_or("manual-board");
                Ok(openidea_plugin::ProcessOutput {
                    status: Some(0),
                    stdout: format!(
                        r#"[{{"id":"{board}","name":"Manual Board","platform":"espressif32","mcu":"ESP32","vendor":"Espressif","frameworks":["arduino"]}}]"#
                    ),
                    stderr: String::new(),
                })
            } else if args.iter().any(|a| a == "init") {
                Ok(openidea_plugin::ProcessOutput {
                    status: Some(0),
                    stdout: "ok\n".into(),
                    stderr: String::new(),
                })
            } else {
                Ok(openidea_plugin::ProcessOutput {
                    status: Some(0),
                    stdout: String::new(),
                    stderr: String::new(),
                })
            }
        }
    }

    fn ran_init_for(host: &MockHost, board_id: &str) -> bool {
        host.process_runs().iter().any(|run| {
            run.args.iter().any(|a| a == "init")
                && run.args.windows(2).any(|w| w[0] == "-b" && w[1] == board_id)
        })
    }

    #[test]
    fn detect_board_cancel_leaves_project_unchanged() {
        let host = detect_host("[env:x]\n");
        host.on_process("python3", detect_process_handler(None, r#"[{"port":"/dev/cu.usbmodem1","description":"USB","hwid":"239A:80ED"}]"#));
        host.add_external_file(
            "/Users/dbuelo/.platformio/platforms/espressif32/boards/adafruit.json",
            r#"{"build":{"hwids":[["0x239A","0x80ED"]]}}"#,
        );
        host.answer_next_prompt(None);
        Main.run_command("detect-board", &host.invocation(), None).unwrap();
        assert!(!ran_init_for(&host, "adafruit"));
        assert!(host.storage().get("active-env:/project").is_none());
        assert!(host.notifications().is_empty());
    }

    #[test]
    fn detect_board_existing_environment_requires_confirmation() {
        let host = detect_host("[env:feather]\nplatform = espressif32\nboard = adafruit\n");
        host.on_process("python3", detect_process_handler(None, r#"[{"port":"/dev/cu.usbmodem1","description":"USB","hwid":"239A:80ED"}]"#));
        host.add_external_file(
            "/Users/dbuelo/.platformio/platforms/espressif32/boards/adafruit.json",
            r#"{"build":{"hwids":[["0x239A","0x80ED"]]}}"#,
        );
        host.answer_next_prompt(None);
        Main.run_command("detect-board", &host.invocation(), None).unwrap();
        assert!(host.storage().get("active-env:/project").is_none());
        assert!(!ran_init_for(&host, "adafruit"));

        host.answer_next_prompt(Some(&[]));
        Main.run_command("detect-board", &host.invocation(), None).unwrap();
        assert_eq!(
            host.storage().get("active-env:/project").map(String::as_str),
            Some("feather")
        );
        assert!(!ran_init_for(&host, "adafruit"));
    }

    #[test]
    fn detect_board_ambiguous_lists_candidates_and_applies_selection() {
        let host = detect_host("[env:x]\n");
        host.on_process("python3", detect_process_handler(None, r#"[{"port":"/dev/cu.usbmodem1","description":"Shared USB","hwid":"2341:8036"}]"#));
        host.add_external_file(
            "/Users/dbuelo/.platformio/platforms/espressif32/boards/board-a.json",
            r#"{"name":"Board A","build":{"hwids":[["0x2341","0x8036"]]}}"#,
        );
        host.add_external_file(
            "/Users/dbuelo/.platformio/platforms/arduino/boards/board-b.json",
            r#"{"name":"Board B","build":{"hwids":[["0x2341","0x8036"]]}}"#,
        );
        host.answer_next_prompt(Some(&["arduino::board-b"]));
        Main.run_command("detect-board", &host.invocation(), None).unwrap();
        assert!(ran_init_for(&host, "board-b"));
        assert!(host.notifications().iter().any(|n| n.body.contains("Added environment")));
    }

    #[test]
    fn detect_board_ambiguous_cancel_leaves_project_unchanged() {
        let host = detect_host("[env:x]\n");
        host.on_process("python3", detect_process_handler(None, r#"[{"port":"/dev/cu.usbmodem1","description":"Shared USB","hwid":"2341:8036"}]"#));
        host.add_external_file(
            "/Users/dbuelo/.platformio/platforms/espressif32/boards/board-a.json",
            r#"{"build":{"hwids":[["0x2341","0x8036"]]}}"#,
        );
        host.add_external_file(
            "/Users/dbuelo/.platformio/platforms/arduino/boards/board-b.json",
            r#"{"build":{"hwids":[["0x2341","0x8036"]]}}"#,
        );
        host.answer_next_prompt(None);
        Main.run_command("detect-board", &host.invocation(), None).unwrap();
        assert!(!ran_init_for(&host, "board-a"));
        assert!(!ran_init_for(&host, "board-b"));
        assert!(host.notifications().is_empty());
    }

    #[test]
    fn detect_board_unknown_offers_manual_selection_and_cancel_is_noop() {
        let host = detect_host("[env:x]\n");
        host.on_process("python3", detect_process_handler(Some("manual-board"), r#"[{"port":"/dev/cu.usbmodem1","description":"Unknown USB","hwid":"1234:5678"}]"#));
        host.add_external_file(
            "/Users/dbuelo/.platformio/platforms/espressif32/boards/adafruit.json",
            r#"{"build":{"hwids":[["0x239A","0x80ED"]]}}"#,
        );
        host.answer_next_prompt(None);
        Main.run_command("detect-board", &host.invocation(), None).unwrap();
        assert!(!ran_init_for(&host, "manual-board"));

        host.answer_next_prompt(Some(&["manual-board"]));
        Main.run_command("detect-board", &host.invocation(), None).unwrap();
        assert!(ran_init_for(&host, "manual-board"));
    }

    const CP2102_DEVICE: &str =
        r#"[{"port":"/dev/cu.usbserial-0001","description":"CP2102 USB to UART Bridge","hwid":"USB VID:PID=10C4:EA60 SER=0001 LOCATION=1-1"}]"#;

    fn process_ran(host: &MockHost, arg: &str) -> bool {
        host.process_runs()
            .iter()
            .any(|run| run.args.iter().any(|a| a == arg))
    }

    #[test]
    fn configured_board_choices_only_lists_explicit_boards() {
        let choices = configured_board_choices_from_text(
            "[env:esp32dev]\nplatform = espressif32\nboard = esp32dev\n\n[env:empty]\nboard =\n\n[env:no-board]\nplatform = espressif32\n",
        );
        assert_eq!(
            choices,
            vec![("esp32dev".to_string(), "esp32dev".to_string())]
        );
    }

    #[test]
    fn detect_board_unknown_prefers_single_configured_board_without_modifying_ini() {
        let ini_text = "[env:esp32dev]\nplatform = espressif32\nboard = esp32dev\nframework = arduino\nmonitor_speed = 115200\n";
        let host = detect_host(ini_text);
        host.on_process("python3", detect_process_handler(None, CP2102_DEVICE));
        host.answer_next_prompt(Some(&["esp32dev"]));
        Main.run_command("detect-board", &host.invocation(), None).unwrap();

        assert_eq!(
            host.storage().get("active-env:/project").map(String::as_str),
            Some("esp32dev")
        );
        assert_eq!(host.editor_text(), ini_text);
        assert!(!process_ran(&host, "init"));
        assert!(!process_ran(&host, "boards"));
        assert!(host
            .notifications()
            .iter()
            .any(|n| n.body.contains("Activated configured environment `esp32dev`")));
    }

    #[test]
    fn detect_board_unknown_lists_multiple_configured_environments() {
        let ini_text = "[env:esp32dev]\nplatform = espressif32\nboard = esp32dev\n\n[env:c3]\nplatform = espressif32\nboard = esp32-c3-devkitm-1\n";
        let host = detect_host(ini_text);
        host.on_process("python3", detect_process_handler(None, CP2102_DEVICE));

        host.answer_next_prompt(Some(&["c3"]));
        Main.run_command("detect-board", &host.invocation(), None).unwrap();
        assert_eq!(
            host.storage().get("active-env:/project").map(String::as_str),
            Some("c3")
        );
        assert_eq!(host.editor_text(), ini_text);
        assert!(!process_ran(&host, "init"));

        host.answer_next_prompt(Some(&["esp32dev"]));
        Main.run_command("detect-board", &host.invocation(), None).unwrap();
        assert_eq!(
            host.storage().get("active-env:/project").map(String::as_str),
            Some("esp32dev")
        );
        assert_eq!(host.editor_text(), ini_text);
        assert!(!process_ran(&host, "init"));
    }

    #[test]
    fn detect_board_unknown_without_configured_board_goes_directly_to_manual_picker() {
        let host = detect_host("[env:esp32dev]\nplatform = espressif32\n");
        host.on_process(
            "python3",
            detect_process_handler(Some("manual-board"), CP2102_DEVICE),
        );
        host.answer_next_prompt(Some(&["manual-board"]));
        Main.run_command("detect-board", &host.invocation(), None).unwrap();

        assert!(process_ran(&host, "boards"));
        assert!(ran_init_for(&host, "manual-board"));
        assert!(host.storage().get("active-env:/project").is_none());
    }

    #[test]
    fn detect_board_configured_fallback_cancel_leaves_project_unchanged() {
        let ini_text = "[env:esp32dev]\nplatform = espressif32\nboard = esp32dev\n";
        let host = detect_host(ini_text);
        host.on_process("python3", detect_process_handler(None, CP2102_DEVICE));
        host.answer_next_prompt(None);
        Main.run_command("detect-board", &host.invocation(), None).unwrap();

        assert!(host.storage().get("active-env:/project").is_none());
        assert_eq!(host.editor_text(), ini_text);
        assert!(!process_ran(&host, "init"));
        assert!(!process_ran(&host, "boards"));
        assert!(host.notifications().is_empty());
    }

    #[test]
    fn detect_board_configured_fallback_offers_browse_all_boards() {
        let host = detect_host("[env:esp32dev]\nplatform = espressif32\nboard = esp32dev\n");
        host.on_process(
            "python3",
            detect_process_handler(Some("manual-board"), CP2102_DEVICE),
        );
        host.answer_next_prompt(Some(&["browse-all"]));
        host.answer_next_prompt(Some(&["manual-board"]));
        Main.run_command("detect-board", &host.invocation(), None).unwrap();

        assert!(process_ran(&host, "boards"));
        assert!(ran_init_for(&host, "manual-board"));
    }

    #[test]
    fn terminal_shell_uses_platform_default() {
        let unix = pio_terminal_shell("/project");
        assert_eq!(unix.program, "sh");
        assert_eq!(
            unix.args,
            vec![
                "-c".to_string(),
                "export PATH=\"$HOME/.platformio/penv/bin:$HOME/.platformio/penv/Scripts:$PATH\"; exec sh -i"
                    .to_string(),
            ]
        );

        let windows = pio_terminal_shell("C:/project");
        assert_eq!(windows.program, "cmd.exe");
        assert_eq!(
            windows.args,
            vec![
                "/Q".to_string(),
                "/D".to_string(),
                "/K".to_string(),
                "set PATH=%USERPROFILE%\\.platformio\\penv\\Scripts;%USERPROFILE%\\.platformio\\penv\\bin;%PATH%"
                    .to_string(),
            ]
        );

        let msys_root = pio_terminal_shell("/c/Users/harvey/project");
        assert_eq!(msys_root.program, "cmd.exe");
        assert_eq!(msys_root.args, windows.args);
    }

    #[test]
    fn shell_lookup_uses_selected_shell_program() {
        let host = MockHost::install()
            .with_capabilities(&["process:cmd.exe"]);
        host.on_process("cmd.exe", |args, _| {
            assert_eq!(
                args,
                &[
                    "/Q".to_string(),
                    "/D".to_string(),
                    "/C".to_string(),
                    "where python3".to_string(),
                ]
            );
            Ok(openidea_plugin::ProcessOutput {
                status: Some(0),
                stdout: "C:\\Python\\python3.exe\r\n".into(),
                stderr: String::new(),
            })
        });
        assert_eq!(
            locate_command("C:/project", "python3").as_deref(),
            Some("C:\\Python\\python3.exe")
        );
    }

    #[test]
    fn shell_lookup_uses_sh_on_unix() {
        let host = MockHost::install()
            .with_capabilities(&["process:sh"]);
        host.on_process("sh", |args, _| {
            assert_eq!(
                args,
                &[
                    "-c".to_string(),
                    "command -v python3".to_string(),
                ]
            );
            Ok(openidea_plugin::ProcessOutput {
                status: Some(0),
                stdout: "/usr/bin/python3\n".into(),
                stderr: String::new(),
            })
        });
        assert_eq!(
            locate_command("/project", "python3").as_deref(),
            Some("/usr/bin/python3")
        );
    }

    #[test]
    fn shell_detection_uses_actual_cmd_probe_independent_of_project_path() {
        let host = MockHost::install()
            .with_capabilities(&["process:cmd.exe"]);
        host.on_process("cmd.exe", |args, _| {
            assert_eq!(
                &args[..3],
                &["/Q".to_string(), "/D".to_string(), "/C".to_string()]
            );
            assert!(args[3].contains("where cmd.exe"));
            assert!(args[3].contains("where powershell.exe"));
            assert!(args[3].contains("where pwsh.exe"));
            Ok(openidea_plugin::ProcessOutput {
                status: Some(0),
                stdout: concat!(
                    "C:\\Windows\\System32\\cmd.exe\r\n",
                    "C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe\r\n",
                    "C:\\Users\\harvey\\AppData\\Local\\Microsoft\\WindowsApps\\pwsh.exe\r\n",
                    "C:\\msys64\\usr\\bin\\bash.exe\r\n",
                )
                .into(),
                stderr: String::new(),
            })
        });
        let found = detect_available_shells("/project");
        assert_eq!(
            found.iter().map(|s| s.kind).collect::<Vec<_>>(),
            vec![
                shell::DetectedShellKind::Msys2,
                shell::DetectedShellKind::Pwsh,
                shell::DetectedShellKind::PowerShell,
                shell::DetectedShellKind::Cmd,
            ]
        );
        assert_eq!(
            shell::resolve_shell(shell::Platform::Windows, &found, None),
            shell::Shell::Msys2
        );
        assert_eq!(shell::Platform::Windows.default_shell(), shell::Shell::Cmd);
        // The mock host can run cmd.exe, so even a POSIX-looking project path
        // is recognized as Windows through the actual probe.
        assert_eq!(selected_shell_for("/project"), shell::Shell::Msys2);
    }

    #[test]
    fn shell_picker_populates_windows_options_from_detection() {
        let host = MockHost::install().with_capabilities(&[
            "project.read",
            "storage",
            "process:cmd.exe",
        ]);
        host.set_project_root(Some("C:/project"));
        host.on_process("cmd.exe", |_, _| {
            Ok(openidea_plugin::ProcessOutput {
                status: Some(0),
                stdout: concat!(
                    "C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe\r\n",
                    "C:\\Users\\harvey\\AppData\\Local\\Microsoft\\WindowsApps\\pwsh.exe\r\n",
                    "C:\\msys64\\usr\\bin\\bash.exe\r\n",
                    "C:\\cygwin64\\bin\\bash.exe\r\n",
                )
                .into(),
                stderr: String::new(),
            })
        });
        let view = Main.render("platformio", None, &host.invocation()).unwrap();
        let Body::Html(html) = view.body else { panic!("html") };
        assert!(html.contains(r#"<select id="shell-select">"#));
        assert!(html.contains(r#"<option value="msys2" selected>MSYS2</option>"#));
        for expected in [
            r#"<option value="pwsh">PowerShell 7 (pwsh)</option>"#,
            r#"<option value="powershell">Windows PowerShell</option>"#,
            r#"<option value="cmd.exe">cmd.exe</option>"#,
            r#"<option value="cygwin">Cygwin</option>"#,
        ] {
            assert!(html.contains(expected), "missing {expected}");
        }
    }

    #[test]
    fn shell_picker_offers_sh_on_unix_and_no_windows_shells() {
        let host = MockHost::install().with_capabilities(&["project.read", "storage"]);
        host.set_project_root(Some("/project"));
        let view = Main.render("platformio", None, &host.invocation()).unwrap();
        let Body::Html(html) = view.body else { panic!("html") };
        assert!(html.contains(r#"<option value="sh" selected>sh</option>"#));
        assert!(!html.contains(r#"value="cmd.exe""#));
        assert!(!html.contains(r#"value="powershell""#));
        assert!(!html.contains(r#"value="pwsh""#));
    }

    #[test]
    fn shell_selection_persists_across_projects_and_restart() {
        let host = MockHost::install().with_capabilities(&[
            "project.read",
            "storage",
            "process:cmd.exe",
        ]);
        host.set_project_root(Some("C:/project-one"));
        host.on_process("cmd.exe", |_, _| {
            Ok(openidea_plugin::ProcessOutput {
                status: Some(0),
                stdout: "C:\\Users\\harvey\\AppData\\Local\\Microsoft\\WindowsApps\\pwsh.exe\r\n".into(),
                stderr: String::new(),
            })
        });
        Main.handle(
            "platformio",
            ViewEvent::Message("shell:pwsh".into()),
            &host.invocation(),
        )
        .unwrap();
        assert_eq!(host.storage().get(SHELL_STORAGE_KEY).map(String::as_str), Some("pwsh"));

        host.set_project_root(Some("C:/project-two"));
        let view = Main.render("platformio", None, &host.invocation()).unwrap();
        let Body::Html(html) = view.body else { panic!("html") };
        assert!(html.contains(r#"<option value="pwsh" selected>PowerShell 7 (pwsh)</option>"#));

        // Simulate a restart with the selection restored through the declared setting.
        host::storage::delete(SHELL_STORAGE_KEY).unwrap();
        host.set_setting(SHELL_SETTING_KEY, "\"pwsh\"");
        let view = Main.render("platformio", None, &host.invocation()).unwrap();
        let Body::Html(html) = view.body else { panic!("html") };
        assert!(html.contains(r#"<option value="pwsh" selected>PowerShell 7 (pwsh)</option>"#));
    }

    #[test]
    fn unavailable_saved_shell_falls_back_to_automatic_priority() {
        let host = MockHost::install().with_capabilities(&[
            "project.read",
            "storage",
            "process:cmd.exe",
        ]);
        host.set_project_root(Some("C:/project"));
        host.on_process("cmd.exe", |_, _| {
            Ok(openidea_plugin::ProcessOutput {
                status: Some(0),
                stdout: "C:\\Users\\harvey\\AppData\\Local\\Microsoft\\WindowsApps\\pwsh.exe\r\n".into(),
                stderr: String::new(),
            })
        });
        host::storage::set(SHELL_STORAGE_KEY, "msys2").unwrap();
        let view = Main.render("platformio", None, &host.invocation()).unwrap();
        let Body::Html(html) = view.body else { panic!("html") };
        assert!(html.contains(r#"<option value="pwsh" selected>PowerShell 7 (pwsh)</option>"#));
        assert!(!html.contains(r#"value="msys2""#));
        assert_eq!(selected_shell_for("C:/project"), shell::Shell::Pwsh);
    }

    #[test]
    fn build_executes_directly_without_injected_terminal_text() {
        let host = MockHost::install().with_capabilities(&[
            "project.read",
            "storage",
            "process:cmd.exe",
            "process:pwsh.exe",
        ]);
        host.set_project_root(Some("C:/project"));
        host.on_process("cmd.exe", |_, _| {
            Ok(openidea_plugin::ProcessOutput {
                status: Some(0),
                stdout: "C:\\Users\\harvey\\AppData\\Local\\Microsoft\\WindowsApps\\pwsh.exe\r\n".into(),
                stderr: String::new(),
            })
        });
        host::storage::set(SHELL_STORAGE_KEY, "pwsh").unwrap();
        Main.run_command("build", &host.invocation(), None).unwrap();
        assert!(host.terminal_writes().is_empty());
        assert!(host.finish_terminal("pio:pwsh").is_some());
    }

    #[test]
    fn shell_priority_launches_msys2_on_probed_windows_host() {
        let host = MockHost::install().with_capabilities(&[
            "project.read",
            "storage",
            "process:cmd.exe",
            "process:bash.exe",
        ]);
        // POSIX-looking root still uses the actual cmd.exe probe to detect Windows.
        host.set_project_root(Some("/project"));
        host.on_process("cmd.exe", |_, _| {
            Ok(openidea_plugin::ProcessOutput {
                status: Some(0),
                stdout: concat!(
                    "C:\\msys64\\usr\\bin\\bash.exe\r\n",
                    "C:\\Users\\harvey\\AppData\\Local\\Microsoft\\WindowsApps\\pwsh.exe\r\n",
                    "C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe\r\n",
                    "C:\\Windows\\System32\\cmd.exe\r\n",
                )
                .into(),
                stderr: String::new(),
            })
        });
        Main.run_command("build", &host.invocation(), None).unwrap();
        assert!(host.terminal_writes().is_empty());
        assert!(host.finish_terminal("pio:msys2").is_some());
    }

    #[test]
    fn discovered_absolute_shell_path_is_used_when_approved() {
        let host = MockHost::install().with_capabilities(&[
            "project.read",
            "storage",
            "process:cmd.exe",
            "process:C:\\msys64\\usr\\bin\\bash.exe",
        ]);
        host.set_project_root(Some("C:/project"));
        host.on_process("cmd.exe", |_, _| {
            Ok(openidea_plugin::ProcessOutput {
                status: Some(0),
                stdout: "C:\\msys64\\usr\\bin\\bash.exe\r\n".into(),
                stderr: String::new(),
            })
        });
        Main.run_command("build", &host.invocation(), None).unwrap();
        assert!(host.terminal_writes().is_empty());
        assert!(host.finish_terminal("pio:msys2").is_some());
    }

    #[test]
    fn unavailable_selected_shell_falls_back_in_terminal() {
        let host = MockHost::install().with_capabilities(&[
            "project.read",
            "storage",
            "process:cmd.exe",
            "process:pwsh.exe",
        ]);
        host.set_project_root(Some("C:/project"));
        host.on_process("cmd.exe", |_, _| {
            Ok(openidea_plugin::ProcessOutput {
                status: Some(0),
                stdout: "C:\\Users\\harvey\\AppData\\Local\\Microsoft\\WindowsApps\\pwsh.exe\r\n".into(),
                stderr: String::new(),
            })
        });
        host::storage::set(SHELL_STORAGE_KEY, "msys2").unwrap();
        // process:bash.exe is not granted: the stale msys2 choice falls back
        // to the automatic priority choice, PowerShell 7.
        Main.run_command("build", &host.invocation(), None).unwrap();
        assert!(host.terminal_writes().is_empty());
        assert!(host.finish_terminal("pio:pwsh").is_some());
    }

    #[test]
    fn terminal_session_can_relaunch_after_exit() {
        let host = MockHost::install().with_capabilities(&[
            "project.read",
            "storage",
            "process:cmd.exe",
        ]);
        host.set_project_root(Some("C:/project"));
        host.on_process("cmd.exe", |_, _| {
            Ok(openidea_plugin::ProcessOutput {
                status: Some(0),
                stdout: "C:\\Windows\\System32\\cmd.exe\r\n".into(),
                stderr: String::new(),
            })
        });
        Main.run_command("build", &host.invocation(), None).unwrap();
        assert!(host.finish_terminal("pio").is_some());
        Main.run_command("build", &host.invocation(), None).unwrap();
        assert!(host.finish_terminal("pio").is_some());
        assert!(host.terminal_writes().is_empty());
    }

    #[test]
    fn monitor_exit_does_not_block_subsequent_platformio_commands() {
        let host = MockHost::install().with_capabilities(&[
            "project.read",
            "storage",
            "process:cmd.exe",
        ]);
        host.set_project_root(Some("C:/project"));
        host.on_process("cmd.exe", |_, _| {
            Ok(openidea_plugin::ProcessOutput {
                status: Some(0),
                stdout: "C:\\Windows\\System32\\cmd.exe\r\n".into(),
                stderr: String::new(),
            })
        });
        Main.run_command("monitor", &host.invocation(), None).unwrap();
        assert!(host.finish_terminal("monitor").is_some());
        Main.run_command("build", &host.invocation(), None).unwrap();
        assert!(host.finish_terminal("pio").is_some());
        assert!(host.terminal_writes().is_empty());
    }

    #[test]
    fn only_finite_tasks_get_completion_hold() {
        for (id, name) in [
            ("build", "Build"),
            ("upload", "Upload"),
            ("clean", "Clean"),
            ("test", "Test"),
            ("check", "Check"),
            ("upgrade-core", "Upgrade Core"),
        ] {
            assert_eq!(finite_task_name(id), Some(name));
            let args = finite_task_shell_args(id, shell::Shell::Sh, None, "pio run").unwrap();
            let script = args.last().unwrap();
            assert!(script.contains("sleep 10"), "{id}: {script}");
            assert!(script.contains(name), "{id}: {script}");
        }
        for id in ["monitor", "upload-monitor", "run-command", "terminal"] {
            assert_eq!(finite_task_name(id), None);
            assert!(finite_task_shell_args(id, shell::Shell::Sh, None, "pio run").is_none());
        }
    }

    #[test]
    fn automated_platformio_tasks_include_explicit_project_dir() {
        let _host = MockHost::install().with_capabilities(&["storage"]);
        let root = r"E:\Users\harvey\git\bt-mon";
        for (id, expected) in [
            ("build", " run"),
            ("upload", " run"),
            ("clean", " run"),
            ("test", " test"),
            ("check", " check"),
        ] {
            let command = pio_task_shell_command(
                id,
                "pio",
                "esp32dev",
                root,
                shell::Shell::PowerShell,
            )
            .unwrap();
            assert!(command.contains(expected), "{id}: {command}");
            assert!(
                command.contains(r"--project-dir 'E:\Users\harvey\git\bt-mon'"),
                "{id}: {command}"
            );
            assert!(command.contains(" -e esp32dev"), "{id}: {command}");
        }
        let upload_monitor = pio_task_shell_command(
            "upload-monitor",
            "pio",
            "esp32dev",
            root,
            shell::Shell::Cmd,
        )
        .unwrap();
        assert_eq!(
            upload_monitor
                .matches(r"--project-dir E:\Users\harvey\git\bt-mon")
                .count(),
            2,
            "{upload_monitor}"
        );
        let spaced = pio_task_shell_command(
            "build",
            "pio",
            "",
            r"E:\Users\harvey\git\bt mon",
            shell::Shell::Cmd,
        )
        .unwrap();
        assert!(spaced.contains(" --project-dir ."), "{spaced}");
    }

    #[test]
    fn build_and_interactive_terminal_use_selected_shell_session() {
        let host = MockHost::install().with_capabilities(&[
            "project.read",
            "storage",
            "process:cmd.exe",
            "process:powershell.exe",
        ]);
        host.set_project_root(Some(r"E:/Users/harvey/git/bt-mon"));
        host.on_process("cmd.exe", |_, _| {
            Ok(openidea_plugin::ProcessOutput {
                status: Some(0),
                stdout: r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe"
                    .to_string(),
                stderr: String::new(),
            })
        });
        host::storage::set(SHELL_STORAGE_KEY, "powershell").unwrap();
        Main.run_command("build", &host.invocation(), None).unwrap();
        assert!(host.terminal_writes().is_empty());
        assert!(host.finish_terminal("pio:powershell").is_some());

        Main.run_command("terminal", &host.invocation(), None).unwrap();
        assert!(host.finish_terminal("pio:powershell").is_some());
    }

    #[test]
    fn terminal_exit_reveals_platformio_view() {
        let host = MockHost::install().with_capabilities(&[
            "project.read",
            "storage",
            "process:cmd.exe",
        ]);
        host.set_project_root(Some("C:/project"));
        host.on_process("cmd.exe", |_, _| {
            Ok(openidea_plugin::ProcessOutput {
                status: Some(0),
                stdout: "C:\\Windows\\System32\\cmd.exe\r\n".into(),
                stderr: String::new(),
            })
        });
        let mut plugin = Main::default();
        plugin.activate(&host.context("darwin.platformio")).unwrap();
        Main.run_command("build", &host.invocation(), None).unwrap();
        let event = host.finish_terminal("pio").expect("terminal exit event");
        plugin.handle_events(&[event], &host.invocation());
        assert!(host.revealed_views().iter().any(|view| view == VIEW));
    }

    #[test]
    fn terminal_button_uses_windows_for_msys2_style_root() {
        let host = MockHost::install().with_capabilities(&[
            "project.read",
            "storage",
            "process:cmd.exe",
        ]);
        host.set_project_root(Some("/c/Users/harvey/project"));
        host.on_process("cmd.exe", |_, _| {
            Ok(openidea_plugin::ProcessOutput {
                status: Some(0),
                stdout: String::new(),
                stderr: String::new(),
            })
        });
        // Only process:cmd.exe is granted: a Unix misclassification would try
        // process:sh and fail.
        Main.run_command("terminal", &host.invocation(), None).unwrap();
    }

    #[test]
    fn monitor_command_includes_environment_port_and_baud() {
        let host = MockHost::install().with_capabilities(&[
            "project.read",
            "storage",
            "process:cmd.exe",
        ]);
        host.set_project_root(Some("C:/project"));
        host.open_editor(
            "C:/project/platformio.ini",
            "ini",
            "[platformio]\ndefault_envs = esp32dev\n\n[env:esp32dev]\nplatform = espressif32\nmonitor_speed = 115200\n",
            &[],
        );
        host.on_process("cmd.exe", |_, _| {
            Ok(openidea_plugin::ProcessOutput {
                status: Some(0),
                stdout: String::new(),
                stderr: String::new(),
            })
        });
        host::storage::set("port:C:/project", "COM5").unwrap();
        let project = host.invocation().project().unwrap();
        let shell_cmd =
            monitor_shell_command("C:/project", &project, "esp32dev", shell::Shell::Cmd);
        assert_eq!(
            shell_cmd,
            r"%USERPROFILE%\.platformio\penv\Scripts\pio.exe device monitor -e esp32dev -p COM5 -b 115200 --project-dir C:/project"
        );
        assert_eq!(
            shell::Shell::Cmd.command_args(&shell_cmd),
            vec![
                "/Q".to_string(),
                "/D".to_string(),
                "/C".to_string(),
                shell_cmd.clone(),
            ]
        );
        Main.run_command("monitor", &host.invocation(), None).unwrap();
        assert!(host.terminals().is_empty());
        assert!(host.terminal_writes().is_empty());
        assert!(host.finish_terminal("monitor").is_some());
    }

    #[test]
    fn monitor_uses_unix_shell_command() {
        let host = MockHost::install().with_capabilities(&[
            "project.read",
            "storage",
            "process:sh",
        ]);
        host.set_project_root(Some("/project"));
        host::storage::set("port:/project", "COM5").unwrap();
        let project = host.invocation().project().unwrap();
        let shell_cmd = monitor_shell_command("/project", &project, "", shell::Shell::Sh);
        assert_eq!(
            shell_cmd,
            "~/.platformio/penv/bin/pio device monitor -p COM5 --project-dir '/project'"
        );
        assert_eq!(
            shell::Shell::Sh.command_args(&shell_cmd),
            vec!["-c".to_string(), shell_cmd.clone()]
        );
        Main.run_command("monitor", &host.invocation(), None).unwrap();
        assert!(host.terminals().is_empty());
        assert!(host.finish_terminal("monitor").is_some());
    }

    #[test]
    fn monitor_baud_flag_uses_active_environment_speed() {
        let host = MockHost::install().with_capabilities(&[
            "project.read",
            "storage",
        ]);
        host.set_project_root(Some("/project"));
        host.open_editor(
            "/project/platformio.ini",
            "ini",
            "[platformio]\ndefault_envs = esp32\n\n[env:esp32]\nplatform = espressif32\nmonitor_speed = 115200\n",
            &[],
        );
        host::storage::set("active-env:/project", "esp32").unwrap();
        let project = host.invocation().project().unwrap();
        assert_eq!(
            monitor_baud_flag_shell(&project, "/project"),
            " -b 115200"
        );
    }

    #[test]
    fn monitor_baud_flag_falls_back_when_unconfigured() {
        let host = MockHost::install().with_capabilities(&[
            "project.read",
            "storage",
        ]);
        host.set_project_root(Some("/project"));
        host.open_editor("/project/platformio.ini", "ini", "[env:esp32]\nplatform = espressif32\n", &[]);
        let project = host.invocation().project().unwrap();
        assert_eq!(monitor_baud_flag_shell(&project, "/project"), String::new());
    }

    #[test]
    fn port_picker_puts_auto_first_then_devices() {
        let devices = vec![
            boards::Device {
                port: "COM3".into(),
                description: "USB serial".into(),
                hwid: String::new(),
            },
            boards::Device {
                port: "COM5".into(),
                description: "USB serial 2".into(),
                hwid: String::new(),
            },
        ];
        let items = port_picker_items(&devices);
        assert_eq!(items[0].key, "auto");
        assert_eq!(items[0].label, "Auto (PlatformIO detection)");
        assert_eq!(items[1].key, "COM3");
        assert_eq!(items[2].key, "COM5");
        assert_eq!(port_picker_items(&[])[0].key, "auto");
    }

    #[test]
    fn set_port_auto_clears_override_even_with_no_devices() {
        let host = MockHost::install().with_capabilities(&[
            "project.read",
            "storage",
            "process:python3",
        ]);
        host.set_project_root(Some("/project"));
        host.on_process("python3", |_, _| {
            Ok(openidea_plugin::ProcessOutput {
                status: Some(0),
                stdout: "[]".into(),
                stderr: String::new(),
            })
        });
        host::storage::set("port:/project", "COM3").unwrap();
        host.answer_next_prompt(Some(&["auto"]));
        Main.run_command("set-port", &host.invocation(), None).unwrap();
        assert_eq!(host.storage().get("port:/project"), None);
    }

    #[test]
    fn set_port_explicit_selection_preserves_existing_behavior() {
        let host = MockHost::install().with_capabilities(&[
            "project.read",
            "storage",
            "process:python3",
        ]);
        host.set_project_root(Some("/project"));
        host.on_process("python3", |_, _| {
            Ok(openidea_plugin::ProcessOutput {
                status: Some(0),
                stdout: r#"[{"port":"COM5","description":"USB serial","hwid":""}]"#.into(),
                stderr: String::new(),
            })
        });
        host.answer_next_prompt(Some(&["COM5"]));
        Main.run_command("set-port", &host.invocation(), None).unwrap();
        assert_eq!(
            host.storage().get("port:/project").map(String::as_str),
            Some("COM5")
        );
        assert!(host.notifications().iter().any(|n| n.body.contains("Selected port: COM5")));
    }

    #[test]
    fn clearing_stale_port_restores_automatic_monitor_and_upload_flags() {
        let host = MockHost::install().with_capabilities(&[
            "project.read",
            "storage",
            "process:python3",
        ]);
        host.set_project_root(Some("/project"));
        host.open_editor(
            "/project/platformio.ini",
            "ini",
            "[platformio]\ndefault_envs = esp32dev\n\n[env:esp32dev]\nplatform = espressif32\nmonitor_speed = 115200\n",
            &[],
        );
        host::storage::set("port:/project", "COM3").unwrap();
        assert_eq!(port_flag_shell("/project", "monitor"), " -p COM3");
        assert_eq!(port_flag_shell("/project", "upload"), " --upload-port COM3");
        let project = host.invocation().project().unwrap();
        let stale = monitor_shell_command("/project", &project, "esp32dev", shell::Shell::Sh);
        assert!(stale.contains(" -e esp32dev -p COM3 -b 115200"), "{stale}");

        host.on_process("python3", |_, _| {
            Ok(openidea_plugin::ProcessOutput {
                status: Some(0),
                stdout: "[]".into(),
                stderr: String::new(),
            })
        });
        host.answer_next_prompt(Some(&["auto"]));
        Main.run_command("set-port", &host.invocation(), None).unwrap();
        assert_eq!(host.storage().get("port:/project"), None);
        assert_eq!(port_flag_shell("/project", "monitor"), String::new());
        assert_eq!(port_flag_shell("/project", "upload"), String::new());
        let auto = monitor_shell_command("/project", &project, "esp32dev", shell::Shell::Sh);
        assert!(auto.contains(" -e esp32dev -b 115200"), "{auto}");
        assert!(!auto.contains(" -p "), "{auto}");
        assert!(!auto.contains("COM3"), "{auto}");
    }

    #[test]
    fn denied_process_is_explained() {
        let host = MockHost::install() // no process:python3 grant
            .with_capabilities(&["project.read", "storage"]);
        host.set_project_root(Some("/project"));
        host.open_editor("/project/platformio.ini", "ini", "[env:x]\n", &[]);
        let err = Main.run_command("build", &host.invocation(), None).unwrap_err();
        assert!(err.to_string().contains("process:sh") || err.to_string().contains("process:python3") || err.to_string().contains("not approved"));
    }
}


fn extract_clangd_add_entries(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(pos) = text.find("Add:") {
        let rest = &text[pos + 4..];
        if let Some(start) = rest.find('[') {
            if let Some(end) = rest[start..].find(']') {
                let inner = &rest[start + 1..start + end];
                for part in inner.split(',') {
                    let t = part.trim();
                    if !t.is_empty() && !out.contains(&t.to_string()) {
                        out.push(t.to_string());
                    }
                }
            }
        }
    }
    out
}

fn preserve_clangd_sections(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut result = String::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        if !line.is_empty()
            && !line.starts_with(' ')
            && !line.starts_with('\t')
            && line.trim_end().ends_with(':')
        {
            let key = line.trim().trim_end_matches(':').trim();
            let start = i;
            i += 1;
            while i < lines.len()
                && (lines[i].is_empty()
                    || lines[i].starts_with(' ')
                    || lines[i].starts_with('\t'))
            {
                i += 1;
            }
            if key != "CompileFlags" {
                for l in &lines[start..i] {
                    result.push_str(l);
                    result.push('\n');
                }
                if i < lines.len() && !result.ends_with("\n\n") {
                    result.push('\n');
                }
            }
        } else {
            i += 1;
        }
    }
    result
}

