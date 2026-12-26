//! PlatformIO executable discovery and platform conventions.
//!
//! OpenIDEA's plugin API (v0.1.45 / API 1.8) has no host-OS query, so the host
//! platform must be inferred from the project root path. Windows can arrive in
//! native drive/UNC form or as MSYS2/Cygwin POSIX drive paths (`/c/...`,
//! `/cygdrive/c/...`); Linux and macOS use ordinary POSIX paths.
//!
//! Discovery checks both the standard `penv/Scripts` and `penv/bin`
//! directories on every platform. On Windows it accepts both the current
//! `pio.exe` name and the legacy `platformio.exe` name.

pub const DEFAULT_CORE_DIR: &str = "~/.platformio";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Unix,
    Windows,
}

impl Platform {
    /// Infers the host platform from a project root path.
    ///
    /// Native Windows roots use drive (`C:/...`, `C:\...`) or UNC
    /// (`//server/share/...`) paths. MSYS2/Git Bash and Cygwin can instead
    /// represent a Windows drive as `/c/...` or `/cygdrive/c/...`.
    pub fn from_root(root: &str) -> Self {
        if is_native_windows_root(root) || is_posix_windows_drive(root) {
            Self::Windows
        } else {
            Self::Unix
        }
    }

    /// The shell used when the user has not selected an alternative.
    pub fn default_shell(self) -> Shell {
        Shell::default_for(self)
    }
}

/// True for native Windows drive (`C:/...`, `d:\...`) and UNC (`//server/share`,
/// `\\server\share`) roots. POSIX drive paths such as `/c/...` are ambiguous:
/// they can mean MSYS2/Cygwin on Windows or an ordinary directory on Unix.
pub fn is_native_windows_root(root: &str) -> bool {
    let bytes = root.as_bytes();
    let drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'/' || bytes[2] == b'\\');
    let unc = root.starts_with("//") || root.starts_with(r"\\");
    drive || unc
}

fn is_posix_windows_drive(path: &str) -> bool {
    let rest = if let Some(rest) = path.strip_prefix("/cygdrive/") {
        rest
    } else if let Some(rest) = path.strip_prefix('/') {
        rest
    } else {
        return false;
    };
    let mut chars = rest.chars();
    let Some(drive) = chars.next() else {
        return false;
    };
    if !drive.is_ascii_alphabetic() {
        return false;
    }
    matches!(chars.next(), None | Some('/'))
}

/// Shells the plugin can drive, including the OS defaults and detected
/// Windows alternatives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shell {
    Sh,
    Cmd,
    PowerShell,
    Pwsh,
    Msys2,
    Cygwin,
}

impl Shell {
    /// Selects the guaranteed OS default: `cmd.exe` on Windows and `sh` on
    /// Linux/macOS. Do not assume PowerShell, Bash, MSYS2, or Cygwin exist.
    pub fn default_for(platform: Platform) -> Self {
        match platform {
            Platform::Windows => Self::Cmd,
            Platform::Unix => Self::Sh,
        }
    }

