//! Résolution des binaires des providers : configuration explicite, `PATH`,
//! alias Store, package Windows Store `OpenAI.Codex`, bundles macOS, shims
//! `uv`/npm et installation utilisateur d'Antigravity CLI (`agy`).

use std::path::{Path, PathBuf};

/// Commande résolue et sa provenance (`config`, `path`, `windows-alias`,
/// `windows-store`, `macos-app`, `npm`, `uv-tools`, `user-install`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCommand {
    pub program: String,
    pub source: &'static str,
}

/// Cherche `program` dans le `PATH` (gère `PATHEXT` sous Windows).
pub fn find_in_path(program: &str) -> Option<PathBuf> {
    let path = Path::new(program);
    if program.contains('/') || program.contains('\\') {
        return path.is_file().then(|| path.to_path_buf());
    }
    let paths = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&paths) {
        #[cfg(windows)]
        {
            if path.extension().is_none() {
                let exts =
                    std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_owned());
                for ext in exts.split(';') {
                    let ext = ext.trim();
                    if ext.is_empty() {
                        continue;
                    }
                    let candidate = dir.join(format!("{program}{ext}"));
                    if candidate.is_file() {
                        return Some(candidate);
                    }
                }
                // Ne pas retenir un script sans extension (shim POSIX npm) sur Windows.
                continue;
            }
            let candidate = dir.join(program);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        #[cfg(not(windows))]
        {
            let candidate = dir.join(program);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn resolve_explicit(command: &str) -> Result<ResolvedCommand, String> {
    let command = command.trim();
    let path = Path::new(command);
    if command.contains('/') || command.contains('\\') || path.is_absolute() {
        if path.is_file() {
            return Ok(ResolvedCommand {
                program: command.to_owned(),
                source: "config",
            });
        }
        return Err(format!("binaire Codex introuvable: {command}"));
    }
    if let Some(found) = find_in_path(command) {
        return Ok(ResolvedCommand {
            program: found.to_string_lossy().into_owned(),
            source: "config",
        });
    }
    Err(format!("binaire Codex introuvable: {command}"))
}

/// Résout le binaire Codex.
///
/// `configured` : chemin/nom explicite, ou `None`/`"auto"` pour l'auto-détection.
/// En mode auto : `PATH` → alias `WindowsApps\codex.exe` → package Store
/// `OpenAI.Codex` (version la plus récente) → bundles macOS.
pub fn resolve_codex_command(configured: Option<&str>) -> Result<ResolvedCommand, String> {
    if let Some(command) = configured
        .map(str::trim)
        .filter(|command| !command.is_empty() && !command.eq_ignore_ascii_case("auto"))
    {
        return resolve_explicit(command);
    }

    let mut attempts: Vec<&str> = Vec::new();
    if let Some(found) = find_in_path("codex") {
        return Ok(ResolvedCommand {
            program: found.to_string_lossy().into_owned(),
            source: "path",
        });
    }
    attempts.push("PATH");

    #[cfg(windows)]
    {
        if let Some(resolved) = resolve_windows_alias() {
            return Ok(resolved);
        }
        attempts.push("alias WindowsApps");
        if let Some(exe) = discover_windows_store_codex() {
            return Ok(ResolvedCommand {
                program: exe.to_string_lossy().into_owned(),
                source: "windows-store",
            });
        }
        attempts.push("package Store OpenAI.Codex");
    }

    #[cfg(target_os = "macos")]
    {
        if let Some(resolved) = resolve_macos_bundle() {
            return Ok(resolved);
        }
        attempts.push("bundles macOS");
    }

    Err(format!(
        "binaire Codex introuvable (essayé : {})",
        attempts.join(", ")
    ))
}

/// Résout `vibe-acp` (Mistral Vibe en mode ACP).
///
/// `configured` : chemin/nom explicite ou `None`/`"auto"`. En mode auto :
/// `PATH` → shims `uv` (`~/.local/bin/vibe-acp`, `%APPDATA%\uv\tools\mistral-vibe\...`).
/// (Le `vibe-app-server` du bundle Desktop n'est pas un agent ACP.)
pub fn resolve_vibe_acp_command(configured: Option<&str>) -> Result<ResolvedCommand, String> {
    if let Some(command) = configured
        .map(str::trim)
        .filter(|command| !command.is_empty() && !command.eq_ignore_ascii_case("auto"))
    {
        let path = Path::new(command);
        if command.contains('/') || command.contains('\\') || path.is_absolute() {
            if path.is_file() {
                return Ok(ResolvedCommand {
                    program: command.to_owned(),
                    source: "config",
                });
            }
            return Err(format!("binaire Vibe (vibe-acp) introuvable: {command}"));
        }
        if let Some(found) = find_in_path(command) {
            return Ok(ResolvedCommand {
                program: found.to_string_lossy().into_owned(),
                source: "config",
            });
        }
        return Err(format!("binaire Vibe (vibe-acp) introuvable: {command}"));
    }

    let mut attempts: Vec<&str> = Vec::new();
    if let Some(found) = find_in_path("vibe-acp") {
        return Ok(ResolvedCommand {
            program: found.to_string_lossy().into_owned(),
            source: "path",
        });
    }
    attempts.push("PATH");
    if let Some(found) = discover_vibe_uv_acp() {
        return Ok(ResolvedCommand {
            program: found.to_string_lossy().into_owned(),
            source: "uv-tools",
        });
    }
    attempts.push("uv tools (~/.local/bin)");
    Err(format!(
        "binaire Vibe (vibe-acp) introuvable (essayé : {})",
        attempts.join(", ")
    ))
}

/// Résout le binaire OpenCode (commande `opencode acp`).
///
/// En mode auto : installation npm globale Windows (`node_modules/@opencode/cli/bin/opencode.exe`
/// pointée par un shim `opencode.cmd` dans le `PATH`) → `PATH` → `~/.opencode/bin`.
pub fn resolve_opencode_command(configured: Option<&str>) -> Result<ResolvedCommand, String> {
    if let Some(command) = configured
        .map(str::trim)
        .filter(|command| !command.is_empty() && !command.eq_ignore_ascii_case("auto"))
    {
        let path = Path::new(command);
        if command.contains('/') || command.contains('\\') || path.is_absolute() {
            if path.is_file() {
                return Ok(ResolvedCommand {
                    program: command.to_owned(),
                    source: "config",
                });
            }
            return Err(format!("binaire OpenCode introuvable: {command}"));
        }
        if let Some(found) = find_in_path(command) {
            return Ok(ResolvedCommand {
                program: found.to_string_lossy().into_owned(),
                source: "config",
            });
        }
        return Err(format!("binaire OpenCode introuvable: {command}"));
    }

    let mut attempts: Vec<&str> = Vec::new();
    #[cfg(windows)]
    if let Some(exe) = discover_opencode_npm_exe() {
        return Ok(ResolvedCommand {
            program: exe.to_string_lossy().into_owned(),
            source: "npm",
        });
    }
    attempts.push("npm global");
    if let Some(found) = find_in_path("opencode") {
        return Ok(ResolvedCommand {
            program: found.to_string_lossy().into_owned(),
            source: "path",
        });
    }
    attempts.push("PATH");
    for key in ["USERPROFILE", "HOME"] {
        if let Some(home) = std::env::var_os(key) {
            let dir = PathBuf::from(home).join(".opencode").join("bin");
            let names: &[&str] = if cfg!(windows) {
                &["opencode.exe", "opencode.cmd", "opencode"]
            } else {
                &["opencode"]
            };
            for name in names {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Ok(ResolvedCommand {
                        program: candidate.to_string_lossy().into_owned(),
                        source: "user-install",
                    });
                }
            }
        }
    }
    attempts.push("~/.opencode/bin");
    Err(format!(
        "binaire OpenCode introuvable (essayé : {})",
        attempts.join(", ")
    ))
}

/// Candidats d'installation standard d'Antigravity CLI (`agy`) hors `PATH`.
///
/// Windows : `%LOCALAPPDATA%\agy\bin\agy.exe` (repli
/// `%USERPROFILE%\AppData\Local\agy\bin\agy.exe`). macOS/Linux : `~/.local/bin/agy`.
///
/// Exclut volontairement `Antigravity.exe` (application de bureau Electron),
/// `language_server.exe`/`agentapi.bat` (pont IDE, pas un serveur ACP) et les
/// copies internes des caches d'éditeurs tiers.
pub fn antigravity_install_candidates(
    home: Option<&Path>,
    local_app_data: Option<&Path>,
) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    #[cfg(windows)]
    {
        if let Some(local) = local_app_data {
            candidates.push(local.join("agy").join("bin").join("agy.exe"));
        }
        if let Some(home) = home {
            let derived = home
                .join("AppData")
                .join("Local")
                .join("agy")
                .join("bin")
                .join("agy.exe");
            if !candidates.contains(&derived) {
                candidates.push(derived);
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = local_app_data;
        if let Some(home) = home {
            candidates.push(home.join(".local").join("bin").join("agy"));
        }
    }
    candidates
}

/// Résout le binaire Antigravity CLI (`agy acp`).
///
/// `configured` : chemin/nom explicite, ou `None`/`"auto"` pour l'auto-détection.
/// En mode auto : `agy` dans le `PATH` → installation utilisateur
/// (`%LOCALAPPDATA%\agy\bin\agy.exe` sous Windows, `~/.local/bin/agy` sinon).
///
/// N'utilise jamais l'application de bureau (`Antigravity.exe`) ni le pont de
/// langage `language_server.exe`/`agentapi.bat`, qui ne sont pas des serveurs ACP.
pub fn resolve_antigravity_command(configured: Option<&str>) -> Result<ResolvedCommand, String> {
    if let Some(command) = configured
        .map(str::trim)
        .filter(|command| !command.is_empty() && !command.eq_ignore_ascii_case("auto"))
    {
        let path = Path::new(command);
        if command.contains('/') || command.contains('\\') || path.is_absolute() {
            if path.is_file() {
                return Ok(ResolvedCommand {
                    program: command.to_owned(),
                    source: "config",
                });
            }
            return Err(format!(
                "binaire Antigravity CLI (agy) introuvable: {command}"
            ));
        }
        if let Some(found) = find_in_path(command) {
            return Ok(ResolvedCommand {
                program: found.to_string_lossy().into_owned(),
                source: "config",
            });
        }
        return Err(format!(
            "binaire Antigravity CLI (agy) introuvable: {command}"
        ));
    }

    let mut attempts: Vec<&str> = Vec::new();
    if let Some(found) = find_in_path("agy") {
        return Ok(ResolvedCommand {
            program: found.to_string_lossy().into_owned(),
            source: "path",
        });
    }
    attempts.push("PATH (agy)");
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from);
    let local_app_data = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    for candidate in antigravity_install_candidates(home.as_deref(), local_app_data.as_deref()) {
        if candidate.is_file() {
            return Ok(ResolvedCommand {
                program: candidate.to_string_lossy().into_owned(),
                source: "user-install",
            });
        }
    }
    #[cfg(windows)]
    attempts.push("%LOCALAPPDATA%\\agy\\bin\\agy.exe");
    #[cfg(not(windows))]
    attempts.push("~/.local/bin/agy");
    Err(format!(
        "binaire Antigravity CLI (agy) introuvable (essayé : {})",
        attempts.join(", ")
    ))
}

#[cfg(windows)]
fn discover_opencode_npm_exe() -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&paths) {
        let has_shim = ["opencode.cmd", "opencode.ps1", "opencode"]
            .iter()
            .any(|shim| dir.join(shim).is_file());
        if !has_shim {
            continue;
        }
        let exe = dir
            .join("node_modules")
            .join("@opencode")
            .join("cli")
            .join("bin")
            .join("opencode.exe");
        if exe.is_file() {
            return Some(exe);
        }
    }
    None
}

