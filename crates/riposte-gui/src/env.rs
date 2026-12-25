//! Desktop environment helpers for GUI launches outside a login shell.
//!
//! Packaged macOS apps opened from Finder, Spotlight, or the Dock inherit a
//! minimal `PATH` (`/usr/bin:/bin:/usr/sbin:/sbin`) that omits Homebrew,
//! Cargo, `~/.local/bin`, and mise shims. Because `std::env::set_var` is
//! `unsafe` in Rust 2024 and this crate forbids `unsafe`, we compute the
//! hydrated `PATH` once and inject it safely through [`DesktopProgramRunner`],
//! [`DesktopAgentEnvProbe`], and [`augment_spec`].

use riposte_app::{
    agent::{AgentEnvProbe, SystemAgentEnvProbe},
    program::{
        BoxFuture, CancellationToken, ProgramError, ProgramOutput, ProgramRunner, ProgramSpec,
        ProgramStream, SystemProgramRunner,
    },
};
use std::{
    ffi::{OsStr, OsString},
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

fn read_paths_file(path: &Path) -> Vec<PathBuf> {
    let Ok(content) = fs::read_to_string(path) else {
        return Vec::new();
    };
    content
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(PathBuf::from)
        .collect()
}

fn system_extra_dirs(home: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home) = home {
        dirs.push(home.join(".local/share/mise/shims"));
        dirs.push(home.join(".local/bin"));
        dirs.push(home.join(".cargo/bin"));
    }
    #[cfg(unix)]
    {
        dirs.push(PathBuf::from("/opt/homebrew/bin"));
        dirs.push(PathBuf::from("/opt/homebrew/sbin"));
        dirs.push(PathBuf::from("/usr/local/bin"));
        dirs.extend(read_paths_file(Path::new("/etc/paths")));
        if let Ok(entries) = fs::read_dir("/etc/paths.d") {
            let mut files: Vec<PathBuf> = entries
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| path.is_file())
                .collect();
            files.sort();
            for file in files {
                dirs.extend(read_paths_file(&file));
            }
        }
    }
    dirs.into_iter().filter(|dir| dir.is_dir()).collect()
}

/// Filename of the companion `riposte` CLI binary bundled beside the desktop executable.
#[cfg(windows)]
const BUNDLED_CLI_NAME: &str = "riposte.exe";
#[cfg(not(windows))]
const BUNDLED_CLI_NAME: &str = "riposte";

/// Returns the directory containing the bundled companion `riposte` CLI executable for `exe_path`:
/// - macOS app bundle: `Riposte.app/Contents/MacOS/Riposte` -> `Riposte.app/Contents/Helpers`
///   (avoids `Riposte` vs `riposte` filename collisions on case-insensitive APFS)
/// - Linux / Windows / flat bundle: sibling `riposte` beside `riposte-gui` (rejecting any
///   case-insensitive self-match so a binary named `Riposte` never resolves to itself)
pub(crate) fn bundled_cli_dir_for_exe(exe_path: Option<&Path>) -> Option<PathBuf> {
    let exe = exe_path?;
    let dir = exe.parent()?;
    if let Some(contents) = dir.parent() {
        let helpers = contents.join("Helpers");
        if is_executable_file(&helpers.join(BUNDLED_CLI_NAME)) {
            return Some(helpers);
        }
    }
    let same_name = exe
        .file_name()
        .and_then(OsStr::to_str)
        .is_some_and(|name| name.eq_ignore_ascii_case(BUNDLED_CLI_NAME));
    if !same_name && is_executable_file(&dir.join(BUNDLED_CLI_NAME)) {
        return Some(dir.to_path_buf());
    }
    None
}

pub(crate) fn bundled_cli_dir() -> Option<PathBuf> {
    bundled_cli_dir_for_exe(std::env::current_exe().ok().as_deref())
}

/// Builds a deduplicated `PATH` placing an optional `prefix` first (such as the bundled CLI
/// directory), followed by inherited entries, then appending `extras`.
pub(crate) fn build_desktop_path_with_prefix(
    prefix: Option<PathBuf>,
    inherited: Option<&OsStr>,
    extras: impl IntoIterator<Item = PathBuf>,
) -> OsString {
    let mut ordered: Vec<PathBuf> = Vec::new();
    let mut push_unique = |dir: PathBuf| {
        if !dir.as_os_str().is_empty() && !ordered.iter().any(|existing| existing == &dir) {
            ordered.push(dir);
        }
    };
    if let Some(dir) = prefix {
        push_unique(dir);
    }
    if let Some(raw) = inherited {
        for dir in std::env::split_paths(raw) {
            push_unique(dir);
        }
    }
    for dir in extras {
        push_unique(dir);
    }
    std::env::join_paths(&ordered).unwrap_or_else(|_| inherited.unwrap_or_default().to_os_string())
}

/// Builds a deduplicated `PATH` keeping inherited entries first and appending `extras`.
#[cfg(test)]
pub(crate) fn build_desktop_path(
    inherited: Option<&OsStr>,
    extras: impl IntoIterator<Item = PathBuf>,
) -> OsString {
    build_desktop_path_with_prefix(None, inherited, extras)
}