    /// Stable id used in the picker and persisted in settings/storage.
    pub fn id(self) -> &'static str {
        match self {
            Self::Sh => "sh",
            Self::Cmd => "cmd.exe",
            Self::PowerShell => "powershell",
            Self::Pwsh => "pwsh",
            Self::Msys2 => "msys2",
            Self::Cygwin => "cygwin",
        }
    }

    /// Parses a persisted id (with common executable-name aliases).
    pub fn from_id(id: &str) -> Option<Self> {
        match id.trim().to_ascii_lowercase().as_str() {
            "sh" => Some(Self::Sh),
            "cmd" | "cmd.exe" => Some(Self::Cmd),
            "powershell" | "powershell.exe" | "windows powershell" => Some(Self::PowerShell),
            "pwsh" | "pwsh.exe" | "powershell 7" => Some(Self::Pwsh),
            "msys2" => Some(Self::Msys2),
            "cygwin" => Some(Self::Cygwin),
            _ => None,
        }
    }

    /// Label shown in the shell picker.
    pub fn label(self) -> &'static str {
        match self {
            Self::Sh => "sh",
            Self::Cmd => "cmd.exe",
            Self::PowerShell => "Windows PowerShell",
            Self::Pwsh => "PowerShell 7 (pwsh)",
            Self::Msys2 => "MSYS2",
            Self::Cygwin => "Cygwin",
        }
    }

    /// The executable name used for host process and terminal launches.
    pub fn program(self) -> &'static str {
        match self {
            Self::Sh => "sh",
            Self::Cmd => "cmd.exe",
            Self::PowerShell => "powershell.exe",
            Self::Pwsh => "pwsh.exe",
            Self::Msys2 | Self::Cygwin => "bash.exe",
        }
    }

    /// Arguments for running one non-interactive shell command.
    /// Automated commands must not depend on shell startup/profile files.
    pub fn command_args(self, command: &str) -> Vec<String> {
        match self {
            Self::Sh => vec!["-c".to_string(), command.to_string()],
            // Non-login, non-interactive: do not read profile/startup files that
            // could change the working directory.
            Self::Msys2 | Self::Cygwin => vec!["-c".to_string(), command.to_string()],
            Self::Cmd => vec![
                "/Q".to_string(),
                "/D".to_string(),
                "/C".to_string(),
                command.to_string(),
            ],
            Self::PowerShell | Self::Pwsh => vec![
                "-NoLogo".to_string(),
                "-NoProfile".to_string(),
                "-Command".to_string(),
                command.to_string(),
            ],
        }
    }

    /// Quotes one argument for this shell (used for explicit project paths).
    pub fn quote_arg(self, value: &str) -> String {
        match self {
            Self::Sh | Self::Msys2 | Self::Cygwin => posix_quote(value),
            Self::Cmd => format!("\"{}\"", value.replace('"', "\"\"")),
            Self::PowerShell | Self::Pwsh => format!("'{}'", value.replace('\'', "''")),
        }
    }

    /// Arguments for launching an interactive shell with the PlatformIO
    /// virtualenv directories prepended to PATH.
    pub fn interactive_args(self, platform: Platform) -> Vec<String> {
        match self {
            Self::Sh => vec![
                "-c".to_string(),
                format!(
                    "export PATH=\"{}:$PATH\"; exec sh -i",
                    self.path_prefix(platform)
                ),
            ],
            Self::Cmd => vec![
                "/Q".to_string(),
                "/D".to_string(),
                "/K".to_string(),
                format!("set PATH={};%PATH%", self.path_prefix(platform)),
            ],
            Self::PowerShell | Self::Pwsh => vec![
                "-NoLogo".to_string(),
                "-NoExit".to_string(),
                "-Command".to_string(),
                format!(
                    "$env:PATH = \"{};$env:PATH\"",
                    self.path_prefix(platform)
                ),
            ],
            Self::Msys2 | Self::Cygwin => vec![
                "-c".to_string(),
                format!(
                    "export PATH=\"{}:$PATH\"; exec bash --login -i",
                    self.path_prefix(platform)
                ),
            ],
        }
    }

    /// Non-interactive arguments that execute the discovered shell path even
    /// when the host's approved `bash.exe` grant points at another bash on PATH.
    pub fn command_args_with_executable(self, executable: Option<&str>, command: &str) -> Vec<String> {
        match (self, executable) {
            (Self::Msys2 | Self::Cygwin, Some(path)) => {
                let exe = posix_quote(&path.replace('\\', "/"));
                vec![
                    "-c".to_string(),
                    format!("exec {} -c \"$1\"", exe),
                    "platformio".to_string(),
                    command.to_string(),
                ]
            }
            _ => self.command_args(command),
        }
    }

    /// Arguments for a finite automated command that print a completion status,
    /// keep the terminal alive for `delay_seconds`, then exit with the original
    /// command's exit code.
    pub fn finite_command_args(
        self,
        executable: Option<&str>,
        command: &str,
        command_name: &str,
        delay_seconds: u32,
    ) -> Vec<String> {
        let wrapped = self.completion_delayed_command(command, command_name, delay_seconds);
        match self {
            Self::Cmd => vec![
                "/Q".to_string(),
                "/D".to_string(),
                "/V:ON".to_string(),
                "/C".to_string(),
                wrapped,
            ],
            _ => self.command_args_with_executable(executable, &wrapped),
        }
    }

    fn completion_delayed_command(
        self,
        command: &str,
        command_name: &str,
        delay_seconds: u32,
    ) -> String {
        match self {
            Self::Cmd => cmd_completion_command(command, command_name, delay_seconds),
            Self::PowerShell | Self::Pwsh => {
                powershell_completion_command(command, command_name, delay_seconds)
            }
            Self::Sh | Self::Msys2 | Self::Cygwin => {
                posix_completion_command(command, command_name, delay_seconds)
            }
        }
    }

    /// Interactive arguments for a discovered bash executable, so an MSYS2
    /// launch cannot accidentally hand off to Git Bash or Cygwin via PATH.
    pub fn interactive_args_with_executable(
        self,
        platform: Platform,
        executable: Option<&str>,
    ) -> Vec<String> {
        match (self, executable) {
            (Self::Msys2 | Self::Cygwin, Some(path)) => vec![
                "-c".to_string(),
                format!(
                    "export PATH=\"{}:$PATH\"; exec {} --login -i",
                    self.path_prefix(platform),
                    posix_quote(&path.replace('\\', "/"))
                ),
            ],
            _ => self.interactive_args(platform),
        }
    }

    /// PATH entries for both PlatformIO virtualenv layouts, in the shell's
    /// syntax and platform preference order.
    pub fn path_prefix(self, platform: Platform) -> String {
        match self {
            Self::Sh => sh_path_prefix(platform),
            Self::Cmd => match platform {
                Platform::Windows => {
                    "%USERPROFILE%\\.platformio\\penv\\Scripts;%USERPROFILE%\\.platformio\\penv\\bin"
                        .to_string()
                }
                Platform::Unix => sh_path_prefix(platform),
            },
            Self::PowerShell | Self::Pwsh => {
                "$env:USERPROFILE\\.platformio\\penv\\Scripts;$env:USERPROFILE\\.platformio\\penv\\bin"
                    .to_string()
            }
            Self::Msys2 | Self::Cygwin => sh_path_prefix(Platform::Windows),
        }
    }

    /// Converts a discovered path into a form the shell expands and executes.
    /// Unix shells expand `~/`; cmd needs `%USERPROFILE%`; PowerShell uses
    /// `$env:USERPROFILE` and the call operator for quoted paths.
    pub fn command_path(self, path: &str) -> String {
        match self {
            Self::Sh | Self::Msys2 | Self::Cygwin => {
                if path.starts_with("~/") || path.starts_with(r"~\") {
                    // Tilde expansion is the only safe way to use the home
                    // directory: quoting it would suppress the expansion.
                    path.to_string()
                } else {
                    posix_quote(path)
                }
            }
            Self::Cmd => {
                if let Some(rest) = path.strip_prefix("~/") {
                    format!("%USERPROFILE%\\{}", rest.replace('/', "\\"))
                } else if let Some(rest) = path.strip_prefix(r"~\") {
                    format!("%USERPROFILE%\\{}", rest.replace('/', "\\"))
                } else {
                    path.replace('/', "\\")
                }
            }
            Self::PowerShell | Self::Pwsh => {
                if let Some(rest) = path.strip_prefix("~/") {
                    format!("& \"$env:USERPROFILE\\{}\"", rest.replace('/', "\\"))
                } else if let Some(rest) = path.strip_prefix(r"~\") {
                    format!("& \"$env:USERPROFILE\\{}\"", rest.replace('/', "\\"))
                } else {
                    format!("& \"{}\"", path.replace('/', "\\"))
                }
            }
        }
    }
}

/// Windows shells that can be discovered from absolute executable paths.
///
/// Detection is intentionally separate from [`Shell::default_for`]; finding
/// these shells never changes the hard fallback. Automatic selection uses
/// [`automatic_shell`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DetectedShellKind {
    Cmd,
    PowerShell,
    Pwsh,
    Msys2,
    Cygwin,
}

#[allow(dead_code)]
impl DetectedShellKind {
    /// Stable detection output order (automatic priority, then optional shells).
    pub const WINDOWS: [Self; 5] = [
        Self::Msys2,
        Self::Pwsh,
        Self::PowerShell,
        Self::Cmd,
        Self::Cygwin,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::Cmd => "cmd.exe",
            Self::PowerShell => "powershell",
            Self::Pwsh => "pwsh",
            Self::Msys2 => "msys2",
            Self::Cygwin => "cygwin",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Cmd => "cmd.exe",
            Self::PowerShell => "Windows PowerShell",
            Self::Pwsh => "PowerShell 7 (pwsh)",
            Self::Msys2 => "MSYS2",
            Self::Cygwin => "Cygwin",
        }
    }

    pub fn executable(self) -> &'static str {
        match self {
            Self::Cmd => "cmd.exe",
            Self::PowerShell => "powershell.exe",
            Self::Pwsh => "pwsh.exe",
            Self::Msys2 | Self::Cygwin => "bash.exe",
        }
    }

    pub fn shell(self) -> Shell {
        match self {
            Self::Cmd => Shell::Cmd,
            Self::PowerShell => Shell::PowerShell,
            Self::Pwsh => Shell::Pwsh,
            Self::Msys2 => Shell::Msys2,
            Self::Cygwin => Shell::Cygwin,
        }
    }
}

/// One installed alternate shell found during discovery.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetectedShell {
    pub kind: DetectedShellKind,
    pub path: String,
}

/// Windows executables searched on PATH by the discovery probe.
const WINDOWS_SHELL_COMMANDS: &[&str] = &[
    "cmd.exe",
    "powershell.exe",
    "pwsh.exe",
    "bash.exe",
    "cygpath.exe",
    "pacman.exe",
];