fn discover_vibe_uv_acp() -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    for key in ["USERPROFILE", "HOME"] {
        if let Some(home) = std::env::var_os(key) {
            let dir = PathBuf::from(home).join(".local").join("bin");
            if !dirs.contains(&dir) {
                dirs.push(dir);
            }
        }
    }
    if let Some(appdata) = std::env::var_os("APPDATA") {
        let tools = PathBuf::from(appdata).join("uv").join("tools");
        dirs.push(tools.join("mistral-vibe").join("Scripts"));
        dirs.push(tools.join("mistral-vibe").join("bin"));
    }
    let names: &[&str] = if cfg!(windows) {
        &["vibe-acp.exe", "vibe-acp.cmd", "vibe-acp"]
    } else {
        &["vibe-acp"]
    };
    for dir in dirs {
        for name in names {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

#[cfg(windows)]
fn resolve_windows_alias() -> Option<ResolvedCommand> {
    let local = std::env::var_os("LOCALAPPDATA")?;
    let dir = PathBuf::from(local).join("Microsoft").join("WindowsApps");
    for name in ["codex.exe", "codex.cmd", "codex.bat"] {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(ResolvedCommand {
                program: candidate.to_string_lossy().into_owned(),
                source: "windows-alias",
            });
        }
    }
    None
}

/// Clé de tri numérique des dossiers `OpenAI.Codex_<version>_<arch>__<publisher>`.
#[cfg(any(windows, test))]
fn package_version_key(name: &str) -> Vec<u64> {
    name.strip_prefix("OpenAI.Codex_")
        .and_then(|rest| rest.split('_').next())
        .map(|version| {
            version
                .split('.')
                .filter_map(|part| part.parse::<u64>().ok())
                .collect()
        })
        .unwrap_or_default()
}

/// Découvre le `codex.exe` du package Windows Store `OpenAI.Codex` le plus récent.
#[cfg(windows)]
pub fn discover_windows_store_codex() -> Option<PathBuf> {
    let mut candidates: Vec<(Vec<u64>, PathBuf)> = Vec::new();
    let mut roots: Vec<PathBuf> = Vec::new();
    for key in ["ProgramFiles", "ProgramW6432"] {
        if let Some(root) = std::env::var_os(key) {
            let root = PathBuf::from(root);
            if !roots.contains(&root) {
                roots.push(root);
            }
        }
    }
    if roots.is_empty() {
        roots.push(PathBuf::from(r"C:\Program Files"));
    }
    for root in roots {
        let apps = root.join("WindowsApps");
        let Ok(entries) = std::fs::read_dir(&apps) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.starts_with("OpenAI.Codex_") {
                continue;
            }
            let exe = entry.path().join("app").join("resources").join("codex.exe");
            if exe.is_file() {
                candidates.push((package_version_key(&name), exe));
            }
        }
    }
    candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    if let Some((_, exe)) = candidates.pop() {
        return Some(exe);
    }

    // Fallback si `Program Files\WindowsApps` n'est pas lisible.
    let powershell = std::env::var_os("SystemRoot")
        .map(|root| {
            PathBuf::from(root)
                .join("System32")
                .join("WindowsPowerShell")
                .join("v1.0")
                .join("powershell.exe")
        })
        .filter(|path| path.is_file())
        .unwrap_or_else(|| PathBuf::from("powershell.exe"));
    let output = std::process::Command::new(powershell)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "(Get-AppxPackage -Name 'OpenAI.Codex' | Sort-Object Version -Descending | Select-Object -First 1).InstallLocation",
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let location = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if location.is_empty() {
        return None;
    }
    let exe = PathBuf::from(location)
        .join("app")
        .join("resources")
        .join("codex.exe");
    exe.is_file().then_some(exe)
}