/// Returns the process `PATH` augmented with any bundled CLI directory and standard macOS/Unix
/// developer bin directories.
pub(crate) fn desktop_path() -> OsString {
    let home = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(std::env::home_dir);
    build_desktop_path_with_prefix(
        bundled_cli_dir(),
        std::env::var_os("PATH").as_deref(),
        system_extra_dirs(home.as_deref()),
    )
}

/// Resolves the companion `riposte` CLI binary from `path` (preferring any bundled executable).
pub(crate) fn resolve_riposte_cli(path: &OsStr) -> Option<String> {
    let resolved = resolve_program_on_path(BUNDLED_CLI_NAME, path);
    is_executable_file(Path::new(&resolved)).then_some(resolved)
}

pub(crate) fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Resolves a bare executable name against `path` so child processes spawn even when the
/// parent process inherited a minimal GUI `PATH`.
pub(crate) fn resolve_program_on_path(program: &str, path: &OsStr) -> String {
    if program.is_empty() || program.contains('/') || program.contains('\\') {
        return program.to_owned();
    }
    for dir in std::env::split_paths(path) {
        let candidate = dir.join(program);
        if is_executable_file(&candidate) {
            return candidate.to_string_lossy().into_owned();
        }
    }
    program.to_owned()
}

/// Resolves `spec.program` against `path` and supplies `PATH` to the child unless overridden.
pub(crate) fn augment_spec(mut spec: ProgramSpec, path: &OsStr) -> ProgramSpec {
    spec.program = resolve_program_on_path(&spec.program, path);
    let overrides_path = spec.env_overrides.iter().any(|(k, _)| k == "PATH")
        || spec.env_removals.iter().any(|k| k == "PATH");
    if !overrides_path && !path.is_empty() {
        spec.env_overrides
            .push(("PATH".to_owned(), path.to_string_lossy().into_owned()));
    }
    spec
}

#[derive(Debug, Clone)]
pub(crate) struct DesktopProgramRunner {
    inner: SystemProgramRunner,
    path: Arc<OsString>,
}

impl DesktopProgramRunner {
    pub(crate) fn new(path: Arc<OsString>) -> Self {
        Self {
            inner: SystemProgramRunner,
            path,
        }
    }
}

impl ProgramRunner for DesktopProgramRunner {
    fn run<'a>(
        &'a self,
        spec: &'a ProgramSpec,
    ) -> BoxFuture<'a, Result<ProgramOutput, ProgramError>> {
        Box::pin(async move {
            let augmented = augment_spec(spec.clone(), &self.path);
            self.inner.run(&augmented).await
        })
    }

    fn run_cancellable<'a>(
        &'a self,
        spec: &'a ProgramSpec,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ProgramOutput, ProgramError>> {
        Box::pin(async move {
            let augmented = augment_spec(spec.clone(), &self.path);
            self.inner.run_cancellable(&augmented, cancel).await
        })
    }

    fn spawn_stream(&self, spec: &ProgramSpec) -> Result<ProgramStream, ProgramError> {
        let augmented = augment_spec(spec.clone(), &self.path);
        self.inner.spawn_stream(&augmented)
    }

    fn run_interactive_handoff<'a>(
        &'a self,
        spec: &'a ProgramSpec,
    ) -> BoxFuture<'a, Result<i32, ProgramError>> {
        Box::pin(async move {
            let augmented = augment_spec(spec.clone(), &self.path);
            self.inner.run_interactive_handoff(&augmented).await
        })
    }
}

#[derive(Debug, Clone)]
pub(crate) struct DesktopAgentEnvProbe {
    inner: SystemAgentEnvProbe,
    path: Arc<OsString>,
}

impl DesktopAgentEnvProbe {
    pub(crate) fn new(path: Arc<OsString>) -> Self {
        Self {
            inner: SystemAgentEnvProbe,
            path,
        }
    }
}

impl AgentEnvProbe for DesktopAgentEnvProbe {
    fn home_dir(&self) -> Option<PathBuf> {
        self.inner.home_dir()
    }

    fn codex_home(&self) -> Option<PathBuf> {
        self.inner.codex_home()
    }

    fn xdg_data_home(&self) -> Option<PathBuf> {
        self.inner.xdg_data_home()
    }

    fn is_dir(&self, path: &Path) -> bool {
        self.inner.is_dir(path)
    }

    fn is_executable_file(&self, path: &Path) -> bool {
        self.inner.is_executable_file(path)
    }

    fn has_binary_on_path(&self, binary: &str) -> bool {
        if binary.is_empty() {
            return false;
        }
        if binary.contains('/') || binary.contains('\\') {
            return is_executable_file(Path::new(binary));
        }
        std::env::split_paths(self.path.as_ref()).any(|dir| is_executable_file(&dir.join(binary)))
    }

    fn env_var(&self, key: &str) -> Option<String> {
        if key == "PATH" && !self.path.is_empty() {
            return Some(self.path.to_string_lossy().into_owned());
        }
        self.inner.env_var(key)
    }

    fn system_time_zone(&self) -> Result<jiff::tz::TimeZone, String> {
        self.inner.system_time_zone()
    }
}