/// Conventional Windows install locations checked even when not on PATH.
/// These use only environment variables and paths that do not require quoting
/// when passed through `cmd.exe`.
const WINDOWS_SHELL_PATHS: &[&str] = &[
    r"%SystemRoot%\System32\cmd.exe",
    r"%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe",
    r"%SystemDrive%\msys64\usr\bin\bash.exe",
    r"%SystemDrive%\msys32\usr\bin\bash.exe",
    r"%SystemDrive%\msys2\usr\bin\bash.exe",
    r"%SystemDrive%\cygwin64\bin\bash.exe",
    r"%SystemDrive%\cygwin\bin\bash.exe",
];

/// Builds a single `cmd.exe /C` probe that prints paths for installed
/// alternate shells. It uses only built-in `where` / `if exist` commands.
pub fn windows_shell_probe_command() -> String {
    let mut parts = Vec::new();
    for executable in WINDOWS_SHELL_COMMANDS {
        parts.push(format!("where {executable} 2>nul"));
    }
    for path in WINDOWS_SHELL_PATHS {
        parts.push(format!("if exist {path} echo {path}"));
    }
    parts.join(" & ")
}

fn classify_windows_shell_path(path: &str) -> Option<DetectedShellKind> {
    let normalized = path.trim().replace('/', "\\").to_ascii_lowercase();
    let file = normalized.rsplit('\\').next()?;
    match file {
        "cmd.exe" => Some(DetectedShellKind::Cmd),
        "powershell.exe" => Some(DetectedShellKind::PowerShell),
        "pwsh.exe" => Some(DetectedShellKind::Pwsh),
        "bash.exe" | "sh.exe" | "pacman.exe" | "cygpath.exe" => {
            let mut cygwin = false;
            let mut msys2 = false;
            for component in normalized.split('\\') {
                match component {
                    "cygwin" | "cygwin32" | "cygwin64" => cygwin = true,
                    "msys" | "msys2" | "msys32" | "msys64" => msys2 = true,
                    _ => {}
                }
            }
            if cygwin {
                Some(DetectedShellKind::Cygwin)
            } else if msys2 {
                Some(DetectedShellKind::Msys2)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Classifies discovered executable paths into the supported Windows shells.
/// Results are ordered by [`DetectedShellKind::WINDOWS`] and deduplicated by
/// kind so the first discovered path wins.
pub fn detect_windows_shells_from_paths<I, S>(paths: I) -> Vec<DetectedShell>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let paths: Vec<String> = paths
        .into_iter()
        .map(|p| p.as_ref().trim().to_string())
        .filter(|p| !p.is_empty())
        .collect();
    let mut found = Vec::new();
    for kind in windows_shell_priority()
        .into_iter()
        .chain([DetectedShellKind::Cygwin])
    {
        if let Some(path) = paths
            .iter()
            .find(|path| classify_windows_shell_path(path) == Some(kind))
        {
            found.push(DetectedShell {
                kind,
                path: path.clone(),
            });
        }
    }
    found
}

/// Parses newline-separated paths printed by [`windows_shell_probe_command`].
pub fn parse_shell_probe_output(platform: Platform, stdout: &str) -> Vec<DetectedShell> {
    if platform != Platform::Windows {
        return Vec::new();
    }
    detect_windows_shells_from_paths(stdout.lines())
}

/// The single Windows automatic shell selection order, highest priority first:
/// 1. MSYS2 Bash (`msys2`)
/// 2. PowerShell 7 (`pwsh`)
/// 3. Windows PowerShell 5.1 (`powershell.exe`)
/// 4. CMD (`cmd.exe`)
///
/// Git Bash and Cygwin are intentionally absent: they must never be chosen as
/// MSYS2 Bash. Unix (Linux/macOS) selects `sh` automatically instead.
pub fn windows_shell_priority() -> [DetectedShellKind; 4] {
    [
        DetectedShellKind::Msys2,
        DetectedShellKind::Pwsh,
        DetectedShellKind::PowerShell,
        DetectedShellKind::Cmd,
    ]
}

/// Chooses the first installed Windows shell in [`windows_shell_priority`]
/// order. Only shells discovered from actual executable paths win before the
/// built-in CMD fallback; Unix always keeps `sh`.
pub fn automatic_shell(platform: Platform, detected: &[DetectedShell]) -> Shell {
    match platform {
        Platform::Unix => Shell::Sh,
        Platform::Windows => {
            for kind in windows_shell_priority() {
                if detected.iter().any(|entry| entry.kind == kind) {
                    return kind.shell();
                }
            }
            Shell::Cmd
        }
    }
}

/// Shell choices for the picker, ordered by automatic selection priority on
/// Windows. Unix keeps its existing supported choice.
pub fn available_shells(platform: Platform, detected: &[DetectedShell]) -> Vec<Shell> {
    match platform {
        Platform::Unix => vec![Shell::Sh],
        Platform::Windows => {
            let mut shells = Vec::new();
            for kind in windows_shell_priority() {
                let shell = kind.shell();
                if shell == Shell::Cmd || detected.iter().any(|entry| entry.kind == kind) {
                    shells.push(shell);
                }
            }
            if detected.iter().any(|entry| entry.kind == DetectedShellKind::Cygwin) {
                shells.push(Shell::Cygwin);
            }
            shells
        }
    }
}

/// Resolves a persisted shell choice against the currently available options.
/// With no explicit choice (or an unavailable one), automatic selection picks
/// the first installed shell by the documented Windows priority.
pub fn resolve_shell(
    platform: Platform,
    detected: &[DetectedShell],
    selected: Option<&str>,
) -> Shell {
    let available = available_shells(platform, detected);
    selected
        .and_then(Shell::from_id)
        .filter(|shell| available.contains(shell))
        .unwrap_or_else(|| automatic_shell(platform, detected))
}

/// Resolved shell together with the absolute executable path discovered for it.
pub fn resolve_shell_with_path(
    platform: Platform,
    detected: &[DetectedShell],
    selected: Option<&str>,
) -> (Shell, Option<String>) {
    let shell = resolve_shell(platform, detected, selected);
    let path = detected
        .iter()
        .find(|entry| entry.kind.shell() == shell)
        .map(|entry| entry.path.clone());
    (shell, path)
}

fn posix_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

fn posix_completion_command(command: &str, command_name: &str, delay_seconds: u32) -> String {
    let name = posix_quote(command_name);
    format!(
        "{command}\npio_exit=$?\nif [ \"$pio_exit\" -eq 0 ]; then\n  printf '\\n[PlatformIO] %s: success (exit code %s). Terminal will close in {delay_seconds} seconds.\\n' {name} \"$pio_exit\"\nelse\n  printf '\\n[PlatformIO] %s: failure (exit code %s). Terminal will close in {delay_seconds} seconds.\\n' {name} \"$pio_exit\"\nfi\nsleep {delay_seconds}\nexit \"$pio_exit\""
    )
}

fn powershell_completion_command(command: &str, command_name: &str, delay_seconds: u32) -> String {
    let name = command_name
        .replace('`', "``")
        .replace('"', "`\"")
        .replace('$', "`$");
    format!(
        "{command}; $pioExit = $LASTEXITCODE; if ($null -eq $pioExit) {{ $pioExit = 0 }}; $pioStatus = 'failure'; if ($pioExit -eq 0) {{ $pioStatus = 'success' }}; Write-Host \"[PlatformIO] {name}: $pioStatus (exit code $pioExit). Terminal will close in {delay_seconds} seconds.\"; Start-Sleep -Seconds {delay_seconds}; exit $pioExit"
    )
}

fn cmd_completion_command(command: &str, command_name: &str, delay_seconds: u32) -> String {
    let name: String = command_name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | ':' | '_' | '-'))
        .collect();
    let ping_count = delay_seconds.saturating_add(1);
    format!(
        "{command} & set PIO_EXIT=!ERRORLEVEL!& if not errorlevel 1 (echo [PlatformIO] {name}: success, exit code !PIO_EXIT!. Terminal will close in {delay_seconds} seconds.) else (echo [PlatformIO] {name}: failure, exit code !PIO_EXIT!. Terminal will close in {delay_seconds} seconds.) & timeout /T {delay_seconds} /NOBREAK >nul 2>nul || ping -n {ping_count} 127.0.0.1 >nul & exit /B !PIO_EXIT!"
    )
}

/// Candidate executable paths relative to the PlatformIO Core directory.
///
/// Unix keeps `penv/bin/pio` first to preserve the existing Linux/macOS
/// behavior, and falls back to `penv/Scripts/pio`. Windows checks both
/// directories for `pio.exe` and the legacy `platformio.exe`, preferring the
/// conventional `Scripts` directory.
pub fn relative_candidates(platform: Platform) -> &'static [&'static str] {
    match platform {
        Platform::Unix => &["penv/bin/pio", "penv/Scripts/pio"],
        Platform::Windows => &[
            "penv/Scripts/pio.exe",
            "penv/Scripts/platformio.exe",
            "penv/bin/pio.exe",
            "penv/bin/platformio.exe",
        ],
    }
}