#[cfg(target_os = "macos")]
fn resolve_macos_bundle() -> Option<ResolvedCommand> {
    let mut candidates = vec![
        PathBuf::from("/Applications/ChatGPT.app/Contents/Resources/codex"),
        PathBuf::from("/Applications/Codex.app/Contents/Resources/codex"),
    ];
    if let Some(home) = std::env::var_os("HOME") {
        candidates
            .push(PathBuf::from(home).join("Applications/ChatGPT.app/Contents/Resources/codex"));
    }
    for candidate in candidates {
        if candidate.is_file() {
            return Some(ResolvedCommand {
                program: candidate.to_string_lossy().into_owned(),
                source: "macos-app",
            });
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_versions_sort_numerically() {
        assert!(
            package_version_key("OpenAI.Codex_26.1218.5643.0_x64__p")
                > package_version_key("OpenAI.Codex_9.9.0.0_x64__p")
        );
        assert!(
            package_version_key("OpenAI.Codex_26.1218.5643.0_x64__p")
                > package_version_key("OpenAI.Codex_26.1217.9999.9_x64__p")
        );
        assert!(package_version_key("autre").is_empty());
    }

    #[test]
    fn explicit_path_wins_and_missing_explicit_errors() {
        let dir = tempfile::TempDir::new().unwrap();
        let exe = dir.path().join("codex.exe");
        std::fs::write(&exe, b"stub").unwrap();
        let resolved = resolve_codex_command(Some(&exe.to_string_lossy())).unwrap();
        assert_eq!(resolved.source, "config");
        assert_eq!(Path::new(&resolved.program), exe);
        let err = resolve_codex_command(Some("rucher-codex-inexistant-xyz")).unwrap_err();
        assert!(err.contains("introuvable"));
    }

    #[test]
    fn vibe_explicit_resolution_and_missing_error() {
        let dir = tempfile::TempDir::new().unwrap();
        let exe = dir.path().join("vibe-acp.exe");
        std::fs::write(&exe, b"stub").unwrap();
        let resolved = resolve_vibe_acp_command(Some(&exe.to_string_lossy())).unwrap();
        assert_eq!(resolved.source, "config");
        assert_eq!(Path::new(&resolved.program), exe);
        let err = resolve_vibe_acp_command(Some("vibe-acp-inexistant-xyz")).unwrap_err();
        assert!(err.contains("introuvable"));
    }

    #[test]
    fn opencode_explicit_resolution_and_missing_error() {
        let dir = tempfile::TempDir::new().unwrap();
        let exe = dir.path().join("opencode.exe");
        std::fs::write(&exe, b"stub").unwrap();
        let resolved = resolve_opencode_command(Some(&exe.to_string_lossy())).unwrap();
        assert_eq!(resolved.source, "config");
        assert_eq!(Path::new(&resolved.program), exe);
        let err = resolve_opencode_command(Some("opencode-inexistant-xyz")).unwrap_err();
        assert!(err.contains("introuvable"));
    }

    #[test]
    fn antigravity_explicit_resolution_and_missing_error() {
        let dir = tempfile::TempDir::new().unwrap();
        let exe = dir
            .path()
            .join(if cfg!(windows) { "agy.exe" } else { "agy" });
        std::fs::write(&exe, b"stub").unwrap();
        let resolved = resolve_antigravity_command(Some(&exe.to_string_lossy())).unwrap();
        assert_eq!(resolved.source, "config");
        assert_eq!(Path::new(&resolved.program), exe);
        let err = resolve_antigravity_command(Some("agy-inexistant-xyz")).unwrap_err();
        assert!(err.contains("introuvable"), "{err}");
        assert!(err.contains("Antigravity"), "{err}");
    }

    #[test]
    fn antigravity_install_candidates_match_platform_layout() {
        let home = Path::new("/home/test");
        let local = Path::new("/local");
        let candidates = antigravity_install_candidates(Some(home), Some(local));
        if cfg!(windows) {
            assert_eq!(candidates[0], local.join("agy").join("bin").join("agy.exe"));
            assert!(
                candidates.contains(
                    &home
                        .join("AppData")
                        .join("Local")
                        .join("agy")
                        .join("bin")
                        .join("agy.exe")
                )
            );
        } else {
            assert_eq!(
                candidates,
                vec![home.join(".local").join("bin").join("agy")]
            );
        }
        assert!(antigravity_install_candidates(None, None).is_empty());
    }

    #[test]
    fn antigravity_auto_treats_empty_and_auto_as_detection() {
        // Sans configuration explicite, la fonction ne retourne jamais une
        // erreur de chemin "config" : seule l'absence d'installation échoue.
        for configured in [None, Some(""), Some("  "), Some("auto"), Some("AUTO")] {
            if let Err(err) = resolve_antigravity_command(configured) {
                assert!(err.contains("essayé"), "{err}");
            }
        }
    }

    #[test]
    fn find_in_path_handles_absolute_paths() {
        let dir = tempfile::TempDir::new().unwrap();
        let file = dir.path().join("outil.exe");
        std::fs::write(&file, b"stub").unwrap();
        assert_eq!(find_in_path(&file.to_string_lossy()), Some(file.clone()));
        assert_eq!(find_in_path("outil-inexistant-xyz"), None);
    }
}