fn join_core(core_dir: &str, relative: &str) -> String {
    if core_dir.is_empty() {
        relative.to_string()
    } else if core_dir.ends_with('/') || core_dir.ends_with('\\') {
        format!("{core_dir}{relative}")
    } else {
        format!("{core_dir}/{relative}")
    }
}

/// Full candidate executable paths, in discovery order.
#[allow(dead_code)]
pub fn candidates(core_dir: &str, platform: Platform) -> Vec<String> {
    relative_candidates(platform)
        .iter()
        .map(|relative| join_core(core_dir, relative))
        .collect()
}

/// Returns the first candidate executable for which `exists` is true.
#[allow(dead_code)]
pub fn find_pio(
    core_dir: &str,
    platform: Platform,
    mut exists: impl FnMut(&str) -> bool,
) -> Option<String> {
    candidates(core_dir, platform)
        .into_iter()
        .find(|path| exists(path))
}

/// The path to use when no candidate was found on disk, preserving the
/// existing `penv/bin/pio` default on Unix and the conventional Windows
/// `penv/Scripts/pio.exe` default on Windows.
pub fn default_pio_path(core_dir: &str, platform: Platform) -> String {
    join_core(core_dir, relative_candidates(platform)[0])
}

/// Every supported Core executable layout, independent of the inferred host
/// platform. Used when a runtime probe can determine the real installation
/// instead of guessing from the project path.
pub const ALL_RELATIVE_CANDIDATES: &[&str] = &[
    "penv/Scripts/pio.exe",
    "penv/Scripts/platformio.exe",
    "penv/bin/pio.exe",
    "penv/bin/platformio.exe",
    "penv/bin/pio",
    "penv/Scripts/pio",
];

/// Full candidate paths across both Unix and Windows virtualenv layouts.
pub fn all_candidates(core_dir: &str) -> Vec<String> {
    ALL_RELATIVE_CANDIDATES
        .iter()
        .map(|relative| join_core(core_dir, relative))
        .collect()
}

/// Returns the first existing PlatformIO executable across all layouts.
pub fn find_pio_any(
    core_dir: &str,
    mut exists: impl FnMut(&str) -> bool,
) -> Option<String> {
    all_candidates(core_dir).into_iter().find(|path| exists(path))
}

/// Python shim used to launch the discovered PlatformIO executable through
/// the approved `python3` grant. The shim probes both `bin` and `Scripts`
/// at runtime so a Core installed after the plugin loaded is still found.
#[allow(dead_code)]
pub fn python_shim(platform: Platform) -> String {
    python_shim_for(relative_candidates(platform))
}

/// Platform-independent Python shim probing every supported Core layout.
pub fn python_shim_all() -> String {
    python_shim_for(ALL_RELATIVE_CANDIDATES)
}

fn python_shim_for(candidates: &[&str]) -> String {
    let list = candidates
        .iter()
        .map(|relative| format!("\"{relative}\""))
        .collect::<Vec<_>>()
        .join(", ");
    let first = candidates[0];
    format!(
        "import os,sys\n\
         pio=os.path.expanduser('{DEFAULT_CORE_DIR}')\n\
         for rel in [{list}]:\n\
         \x20   p=os.path.normpath(os.path.join(pio,rel))\n\
         \x20   if os.path.isfile(p):\n\
         \x20       os.execv(p,[p]+sys.argv[1:])\n\
         p=os.path.normpath(os.path.join(pio,'{first}'))\n\
         os.execv(p,[p]+sys.argv[1:])"
    )
}

/// Shell PATH prefix (without the trailing `:$PATH`) containing both
/// PlatformIO virtualenv directories, in platform preference order.
pub fn sh_path_prefix(platform: Platform) -> String {
    match platform {
        Platform::Unix => "$HOME/.platformio/penv/bin:$HOME/.platformio/penv/Scripts".to_string(),
        Platform::Windows => "$HOME/.platformio/penv/Scripts:$HOME/.platformio/penv/bin".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CORE: &str = "~/.platformio";

    #[test]
    fn infers_platform_from_root_path() {
        assert_eq!(Platform::from_root("/project"), Platform::Unix);
        assert_eq!(Platform::from_root("/Users/harvey/project"), Platform::Unix);
        assert_eq!(Platform::from_root("/home/harvey/project"), Platform::Unix);
        assert_eq!(Platform::from_root("/mnt/c/Users/harvey/project"), Platform::Unix);
        assert_eq!(Platform::from_root("C:/Users/harvey/project"), Platform::Windows);
        assert_eq!(Platform::from_root("d:\\work\\project"), Platform::Windows);
        assert_eq!(Platform::from_root("//server/share/project"), Platform::Windows);
        assert_eq!(Platform::from_root(r"\\server\share\project"), Platform::Windows);
    }

    #[test]
    fn recognizes_msys2_and_cygwin_windows_paths_in_posix_form() {
        assert_eq!(
            Platform::from_root("/c/Users/harvey/project"),
            Platform::Windows
        );
        assert_eq!(
            Platform::from_root("/C/Users/harvey/project"),
            Platform::Windows
        );
        assert_eq!(Platform::from_root("/d/work/project"), Platform::Windows);
        assert_eq!(
            Platform::from_root("/cygdrive/c/Users/harvey/project"),
            Platform::Windows
        );
        assert_eq!(Platform::from_root("/cygdrive/d/work"), Platform::Windows);
        // Ordinary POSIX paths and WSL mounts stay Unix.
        assert_eq!(Platform::from_root("/Users/harvey/project"), Platform::Unix);
        assert_eq!(Platform::from_root("/cygdrive"), Platform::Unix);
        assert_eq!(Platform::from_root("/mnt/c/Users/harvey/project"), Platform::Unix);
    }

    #[test]
    fn unix_candidates_prefer_bin_and_also_check_scripts() {
        assert_eq!(
            candidates(CORE, Platform::Unix),
            vec![
                "~/.platformio/penv/bin/pio".to_string(),
                "~/.platformio/penv/Scripts/pio".to_string(),
            ]
        );
    }

    #[test]
    fn windows_candidates_check_both_dirs_and_both_names() {
        assert_eq!(
            candidates(CORE, Platform::Windows),
            vec![
                "~/.platformio/penv/Scripts/pio.exe".to_string(),
                "~/.platformio/penv/Scripts/platformio.exe".to_string(),
                "~/.platformio/penv/bin/pio.exe".to_string(),
                "~/.platformio/penv/bin/platformio.exe".to_string(),
            ]
        );
    }

    #[test]
    fn join_core_handles_trailing_separator() {
        assert_eq!(
            candidates("~/.platformio/", Platform::Unix),
            vec![
                "~/.platformio/penv/bin/pio".to_string(),
                "~/.platformio/penv/Scripts/pio".to_string(),
            ]
        );
    }

    #[test]
    fn find_pio_uses_first_existing_candidate() {
        let unix = find_pio(CORE, Platform::Unix, |path| path.ends_with("Scripts/pio"))
            .expect("fallback candidate");
        assert_eq!(unix, "~/.platformio/penv/Scripts/pio");

        let windows_msys = find_pio(CORE, Platform::Windows, |path| {
            path == "~/.platformio/penv/bin/pio.exe"
        })
        .expect("MSYS2 bin candidate");
        assert_eq!(windows_msys, "~/.platformio/penv/bin/pio.exe");

        let windows_legacy = find_pio(CORE, Platform::Windows, |path| {
            path == "~/.platformio/penv/Scripts/platformio.exe"
        })
        .expect("legacy platformio.exe candidate");
        assert_eq!(windows_legacy, "~/.platformio/penv/Scripts/platformio.exe");
    }

    #[test]
    fn find_pio_returns_none_when_no_candidate_exists() {
        assert_eq!(find_pio(CORE, Platform::Unix, |_| false), None);
        assert_eq!(find_pio(CORE, Platform::Windows, |_| false), None);
    }

    #[test]
    fn default_path_preserves_linux_macos_behavior() {
        assert_eq!(
            default_pio_path(CORE, Platform::Unix),
            "~/.platformio/penv/bin/pio"
        );
        assert_eq!(
            default_pio_path(CORE, Platform::Windows),
            "~/.platformio/penv/Scripts/pio.exe"
        );
    }

    #[test]
    fn python_shim_checks_all_platform_candidates() {
        let unix = python_shim(Platform::Unix);
        assert!(unix.contains("\"penv/bin/pio\""));
        assert!(unix.contains("\"penv/Scripts/pio\""));
        assert!(unix.ends_with("os.execv(p,[p]+sys.argv[1:])"));

        let windows = python_shim(Platform::Windows);
        for expected in [
            "\"penv/Scripts/pio.exe\"",
            "\"penv/Scripts/platformio.exe\"",
            "\"penv/bin/pio.exe\"",
            "\"penv/bin/platformio.exe\"",
        ] {
            assert!(windows.contains(expected), "missing {expected} in {windows}");
        }
    }

    #[test]
    fn platform_independent_shim_and_lookup_cover_both_layouts() {
        let shim = python_shim_all();
        for expected in [
            "\"penv/Scripts/pio.exe\"",
            "\"penv/bin/pio.exe\"",
            "\"penv/bin/pio\"",
            "\"penv/Scripts/pio\"",
        ] {
            assert!(shim.contains(expected), "missing {expected} in {shim}");
        }
        assert_eq!(
            find_pio_any(CORE, |path| path == "~/.platformio/penv/bin/pio"),
            Some("~/.platformio/penv/bin/pio".to_string())
        );
        assert_eq!(
            find_pio_any(CORE, |path| path == "~/.platformio/penv/Scripts/pio.exe"),
            Some("~/.platformio/penv/Scripts/pio.exe".to_string())
        );
    }

    #[test]
    fn native_windows_root_validation() {
        assert!(is_native_windows_root("C:/project"));
        assert!(is_native_windows_root(r"d:\work"));
        assert!(is_native_windows_root("//server/share"));
        assert!(is_native_windows_root(r"\\server\share"));
        // POSIX drive paths are ambiguous and are not native Windows roots.
        assert!(!is_native_windows_root("/c/Users/harvey/project"));
        assert!(!is_native_windows_root("/project"));
    }

    #[test]
    fn shell_path_includes_both_venv_directories() {
        assert_eq!(
            sh_path_prefix(Platform::Unix),
            "$HOME/.platformio/penv/bin:$HOME/.platformio/penv/Scripts"
        );
        assert_eq!(
            sh_path_prefix(Platform::Windows),
            "$HOME/.platformio/penv/Scripts:$HOME/.platformio/penv/bin"
        );
    }

    #[test]
    fn selects_os_default_shell_without_assuming_other_shells() {
        assert_eq!(Shell::default_for(Platform::Windows), Shell::Cmd);
        assert_eq!(Shell::default_for(Platform::Unix), Shell::Sh);
        assert_eq!(Platform::Windows.default_shell().program(), "cmd.exe");
        assert_eq!(Platform::Unix.default_shell().program(), "sh");
        assert_eq!(
            Shell::default_for(Platform::from_root("C:/Users/harvey/project")),
            Shell::Cmd
        );
        assert_eq!(
            Shell::default_for(Platform::from_root("/Users/harvey/project")),
            Shell::Sh
        );
    }

    #[test]
    fn shell_command_arguments_match_each_shell_dialect() {
        assert_eq!(
            Shell::Sh.command_args("echo ok"),
            vec!["-c".to_string(), "echo ok".to_string()]
        );
        assert_eq!(
            Shell::Cmd.command_args("echo ok"),
            vec![
                "/Q".to_string(),
                "/D".to_string(),
                "/C".to_string(),
                "echo ok".to_string(),
            ]
        );
        assert_eq!(Shell::Sh.program(), "sh");
        assert_eq!(Shell::Cmd.program(), "cmd.exe");
    }

    #[test]
    fn interactive_shell_sets_path_for_each_dialect() {
        assert_eq!(
            Shell::Sh.interactive_args(Platform::Unix),
            vec![
                "-c".to_string(),
                "export PATH=\"$HOME/.platformio/penv/bin:$HOME/.platformio/penv/Scripts:$PATH\"; exec sh -i"
                    .to_string(),
            ]
        );
        assert_eq!(
            Shell::Cmd.interactive_args(Platform::Windows),
            vec![
                "/Q".to_string(),
                "/D".to_string(),
                "/K".to_string(),
                "set PATH=%USERPROFILE%\\.platformio\\penv\\Scripts;%USERPROFILE%\\.platformio\\penv\\bin;%PATH%"
                    .to_string(),
            ]
        );
    }

    #[test]
    fn windows_command_keeps_pio_path_expandable_without_extra_quotes() {
        let pio = Shell::Cmd.command_path("~/.platformio/penv/bin/pio.exe");
        assert_eq!(pio, r"%USERPROFILE%\.platformio\penv\bin\pio.exe");
        let command = format!("{pio} device monitor -e esp32dev -p COM3 -b 115200");
        let args = Shell::Cmd.command_args(&command);
        assert_eq!(
            args,
            vec![
                "/Q".to_string(),
                "/D".to_string(),
                "/C".to_string(),
                command,
            ]
        );
        // cmd.exe receives the command as one argument; its surrounding
        // quotation is added by the process launcher. The launcher escapes
        // embedded quotes in a way cmd.exe does not understand, so cmd
        // commands avoid quotes (lib.rs prepends the Core directory to PATH).
        assert!(!args[3].starts_with('"'));
        assert!(!args[3].ends_with('"'));
        assert!(!args[3].contains('/'));
    }

    #[test]
    fn command_paths_use_shell_expansion() {
        assert_eq!(
            Shell::Sh.command_path("~/.platformio/penv/bin/pio"),
            "~/.platformio/penv/bin/pio"
        );
        assert_eq!(
            Shell::Cmd.command_path("~/.platformio/penv/bin/pio.exe"),
            "%USERPROFILE%\\.platformio\\penv\\bin\\pio.exe"
        );
        assert_eq!(
            Shell::Cmd.path_prefix(Platform::Windows),
            "%USERPROFILE%\\.platformio\\penv\\Scripts;%USERPROFILE%\\.platformio\\penv\\bin"
        );
        // Absolute Unix paths with spaces must be quoted; tilde paths are
        // left unquoted so the shell expands them.
        assert_eq!(
            Shell::Sh.command_path("/home/John Smith/.platformio/penv/bin/pio"),
            "'/home/John Smith/.platformio/penv/bin/pio'"
        );
    }

    #[test]
    fn windows_shell_detection_finds_supported_shells_in_priority_order() {
        let output = "\
            C:\\Program Files\\Git\\usr\\bin\\bash.exe\r\n\
            C:\\msys64\\usr\\bin\\bash.exe\r\n\
            C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe\r\n\
            C:\\Users\\harvey\\AppData\\Local\\Microsoft\\WindowsApps\\pwsh.exe\r\n\
            C:\\cygwin64\\bin\\bash.exe\r\n\
            C:\\Windows\\System32\\cmd.exe\r\n\
            C:\\Users\\harvey\\AppData\\Local\\Microsoft\\WindowsApps\\pwsh.exe\r\n";
        assert_eq!(
            parse_shell_probe_output(Platform::Windows, output),
            vec![
                DetectedShell {
                    kind: DetectedShellKind::Msys2,
                    path: r"C:\msys64\usr\bin\bash.exe".to_string(),
                },
                DetectedShell {
                    kind: DetectedShellKind::Pwsh,
                    path: r"C:\Users\harvey\AppData\Local\Microsoft\WindowsApps\pwsh.exe".to_string(),
                },
                DetectedShell {
                    kind: DetectedShellKind::PowerShell,
                    path: r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe".to_string(),
                },
                DetectedShell {
                    kind: DetectedShellKind::Cmd,
                    path: r"C:\Windows\System32\cmd.exe".to_string(),
                },
                DetectedShell {
                    kind: DetectedShellKind::Cygwin,
                    path: r"C:\cygwin64\bin\bash.exe".to_string(),
                },
            ]
        );
    }

    #[test]
    fn shell_detection_classifies_msys_and_cygwin_helpers() {
        let found = detect_windows_shells_from_paths([
            r"C:\msys64\usr\bin\cygpath.exe",
            r"C:\msys64\usr\bin\pacman.exe",
            r"C:\cygwin64\bin\cygpath.exe",
            r"C:\Program Files\Git\usr\bin\bash.exe",
        ]);
        assert_eq!(
            found,
            vec![
                DetectedShell {
                    kind: DetectedShellKind::Msys2,
                    path: r"C:\msys64\usr\bin\cygpath.exe".to_string(),
                },
                DetectedShell {
                    kind: DetectedShellKind::Cygwin,
                    path: r"C:\cygwin64\bin\cygpath.exe".to_string(),
                },
            ]
        );
    }

    #[test]
    fn shell_detection_normalizes_slashes_and_ignores_non_windows() {
        let paths = [
            "C:/msys64/usr/bin/bash.exe",
            "C:/cygwin/bin/bash.exe",
            "C:/Windows/System32/WindowsPowerShell/v1.0/powershell.exe",
        ];
        let found = detect_windows_shells_from_paths(paths);
        assert_eq!(
            found.iter().map(|s| s.kind).collect::<Vec<_>>(),
            vec![
                DetectedShellKind::Msys2,
                DetectedShellKind::PowerShell,
                DetectedShellKind::Cygwin,
            ]
        );
        let output = paths.join("\n");
        assert!(parse_shell_probe_output(Platform::Unix, &output).is_empty());
    }

    #[test]
    fn windows_shell_probe_checks_path_and_standard_locations() {
        let command = windows_shell_probe_command();
        for expected in [
            "where cmd.exe",
            "where powershell.exe",
            "where pwsh.exe",
            "where bash.exe",
            "where cygpath.exe",
            "where pacman.exe",
            r#"%SystemRoot%\System32\cmd.exe"#,
            r#"%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe"#,
            r#"%SystemDrive%\msys64\usr\bin\bash.exe"#,
            r#"%SystemDrive%\cygwin64\bin\bash.exe"#,
        ] {
            assert!(command.contains(expected), "missing {expected} in {command}");
        }
    }

    #[test]
    fn detected_shell_metadata_is_stable() {
        assert_eq!(DetectedShellKind::Cmd.id(), "cmd.exe");
        assert_eq!(DetectedShellKind::PowerShell.id(), "powershell");
        assert_eq!(DetectedShellKind::Pwsh.id(), "pwsh");
        assert_eq!(DetectedShellKind::Msys2.id(), "msys2");
        assert_eq!(DetectedShellKind::Cygwin.id(), "cygwin");
        assert_eq!(DetectedShellKind::Cmd.executable(), "cmd.exe");
        assert_eq!(DetectedShellKind::PowerShell.executable(), "powershell.exe");
        assert_eq!(DetectedShellKind::Pwsh.executable(), "pwsh.exe");
        assert_eq!(DetectedShellKind::Msys2.executable(), "bash.exe");
        assert_eq!(DetectedShellKind::Cygwin.label(), "Cygwin");
        // Detection must not alter default-shell selection.
        assert_eq!(Platform::Windows.default_shell(), Shell::Cmd);
        assert_eq!(Platform::Unix.default_shell(), Shell::Sh);
    }

    #[test]
    fn shell_ids_round_trip_for_picker_persistence() {
        for shell in [
            Shell::Sh,
            Shell::Cmd,
            Shell::PowerShell,
            Shell::Pwsh,
            Shell::Msys2,
            Shell::Cygwin,
        ] {
            assert_eq!(Shell::from_id(shell.id()), Some(shell));
            assert!(!shell.label().is_empty());
            assert!(!shell.program().is_empty());
        }
        assert_eq!(Shell::from_id("cmd"), Some(Shell::Cmd));
        assert_eq!(Shell::from_id("powershell.exe"), Some(Shell::PowerShell));
        assert_eq!(Shell::from_id("pwsh.exe"), Some(Shell::Pwsh));
        assert_eq!(Shell::from_id("unknown"), None);
    }

    #[test]
    fn windows_picker_always_offers_cmd_plus_detected_shells() {
        let detected = vec![
            DetectedShell {
                kind: DetectedShellKind::PowerShell,
                path: r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe".into(),
            },
            DetectedShell {
                kind: DetectedShellKind::Pwsh,
                path: r"C:\Program Files\PowerShell\7\pwsh.exe".into(),
            },
            DetectedShell {
                kind: DetectedShellKind::Msys2,
                path: r"C:\msys64\usr\bin\bash.exe".into(),
            },
            DetectedShell {
                kind: DetectedShellKind::Cygwin,
                path: r"C:\cygwin64\bin\bash.exe".into(),
            },
        ];
        assert_eq!(
            available_shells(Platform::Windows, &detected),
            vec![
                Shell::Msys2,
                Shell::Pwsh,
                Shell::PowerShell,
                Shell::Cmd,
                Shell::Cygwin,
            ]
        );
        assert_eq!(
            available_shells(Platform::Windows, &[]),
            vec![Shell::Cmd]
        );
    }

    #[test]
    fn automatic_windows_shell_uses_priority_order() {
        let entry = |kind, path: &str| DetectedShell {
            kind,
            path: path.to_string(),
        };
        let all = vec![
            entry(DetectedShellKind::Cmd, r"C:\Windows\System32\cmd.exe"),
            entry(DetectedShellKind::PowerShell, r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe"),
            entry(DetectedShellKind::Pwsh, r"C:\Program Files\PowerShell\7\pwsh.exe"),
            entry(DetectedShellKind::Msys2, r"C:\msys64\usr\bin\bash.exe"),
        ];
        assert_eq!(automatic_shell(Platform::Windows, &all), Shell::Msys2);

        let no_msys: Vec<_> = all
            .iter()
            .filter(|s| s.kind != DetectedShellKind::Msys2)
            .cloned()
            .collect();
        assert_eq!(automatic_shell(Platform::Windows, &no_msys), Shell::Pwsh);

        let only_legacy_ps = vec![
            entry(DetectedShellKind::Cmd, r"C:\Windows\System32\cmd.exe"),
            entry(DetectedShellKind::PowerShell, r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe"),
        ];
        assert_eq!(
            automatic_shell(Platform::Windows, &only_legacy_ps),
            Shell::PowerShell
        );
        assert_eq!(automatic_shell(Platform::Windows, &[]), Shell::Cmd);
        assert_eq!(automatic_shell(Platform::Unix, &all), Shell::Sh);
    }

    #[test]
    fn automatic_selection_ignores_git_bash_and_cygwin_for_msys2() {
        let detected = detect_windows_shells_from_paths([
            r"C:\Program Files\Git\usr\bin\bash.exe",
            r"C:\cygwin64\bin\bash.exe",
            r"C:\Windows\System32\cmd.exe",
        ]);
        assert_eq!(automatic_shell(Platform::Windows, &detected), Shell::Cmd);
        assert!(!detected.iter().any(|s| s.kind == DetectedShellKind::Msys2));

        let with_ps = detect_windows_shells_from_paths([
            r"C:\Program Files\Git\usr\bin\bash.exe",
            r"C:\cygwin64\bin\bash.exe",
            r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
        ]);
        assert_eq!(
            automatic_shell(Platform::Windows, &with_ps),
            Shell::PowerShell
        );
    }

    #[test]
    fn resolve_shell_with_path_returns_discovered_executable() {
        let detected = vec![DetectedShell {
            kind: DetectedShellKind::Msys2,
            path: r"C:\msys64\usr\bin\bash.exe".into(),
        }];
        assert_eq!(
            resolve_shell_with_path(Platform::Windows, &detected, None),
            (
                Shell::Msys2,
                Some(r"C:\msys64\usr\bin\bash.exe".to_string())
            )
        );
        assert_eq!(
            resolve_shell_with_path(Platform::Unix, &detected, None),
            (Shell::Sh, None)
        );
    }

    #[test]
    fn unix_picker_keeps_existing_supported_choices() {
        let detected = vec![DetectedShell {
            kind: DetectedShellKind::Pwsh,
            path: r"C:\Program Files\PowerShell\7\pwsh.exe".into(),
        }];
        assert_eq!(available_shells(Platform::Unix, &detected), vec![Shell::Sh]);
        assert_eq!(
            available_shells(Platform::Unix, &[]),
            vec![Shell::Sh]
        );
    }

    #[test]
    fn selection_persists_when_available_and_falls_back_when_not() {
        let detected = vec![DetectedShell {
            kind: DetectedShellKind::Pwsh,
            path: r"C:\Program Files\PowerShell\7\pwsh.exe".into(),
        }];
        assert_eq!(
            resolve_shell(Platform::Windows, &detected, Some("pwsh")),
            Shell::Pwsh
        );
        assert_eq!(
            resolve_shell(Platform::Windows, &detected, Some("msys2")),
            Shell::Pwsh
        );
        assert_eq!(
            resolve_shell(Platform::Windows, &detected, Some("not-a-shell")),
            Shell::Pwsh
        );
        assert_eq!(
            resolve_shell(Platform::Windows, &detected, None),
            Shell::Pwsh
        );
        assert_eq!(
            resolve_shell(Platform::Unix, &detected, Some("pwsh")),
            Shell::Sh
        );
        assert_eq!(
            resolve_shell(Platform::Unix, &detected, Some("sh")),
            Shell::Sh
        );
    }

    #[test]
    fn alternate_shells_build_execution_commands() {
        let ps = Shell::PowerShell.interactive_args(Platform::Windows);
        assert_eq!(&ps[..3], &["-NoLogo", "-NoExit", "-Command"]);
        assert!(ps[3].contains("$env:PATH"));
        assert_eq!(Shell::Pwsh.program(), "pwsh.exe");
        assert_eq!(
            Shell::PowerShell.command_path("~/.platformio/penv/Scripts/pio.exe"),
            r#"& "$env:USERPROFILE\.platformio\penv\Scripts\pio.exe""#
        );

        let msys = Shell::Msys2.interactive_args(Platform::Windows);
        assert_eq!(msys[0], "-c");
        assert!(msys[1].contains("exec bash --login -i"));
        assert!(msys[1].contains("--login"));
        assert_eq!(Shell::Msys2.command_path("~/.platformio/penv/bin/pio.exe"), "~/.platformio/penv/bin/pio.exe");
        assert_eq!(
            Shell::Msys2.command_args("echo ok"),
            vec!["-c".to_string(), "echo ok".to_string()]
        );
        assert_eq!(Shell::Cygwin.program(), "bash.exe");

        let msys_path = Shell::Msys2.interactive_args_with_executable(
            Platform::Windows,
            Some(r"C:\msys64\usr\bin\bash.exe"),
        );
        assert_eq!(msys_path[0], "-c");
        assert!(msys_path[1].contains("--login -i"));
        assert!(msys_path[1].contains(r"C:/msys64/usr/bin/bash.exe"));
        assert!(!msys_path[1].contains(r"C:\msys64"));

        let args = Shell::Msys2.command_args_with_executable(
            Some(r"C:\msys64\usr\bin\bash.exe"),
            "pio run",
        );
        assert_eq!(args[0], "-c");
        assert!(args[1].contains("exec 'C:/msys64/usr/bin/bash.exe' -c \"$1\""));
        assert!(!args[1].contains("--login"));
        assert_eq!(args[2], "platformio");
        assert_eq!(args[3], "pio run");
        assert_eq!(
            Shell::Msys2.command_args_with_executable(None, "pio run"),
            Shell::Msys2.command_args("pio run")
        );
    }

    #[test]
    fn automated_powershell_disables_profile_but_interactive_keeps_it() {
        for shell in [Shell::PowerShell, Shell::Pwsh] {
            let automated = shell.command_args("pio run");
            assert!(automated.iter().any(|arg| arg == "-NoProfile"));
            let interactive = shell.interactive_args(Platform::Windows);
            assert!(!interactive.iter().any(|arg| arg == "-NoProfile"));
        }
        for shell in [Shell::Sh, Shell::Msys2, Shell::Cygwin] {
            assert!(!shell.command_args("pio run").iter().any(|arg| arg == "--login"));
        }
    }

    #[test]
    fn finite_commands_keep_terminal_open_after_completion() {
        for shell in [Shell::Sh, Shell::Msys2, Shell::Cygwin] {
            let args = shell.finite_command_args(None, "pio run", "Build", 10);
            let script = args.last().unwrap();
            assert!(script.starts_with("pio run\n"), "{script}");
            assert!(script.contains("pio_exit=$?"), "{script}");
            assert!(script.contains("success"), "{script}");
            assert!(script.contains("failure"), "{script}");
            assert!(script.contains("exit code"), "{script}");
            assert!(script.contains("Terminal will close in 10 seconds"), "{script}");
            assert!(script.contains("sleep 10"), "{script}");
            assert!(script.contains("exit \"$pio_exit\""), "{script}");
            let completed = script.find("pio_exit=$?").unwrap();
            let message = script.find("Terminal will close").unwrap();
            let sleep = script.find("sleep 10").unwrap();
            let exit = script.rfind("exit \"$pio_exit\"").unwrap();
            assert!(completed < message && message < sleep && sleep < exit, "{script}");
        }

        for shell in [Shell::PowerShell, Shell::Pwsh] {
            let args = shell.finite_command_args(None, "& pio run", "Build", 10);
            assert!(args.iter().any(|arg| arg == "-NoProfile"));
            let script = args.last().unwrap();
            assert!(script.starts_with("& pio run;"), "{script}");
            assert!(script.contains("$LASTEXITCODE"), "{script}");
            assert!(script.contains("Start-Sleep -Seconds 10"), "{script}");
            assert!(script.contains("exit $pioExit"), "{script}");
            assert!(script.contains("Write-Host \"[PlatformIO] Build:"), "{script}");
            assert!(script.contains("'success'") && script.contains("'failure'"), "{script}");
            let message = script.find("Write-Host").unwrap();
            let sleep = script.find("Start-Sleep").unwrap();
            let exit = script.rfind("exit $pioExit").unwrap();
            assert!(message < sleep && sleep < exit, "{script}");
        }

        let args = Shell::Cmd.finite_command_args(None, "pio run", "Build", 10);
        assert_eq!(&args[..4], &["/Q", "/D", "/V:ON", "/C"]);
        let script = &args[4];
        assert!(script.starts_with("pio run &"), "{script}");
        assert!(script.contains("set PIO_EXIT=!ERRORLEVEL!&"), "{script}");
        assert!(script.contains("if not errorlevel 1"), "{script}");
        assert!(script.contains("timeout /T 10 /NOBREAK"), "{script}");
        assert!(script.contains("ping -n 11 127.0.0.1"), "{script}");
        assert!(script.contains("exit /B !PIO_EXIT!"), "{script}");
        assert!(script.contains("[PlatformIO] Build: success, exit code !PIO_EXIT!."), "{script}");
        assert!(script.contains("[PlatformIO] Build: failure, exit code !PIO_EXIT!."), "{script}");
        assert!(!script.contains('"'), "cmd wrapper must not embed double quotes: {script}");
    }

    #[test]
    fn finite_msys2_command_does_not_use_login_startup() {
        let args = Shell::Msys2.finite_command_args(
            Some(r"C:\msys64\usr\bin\bash.exe"),
            "pio run",
            "Build",
            10,
        );
        assert_eq!(args[0], "-c");
        assert!(!args[1].contains("--login"));
        assert!(args.last().unwrap().contains("sleep 10"));
    }

    #[test]
    fn shell_argument_quoting_preserves_project_paths() {
        assert_eq!(
            Shell::PowerShell.quote_arg(r"E:\Users\harvey\git\bt mon"),
            r"'E:\Users\harvey\git\bt mon'"
        );
        assert_eq!(
            Shell::Pwsh.quote_arg(r"E:\Users\harvey\git\bt-mon"),
            r"'E:\Users\harvey\git\bt-mon'"
        );
        assert_eq!(
            Shell::Cmd.quote_arg(r"E:\Users\harvey\git\bt mon"),
            r#""E:\Users\harvey\git\bt mon""#
        );
        assert_eq!(
            Shell::Sh.quote_arg("/home/user/my project"),
            "'/home/user/my project'"
        );
        assert_eq!(Shell::Msys2.quote_arg("/c/Users/it's/project"), "'/c/Users/it'\\''s/project'");
    }
}
