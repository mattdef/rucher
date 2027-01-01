//! Résolution des binaires des providers : configuration explicite, `PATH`,
//! alias Store, package Windows Store `OpenAI.Codex`, bundles macOS, shims
//! `uv`/npm et installation utilisateur d'Antigravity CLI (`agy`).

use std::path::{Path, PathBuf};

/// Commande résolue et sa provenance (`config`, `path`, `windows-alias`,
/// `windows-store`, `macos-app`, `npm`, `uv-tools`, `user-install`, `desktop`).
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

/// Résout le binaire de l'adaptateur ACP officiel pour Claude Code
/// (`claude-agent-acp`, package `@agentclientprotocol/claude-agent-acp`).
///
/// `configured` : chemin/nom explicite, ou `None`/`"auto"`/vide pour
/// l'auto-détection. En mode auto : `claude-agent-acp` dans le `PATH`, puis
/// l'ancien nom `claude-code-acp` dans le `PATH` (toléré en fallback).
/// Claude Code CLI n'a pas de mode ACP natif : c'est cet adaptateur qui
/// parle ACP à Rucher.
pub fn resolve_claude_command(configured: Option<&str>) -> Result<ResolvedCommand, String> {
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
                "binaire Claude CLI (claude-agent-acp) introuvable: {command}"
            ));
        }
        if let Some(found) = find_in_path(command) {
            return Ok(ResolvedCommand {
                program: found.to_string_lossy().into_owned(),
                source: "config",
            });
        }
        return Err(format!(
            "binaire Claude CLI (claude-agent-acp) introuvable: {command}"
        ));
    }

    let mut attempts: Vec<&str> = Vec::new();
    if let Some(found) = find_in_path("claude-agent-acp") {
        return Ok(ResolvedCommand {
            program: found.to_string_lossy().into_owned(),
            source: "path",
        });
    }
    attempts.push("PATH (claude-agent-acp)");
    if let Some(found) = find_in_path("claude-code-acp") {
        return Ok(ResolvedCommand {
            program: found.to_string_lossy().into_owned(),
            source: "path",
        });
    }
    attempts.push("PATH (claude-code-acp)");
    Err(format!(
        "binaire Claude CLI (claude-agent-acp) introuvable (essayé : {})",
        attempts.join(", ")
    ))
}

/// Candidats d'installation DeepSeek Harness (`dsh`) hors `PATH`, dont le
/// CLI **bundlé dans l'application Desktop** :
///
/// Windows : `%LOCALAPPDATA%\Programs\DeepSeek Harness\resources\runtime\cli\bin\dsh.cmd`
/// (repli dérivé de `home` : `AppData/Local/Programs/DeepSeek Harness/.../dsh.cmd`).
/// Unix : `~/.local/bin/dsh` et
/// `~/Applications/DeepSeek Harness.app/Contents/Resources/runtime/cli/bin/dsh`.
/// Aucun chemin fixe hors `home` dans cette fonction pure (les chemins
/// macOS `/usr/local/bin/dsh` et `/Applications/...` sont vérifiés dans
/// [`resolve_deepseek_command`]).
pub fn deepseek_install_candidates(
    home: Option<&Path>,
    local_app_data: Option<&Path>,
) -> Vec<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    let mut push = |candidate: PathBuf| {
        if !candidates.contains(&candidate) {
            candidates.push(candidate);
        }
    };
    #[cfg(windows)]
    {
        let desktop_parts = [
            "Programs",
            "DeepSeek Harness",
            "resources",
            "runtime",
            "cli",
            "bin",
            "dsh.cmd",
        ];
        if let Some(local) = local_app_data {
            push(
                desktop_parts
                    .iter()
                    .fold(local.to_path_buf(), |acc, part| acc.join(part)),
            );
        }
        if let Some(home) = home {
            let derived = ["AppData", "Local"]
                .into_iter()
                .fold(home.to_path_buf(), |acc, part| acc.join(part));
            push(
                desktop_parts
                    .iter()
                    .fold(derived, |acc, part| acc.join(part)),
            );
        }
    }
    #[cfg(not(windows))]
    {
        let _ = local_app_data;
        if let Some(home) = home {
            push(home.join(".local").join("bin").join("dsh"));
            push(
                home.join("Applications")
                    .join("DeepSeek Harness.app")
                    .join("Contents")
                    .join("Resources")
                    .join("runtime")
                    .join("cli")
                    .join("bin")
                    .join("dsh"),
            );
        }
    }
    candidates
}

/// Résout le binaire DeepSeek Harness (`dsh`).
///
/// Installations connues : le package npm `@deepseek-ai/dsh` (binaire dans
/// le `PATH`, éventuellement enregistré par le menu « Manage dsh Command »
/// de l'app Desktop) et le **CLI bundlé dans l'application Desktop**
/// DeepSeek Harness.
///
/// `configured` : chemin/nom explicite, ou `None`/`"auto"`/vide pour
/// l'auto-détection. En mode auto : `dsh` dans le `PATH` (source `path`) →
/// candidats Desktop de [`deepseek_install_candidates`] (source `desktop`),
/// plus sous macOS `/usr/local/bin/dsh` et
/// `/Applications/DeepSeek Harness.app/Contents/Resources/runtime/cli/bin/dsh`
/// (source `desktop`). Le profil ACP officiel se lance avec
/// `dsh --profile acp` (arguments par défaut du provider, pas de cette
/// résolution).
pub fn resolve_deepseek_command(configured: Option<&str>) -> Result<ResolvedCommand, String> {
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
                "binaire DeepSeek Harness (dsh) introuvable: {command}"
            ));
        }
        if let Some(found) = find_in_path(command) {
            return Ok(ResolvedCommand {
                program: found.to_string_lossy().into_owned(),
                source: "config",
            });
        }
        return Err(format!(
            "binaire DeepSeek Harness (dsh) introuvable: {command}"
        ));
    }

    let mut attempts: Vec<&str> = Vec::new();
    if let Some(found) = find_in_path("dsh") {
        return Ok(ResolvedCommand {
            program: found.to_string_lossy().into_owned(),
            source: "path",
        });
    }
    attempts.push("PATH (dsh)");
    let local_app_data = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    for candidate in deepseek_install_candidates(home_dir().as_deref(), local_app_data.as_deref()) {
        if candidate.is_file() {
            return Ok(ResolvedCommand {
                program: candidate.to_string_lossy().into_owned(),
                source: "desktop",
            });
        }
    }
    #[cfg(windows)]
    attempts.push("Desktop (%LOCALAPPDATA%\\Programs\\DeepSeek Harness\\...\\dsh.cmd)");
    #[cfg(not(windows))]
    attempts.push("~/.local/bin/dsh, ~/Applications/DeepSeek Harness.app/.../dsh");
    #[cfg(target_os = "macos")]
    {
        for candidate in [
            PathBuf::from("/usr/local/bin/dsh"),
            PathBuf::from(
                "/Applications/DeepSeek Harness.app/Contents/Resources/runtime/cli/bin/dsh",
            ),
        ] {
            if candidate.is_file() {
                return Ok(ResolvedCommand {
                    program: candidate.to_string_lossy().into_owned(),
                    source: "desktop",
                });
            }
        }
        attempts.push("/usr/local/bin/dsh, /Applications/DeepSeek Harness.app/.../dsh");
    }
    Err(format!(
        "binaire DeepSeek Harness (dsh) introuvable (essayé : {})",
        attempts.join(", ")
    ))
}

/// Indentation (espaces) d'une ligne YAML.
fn yaml_indent(line: &str) -> usize {
    line.chars().take_while(|ch| *ch == ' ').count()
}

/// Vrai si un `.credentials.yaml` DeepSeek contient un login compte Desktop
/// exploitable : enregistrement `deepseek-account-platform/default:` avec
/// une ligne `token:` non vide sous son payload.
///
/// Parse ligne à ligne par indentation (pas de dépendance YAML) ; la valeur
/// du token n'est examinée que pour son caractère non vide — jamais copiée
/// ni journalisée.
pub(crate) fn deepseek_has_desktop_account_login(credentials_yaml: &str) -> bool {
    let mut in_record = false;
    let mut record_indent = 0usize;
    for line in credentials_yaml.lines() {
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let indent = yaml_indent(line);
        let trimmed = line.trim();
        if in_record && indent <= record_indent {
            in_record = false;
        }
        if !in_record && trimmed == "deepseek-account-platform/default:" {
            in_record = true;
            record_indent = indent;
            continue;
        }
        if in_record && let Some(value) = trimmed.strip_prefix("token:") {
            let value = value.trim().trim_matches(['"', '\'']);
            if !value.is_empty() {
                return true;
            }
        }
    }
    false
}

/// Extrait la valeur `model:` du bloc `- id: agent-default-model` d'un patch
/// desktop (`profiles/desktop/cordis.patch.yml`) : trim, guillemets
/// éventuels retirés, commentaires et valeurs `!!js` ignorés. `None` si absent.
pub(crate) fn deepseek_desktop_patch_model(desktop_patch_yaml: &str) -> Option<String> {
    let mut in_block = false;
    for line in desktop_patch_yaml.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with("- id:") {
            let id = trimmed
                .strip_prefix("- id:")
                .map(str::trim)
                .unwrap_or_default()
                .split(" #")
                .next()
                .unwrap_or_default()
                .trim()
                .trim_matches(['"', '\'']);
            in_block = id == "agent-default-model";
            continue;
        }
        if trimmed.starts_with('-') && !in_block {
            continue;
        }
        if in_block && let Some(value) = trimmed.strip_prefix("model:") {
            let value = value.trim();
            if value.is_empty() || value.starts_with("!!") || value.starts_with('#') {
                continue;
            }
            let value = if let Some(rest) = value.strip_prefix('"') {
                rest.split('"').next().unwrap_or_default()
            } else if let Some(rest) = value.strip_prefix('\'') {
                rest.split('\'').next().unwrap_or_default()
            } else {
                value.split(" #").next().unwrap_or_default().trim()
            };
            let value = value.trim();
            if !value.is_empty() && !value.starts_with("!!") {
                return Some(value.to_owned());
            }
        }
        // Fin du bloc au prochain item de liste de même niveau ou supérieur
        // (toute ligne `- ` hors bloc courant termine le bloc).
        if in_block && trimmed.starts_with('-') {
            in_block = false;
        }
    }
    None
}

/// Overlay YAML (sans secret) qui bascule les profils `agent-default-model`
/// et `acp` de DeepSeek Harness sur le provider compte Desktop
/// `deepseek-account` avec le modèle donné (celui du profil desktop), et
/// **désactive le provider API key `llm-deepseek`** (`deepseek-official`) :
/// ses modèles ne sont alors plus exposés dans le catalogue ACP, ce qui
/// évite de retomber sur une clé `DEEPSEEK_API_KEY` invalide.
pub(crate) fn deepseek_account_patch_yaml(model: &str) -> String {
    format!(
        "- id: agent-default-model\n  config:\n    provider: deepseek-account\n    model: {model}\n- id: acp\n  config:\n    provider: deepseek-account\n    model: {model}\n- id: llm-deepseek\n  disabled: true\n"
    )
}

/// Vrai si `args` contient `--patch <chemin>` (ou `--patch=<chemin>`) dont le
/// nom de fichier est l'overlay compte Desktop généré par Rucher
/// ([`DEEPSEEK_ACCOUNT_PATCH_FILE`]).
pub(crate) fn deepseek_uses_account_patch(args: &[String]) -> bool {
    let is_overlay_path = |value: &str| {
        Path::new(value.trim().trim_matches(['"', '\'']))
            .file_name()
            .is_some_and(|name| name == DEEPSEEK_ACCOUNT_PATCH_FILE)
    };
    args.iter().enumerate().any(|(index, arg)| {
        if arg == "--patch" {
            args.get(index + 1)
                .is_some_and(|next| is_overlay_path(next))
        } else if let Some(value) = arg.strip_prefix("--patch=") {
            is_overlay_path(value)
        } else {
            false
        }
    })
}

/// Vrai si `model_id` est une valeur opaque DeepSeek
/// `["deepseek-official", ...]` (chaîne JSON array, espaces tolérés).
pub(crate) fn is_deepseek_official_model_id(model_id: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(model_id).is_ok_and(|value| {
        value
            .as_array()
            .and_then(|items| items.first())
            .and_then(serde_json::Value::as_str)
            == Some("deepseek-official")
    })
}

/// Remappe un modèle `["deepseek-official", X]` existant vers le compte
/// Desktop : `["deepseek-account", X]` (re-sérialisé compact). Tout autre
/// `model_id` est retourné tel quel.
pub(crate) fn remap_deepseek_account_model(model_id: &str) -> String {
    if !is_deepseek_official_model_id(model_id) {
        return model_id.to_owned();
    }
    match serde_json::from_str::<serde_json::Value>(model_id) {
        Ok(serde_json::Value::Array(mut items)) if !items.is_empty() => {
            items[0] = serde_json::Value::String("deepseek-account".to_owned());
            serde_json::to_string(&serde_json::Value::Array(items))
                .unwrap_or_else(|_| model_id.to_owned())
        }
        _ => model_id.to_owned(),
    }
}

/// Modèle repli si le profil desktop n'en déclare pas.
pub(crate) const DEEPSEEK_ACCOUNT_FALLBACK_MODEL: &str = "deepseek-flash";

/// Fichier overlay écrit sous `$DSH_HOME` par [`ensure_deepseek_account_patch_in`].
pub(crate) const DEEPSEEK_ACCOUNT_PATCH_FILE: &str = "rucher-acp-account.patch.yml";

/// Si `$DSH_HOME/.credentials.yaml` contient un login compte Desktop
/// (`deepseek-account-platform/default` avec token), écrit (ou met à jour)
/// l'overlay `$DSH_HOME/rucher-acp-account.patch.yml` basculant les profils
/// `agent-default-model` et `acp` sur `provider: deepseek-account` avec le
/// modèle du profil desktop (`profiles/desktop/cordis.patch.yml`, repli
/// `deepseek-flash`), et retourne son chemin.
///
/// Sans login compte, en cas d'erreur de lecture/écriture, ou si le modèle
/// lu est inexploitable : `None` (repli sur le comportement actuel, args par
/// défaut sans `--patch`). Aucun secret n'est écrit dans l'overlay et les
/// profils/config DSH existants ne sont jamais modifiés.
pub(crate) fn ensure_deepseek_account_patch_in(dsh_home: &Path) -> Option<PathBuf> {
    let credentials = std::fs::read_to_string(dsh_home.join(".credentials.yaml")).ok()?;
    if !deepseek_has_desktop_account_login(&credentials) {
        return None;
    }
    let model = std::fs::read_to_string(
        dsh_home
            .join("profiles")
            .join("desktop")
            .join("cordis.patch.yml"),
    )
    .ok()
    .and_then(|content| deepseek_desktop_patch_model(&content))
    .filter(|model| {
        !model.is_empty()
            && !model.starts_with('!')
            && !model
                .chars()
                .any(|ch| ch.is_whitespace() || ch == '"' || ch == '\'')
    })
    .unwrap_or_else(|| DEEPSEEK_ACCOUNT_FALLBACK_MODEL.to_owned());
    let content = deepseek_account_patch_yaml(&model);
    let target = dsh_home.join(DEEPSEEK_ACCOUNT_PATCH_FILE);
    if std::fs::read_to_string(&target).ok().as_deref() == Some(content.as_str()) {
        return Some(target);
    }
    std::fs::write(&target, content).ok()?;
    Some(target)
}

/// Variante environnement de [`ensure_deepseek_account_patch_in`] :
/// `$DSH_HOME` si défini non vide, sinon `~/.dsh`.
pub(crate) fn ensure_deepseek_account_patch() -> Option<PathBuf> {
    let dsh_home =
        env_non_empty_path("DSH_HOME").or_else(|| home_dir().map(|home| home.join(".dsh")))?;
    ensure_deepseek_account_patch_in(&dsh_home)
}

/// Normalise les args DeepSeek autour du `--patch` de l'overlay compte
/// Desktop (pur, testé).
///
/// Un `--patch` sans valeur (`--patch` en dernier token, suivi d'un token
/// vide ou d'un autre flag `-…`, ou `--patch=` vide) fait échouer `dsh` au
/// démarrage (« option '--patch <path>' argument missing ») : il est
/// **réparé** quand un auto-patch est disponible (le chemin généré est
/// inséré) et **retiré** sinon. Règles :
/// - args vides (ou ne reste que des `--patch` invalides) → défaut
///   `["--profile", "acp"]` (+ patch si disponible) ;
/// - args exactement `["--profile", "acp"]` (espaces nettoyés) sans aucun
///   `--patch` valide → `--patch <auto_patch>` ajouté si disponible ;
/// - `--patch` invalide présent → chemin inséré à sa place si disponible,
///   token retiré sinon ;
/// - `--patch <chemin>` ou `--patch=<chemin>` valide déjà présent → inchangé
///   (respect de l'utilisateur, aucun second patch ajouté) ;
/// - autres args sans `--patch` → inchangés.
pub(crate) fn normalize_deepseek_args(args: Vec<String>, auto_patch: Option<&Path>) -> Vec<String> {
    let tokens: Vec<String> = args
        .into_iter()
        .map(|arg| arg.trim().to_owned())
        .filter(|arg| !arg.is_empty())
        .collect();
    fn patch_eq_value(token: &str) -> Option<&str> {
        token.strip_prefix("--patch=").map(str::trim)
    }
    let is_valid_patch_at = |index: usize| -> bool {
        if tokens[index] == "--patch" {
            tokens
                .get(index + 1)
                .is_some_and(|next| !next.starts_with('-'))
        } else {
            patch_eq_value(&tokens[index]).is_some_and(|value| !value.is_empty())
        }
    };
    let is_patch_token = |token: &str| token == "--patch" || patch_eq_value(token).is_some();
    let has_valid_patch = tokens
        .iter()
        .enumerate()
        .any(|(index, _)| is_valid_patch_at(index));
    if has_valid_patch {
        // Conserver tel quel, en retirant d'éventuels --patch invalides.
        return tokens
            .iter()
            .enumerate()
            .filter(|(index, token)| !is_patch_token(token) || is_valid_patch_at(*index))
            .map(|(_, token)| token.clone())
            .collect();
    }
    let Some(auto_patch) = auto_patch else {
        // Sans auto-patch disponible : retirer les --patch invalides (sinon
        // `dsh` plante au démarrage), garder le reste / le défaut.
        let cleaned: Vec<String> = tokens
            .iter()
            .filter(|token| !is_patch_token(token))
            .cloned()
            .collect();
        if cleaned.is_empty() {
            return vec!["--profile".to_owned(), "acp".to_owned()];
        }
        return cleaned;
    };
    let patch_path = auto_patch.to_string_lossy().into_owned();
    let mut output: Vec<String> = Vec::new();
    let mut inserted = false;
    for token in &tokens {
        if is_patch_token(token) {
            if !inserted {
                output.push("--patch".to_owned());
                output.push(patch_path.clone());
                inserted = true;
            }
            continue;
        }
        output.push(token.clone());
    }
    if inserted {
        return output;
    }
    if output.is_empty() || output == ["--profile", "acp"] {
        let mut default = vec!["--profile".to_owned(), "acp".to_owned()];
        default.push("--patch".to_owned());
        default.push(patch_path);
        return default;
    }
    output
}

/// Résolution d'une commande explicite (chemin existant ou nom dans le
/// `PATH`) ; `Some(Err(…))` si explicite mais introuvable, `None` si
/// l'auto-détection s'applique (`None`/vide/`"auto"`).
fn resolve_explicit_binary(
    configured: Option<&str>,
    display_name: &str,
) -> Option<Result<ResolvedCommand, String>> {
    let command = configured
        .map(str::trim)
        .filter(|command| !command.is_empty() && !command.eq_ignore_ascii_case("auto"))?;
    let path = Path::new(command);
    if command.contains('/') || command.contains('\\') || path.is_absolute() {
        return Some(if path.is_file() {
            Ok(ResolvedCommand {
                program: command.to_owned(),
                source: "config",
            })
        } else {
            Err(format!("binaire {display_name} introuvable: {command}"))
        });
    }
    Some(match find_in_path(command) {
        Some(found) => Ok(ResolvedCommand {
            program: found.to_string_lossy().into_owned(),
            source: "config",
        }),
        None => Err(format!("binaire {display_name} introuvable: {command}")),
    })
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

fn env_non_empty_path(key: &str) -> Option<PathBuf> {
    std::env::var(key)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn program_file_name(base: &str) -> String {
    if cfg!(windows) {
        format!("{base}.exe")
    } else {
        base.to_owned()
    }
}

/// Candidats d'installation utilisateur de Grok Build (`grok`) hors `PATH` :
/// `$GROK_HOME/bin/grok(.exe)` si défini, sinon (et en plus)
/// `~/.grok/bin/grok(.exe)`.
pub fn grok_install_candidates(grok_home: Option<&Path>, home: Option<&Path>) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    let mut push = |candidate: PathBuf| {
        if !candidates.contains(&candidate) {
            candidates.push(candidate);
        }
    };
    if let Some(grok_home) = grok_home {
        push(grok_home.join("bin").join(program_file_name("grok")));
    }
    if let Some(home) = home {
        push(
            home.join(".grok")
                .join("bin")
                .join(program_file_name("grok")),
        );
    }
    candidates
}

/// Résout le binaire Grok Build (`grok`, xAI ; commande ACP `grok agent stdio`).
///
/// `configured` : chemin/nom explicite, ou `None`/`"auto"`/vide pour
/// l'auto-détection. En mode auto : explicite > `grok` dans le `PATH` >
/// `$GROK_HOME/bin/grok(.exe)` / `~/.grok/bin/grok(.exe)` (`user-install`).
pub fn resolve_grok_command(configured: Option<&str>) -> Result<ResolvedCommand, String> {
    if let Some(resolved) = resolve_explicit_binary(configured, "Grok Build (grok)") {
        return resolved;
    }
    let mut attempts: Vec<&str> = Vec::new();
    if let Some(found) = find_in_path("grok") {
        return Ok(ResolvedCommand {
            program: found.to_string_lossy().into_owned(),
            source: "path",
        });
    }
    attempts.push("PATH (grok)");
    for candidate in grok_install_candidates(
        env_non_empty_path("GROK_HOME").as_deref(),
        home_dir().as_deref(),
    ) {
        if candidate.is_file() {
            return Ok(ResolvedCommand {
                program: candidate.to_string_lossy().into_owned(),
                source: "user-install",
            });
        }
    }
    attempts.push("$GROK_HOME/bin/grok, ~/.grok/bin/grok");
    Err(format!(
        "binaire Grok Build (grok) introuvable (essayé : {})",
        attempts.join(", ")
    ))
}

/// Candidats d'installation utilisateur de Kimi Code (`kimi`) hors `PATH` :
/// `$KIMI_INSTALL_DIR/bin/kimi(.exe)` si défini, sinon
/// `~/.kimi-code/bin/kimi(.exe)`, et `~/.local/bin/kimi` sous Unix.
pub fn kimi_install_candidates(
    kimi_install_dir: Option<&Path>,
    home: Option<&Path>,
) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    let mut push = |candidate: PathBuf| {
        if !candidates.contains(&candidate) {
            candidates.push(candidate);
        }
    };
    if let Some(dir) = kimi_install_dir {
        push(dir.join("bin").join(program_file_name("kimi")));
    }
    if let Some(home) = home {
        push(
            home.join(".kimi-code")
                .join("bin")
                .join(program_file_name("kimi")),
        );
        #[cfg(not(windows))]
        push(home.join(".local").join("bin").join("kimi"));
    }
    candidates
}

/// Résout le binaire Kimi Code (`kimi`, Moonshot ; commande ACP `kimi acp`).
///
/// `configured` : chemin/nom explicite, ou `None`/`"auto"`/vide pour
/// l'auto-détection. En mode auto : explicite > `kimi` dans le `PATH` >
/// `$KIMI_INSTALL_DIR/bin/kimi(.exe)` (si défini), sinon
/// `~/.kimi-code/bin/kimi(.exe)`, et `~/.local/bin/kimi` sous Unix
/// (`user-install`).
pub fn resolve_kimi_command(configured: Option<&str>) -> Result<ResolvedCommand, String> {
    if let Some(resolved) = resolve_explicit_binary(configured, "Kimi Code (kimi)") {
        return resolved;
    }
    let mut attempts: Vec<&str> = Vec::new();
    if let Some(found) = find_in_path("kimi") {
        return Ok(ResolvedCommand {
            program: found.to_string_lossy().into_owned(),
            source: "path",
        });
    }
    attempts.push("PATH (kimi)");
    for candidate in kimi_install_candidates(
        env_non_empty_path("KIMI_INSTALL_DIR").as_deref(),
        home_dir().as_deref(),
    ) {
        if candidate.is_file() {
            return Ok(ResolvedCommand {
                program: candidate.to_string_lossy().into_owned(),
                source: "user-install",
            });
        }
    }
    attempts.push("$KIMI_INSTALL_DIR/bin/kimi, ~/.kimi-code/bin/kimi");
    #[cfg(not(windows))]
    attempts.push("~/.local/bin/kimi");
    Err(format!(
        "binaire Kimi Code (kimi) introuvable (essayé : {})",
        attempts.join(", ")
    ))
}

/// Candidats d'installation utilisateur de Muse Code (`muse`, Meta) hors
/// `PATH` : `$MUSE_INSTALL_DIR/muse(.exe)` et `$MUSE_INSTALL_DIR/bin/muse(.exe)`
/// si défini, puis `%LOCALAPPDATA%\Programs\muse\muse.exe` sous Windows
/// (repli `~/AppData/Local/Programs/muse/muse.exe`) ou `~/.local/bin/muse`
/// sous Unix.
pub fn muse_install_candidates(
    install_dir: Option<&Path>,
    home: Option<&Path>,
    local_app_data: Option<&Path>,
) -> Vec<PathBuf> {
    let exe = program_file_name("muse");
    let mut candidates = Vec::new();
    let mut push = |candidate: PathBuf| {
        if !candidates.contains(&candidate) {
            candidates.push(candidate);
        }
    };
    if let Some(dir) = install_dir {
        push(dir.join(&exe));
        push(dir.join("bin").join(&exe));
    }
    #[cfg(windows)]
    {
        if let Some(local) = local_app_data {
            push(local.join("Programs").join("muse").join(&exe));
        }
        if let Some(home) = home {
            push(
                home.join("AppData")
                    .join("Local")
                    .join("Programs")
                    .join("muse")
                    .join(&exe),
            );
        }
    }
    #[cfg(not(windows))]
    {
        let _ = local_app_data;
        if let Some(home) = home {
            push(home.join(".local").join("bin").join(&exe));
        }
    }
    candidates
}

/// Résout le binaire Muse Code (`muse`, Meta Platforms ; commande ACP
/// `muse acp`).
///
/// `configured` : chemin/nom explicite, ou `None`/`"auto"`/vide pour
/// l'auto-détection. En mode auto : explicite > `muse` dans le `PATH` >
/// `$MUSE_INSTALL_DIR/muse(.exe)` ou `$MUSE_INSTALL_DIR/bin/muse(.exe)` >
/// `~/.local/bin/muse` (Unix) / `%LOCALAPPDATA%\Programs\muse\muse.exe`
/// (Windows) (`user-install`).
pub fn resolve_muse_command(configured: Option<&str>) -> Result<ResolvedCommand, String> {
    if let Some(resolved) = resolve_explicit_binary(configured, "Muse Code (muse)") {
        return resolved;
    }
    let mut attempts: Vec<&str> = Vec::new();
    if let Some(found) = find_in_path("muse") {
        return Ok(ResolvedCommand {
            program: found.to_string_lossy().into_owned(),
            source: "path",
        });
    }
    attempts.push("PATH (muse)");
    for candidate in muse_install_candidates(
        env_non_empty_path("MUSE_INSTALL_DIR").as_deref(),
        home_dir().as_deref(),
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .as_deref(),
    ) {
        if candidate.is_file() {
            return Ok(ResolvedCommand {
                program: candidate.to_string_lossy().into_owned(),
                source: "user-install",
            });
        }
    }
    attempts.push("$MUSE_INSTALL_DIR/muse, $MUSE_INSTALL_DIR/bin/muse");
    #[cfg(windows)]
    attempts.push("%LOCALAPPDATA%\\Programs\\muse\\muse.exe");
    #[cfg(not(windows))]
    attempts.push("~/.local/bin/muse");
    Err(format!(
        "binaire Muse Code (muse) introuvable (essayé : {})",
        attempts.join(", ")
    ))
}

/// Candidats d'installation utilisateur de GitHub Copilot CLI (`copilot`)
/// hors `PATH` : `~/.local/bin/copilot` sous Unix (script d'installation
/// `https://gh.io/copilot-install`). Aucun candidat sous Windows (npm/winget
/// mettent le binaire dans le `PATH`).
#[allow(unused_mut)]
pub fn copilot_install_candidates(home: Option<&Path>) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    #[cfg(not(windows))]
    if let Some(home) = home {
        candidates.push(home.join(".local").join("bin").join("copilot"));
    }
    #[cfg(windows)]
    let _ = home;
    candidates
}

/// Résout le binaire GitHub Copilot CLI (`copilot` ; commande ACP
/// `copilot --acp --stdio`).
///
/// `configured` : chemin/nom explicite, ou `None`/`"auto"`/vide pour
/// l'auto-détection. En mode auto : explicite > `copilot` dans le `PATH` >
/// `~/.local/bin/copilot` (Unix) (`user-install`).
pub fn resolve_copilot_command(configured: Option<&str>) -> Result<ResolvedCommand, String> {
    if let Some(resolved) = resolve_explicit_binary(configured, "GitHub Copilot (copilot)") {
        return resolved;
    }
    let mut attempts: Vec<&str> = Vec::new();
    if let Some(found) = find_in_path("copilot") {
        return Ok(ResolvedCommand {
            program: found.to_string_lossy().into_owned(),
            source: "path",
        });
    }
    attempts.push("PATH (copilot)");
    for candidate in copilot_install_candidates(home_dir().as_deref()) {
        if candidate.is_file() {
            return Ok(ResolvedCommand {
                program: candidate.to_string_lossy().into_owned(),
                source: "user-install",
            });
        }
    }
    #[cfg(not(windows))]
    attempts.push("~/.local/bin/copilot");
    Err(format!(
        "binaire GitHub Copilot (copilot) introuvable (essayé : {})",
        attempts.join(", ")
    ))
}

/// Candidats d'installation du pont ACP ZCode (`zcode-acp-server`) hors
/// `PATH` : shim npm global Windows (`%APPDATA%\npm\zcode-acp-server.cmd`,
/// repli dérivé de `home` : `AppData/Roaming/npm/...`, source `npm`) et
/// `~/.local/bin/zcode-acp-server` sous Unix (source `user-install`).
/// Retourne `(candidat, source)`.
pub fn zcode_bridge_candidates(
    appdata: Option<&Path>,
    home: Option<&Path>,
) -> Vec<(PathBuf, &'static str)> {
    let mut candidates: Vec<(PathBuf, &'static str)> = Vec::new();
    let mut push = |candidate: PathBuf, source: &'static str| {
        if !candidates
            .iter()
            .any(|(existing, _)| existing == &candidate)
        {
            candidates.push((candidate, source));
        }
    };
    #[cfg(windows)]
    {
        if let Some(appdata) = appdata {
            push(appdata.join("npm").join("zcode-acp-server.cmd"), "npm");
        }
        if let Some(home) = home {
            let derived = home
                .join("AppData")
                .join("Roaming")
                .join("npm")
                .join("zcode-acp-server.cmd");
            push(derived, "npm");
        }
    }
    #[cfg(not(windows))]
    {
        let _ = appdata;
        if let Some(home) = home {
            push(
                home.join(".local").join("bin").join("zcode-acp-server"),
                "user-install",
            );
        }
    }
    candidates
}

/// Résout le binaire du pont ACP ZCode (`zcode-acp-server`, package npm
/// pont communautaire qui lance `zcode app-server --stdio` ; ZCode CLI n'a
/// pas de mode ACP natif).
///
/// `configured` : chemin/nom explicite, ou `None`/`"auto"`/vide pour
/// l'auto-détection. En mode auto : explicite > `zcode-acp-server` dans le
/// `PATH` (`path`) > shim npm global Windows (`npm`) ou
/// `~/.local/bin/zcode-acp-server` (Unix, `user-install`).
/// Rucher ne résout pas le CLI `zcode` lui-même : le pont l'auto-découvre
/// (`ZCODE_BIN` > PATH > bundle Desktop).
pub fn resolve_zcode_command(configured: Option<&str>) -> Result<ResolvedCommand, String> {
    if let Some(resolved) = resolve_explicit_binary(configured, "Z.ai ZCode (zcode-acp-server)") {
        return resolved;
    }
    let mut attempts: Vec<&str> = Vec::new();
    if let Some(found) = find_in_path("zcode-acp-server") {
        return Ok(ResolvedCommand {
            program: found.to_string_lossy().into_owned(),
            source: "path",
        });
    }
    attempts.push("PATH (zcode-acp-server)");
    for (candidate, source) in zcode_bridge_candidates(
        std::env::var_os("APPDATA").map(PathBuf::from).as_deref(),
        home_dir().as_deref(),
    ) {
        if candidate.is_file() {
            return Ok(ResolvedCommand {
                program: candidate.to_string_lossy().into_owned(),
                source,
            });
        }
    }
    #[cfg(windows)]
    attempts.push("%APPDATA%\\npm\\zcode-acp-server.cmd");
    #[cfg(not(windows))]
    attempts.push("~/.local/bin/zcode-acp-server");
    Err(format!(
        "binaire Z.ai ZCode (zcode-acp-server) introuvable (essayé : {}) ; installer le pont avec `npm install -g zcode-acp-server` (Node.js >= 24, ZCode Desktop/CLI requis en dessous)",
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
    fn claude_explicit_resolution_and_missing_error() {
        let dir = tempfile::TempDir::new().unwrap();
        let exe = dir.path().join(if cfg!(windows) {
            "claude-agent-acp.exe"
        } else {
            "claude-agent-acp"
        });
        std::fs::write(&exe, b"stub").unwrap();
        let resolved = resolve_claude_command(Some(&exe.to_string_lossy())).unwrap();
        assert_eq!(resolved.source, "config");
        assert_eq!(Path::new(&resolved.program), exe);
        let err = resolve_claude_command(Some("claude-agent-acp-inexistant-xyz")).unwrap_err();
        assert!(err.contains("introuvable"), "{err}");
        assert!(err.contains("Claude"), "{err}");
    }

    #[test]
    fn deepseek_explicit_resolution_and_missing_error() {
        let dir = tempfile::TempDir::new().unwrap();
        let exe = dir
            .path()
            .join(if cfg!(windows) { "dsh.exe" } else { "dsh" });
        std::fs::write(&exe, b"stub").unwrap();
        let resolved = resolve_deepseek_command(Some(&exe.to_string_lossy())).unwrap();
        assert_eq!(resolved.source, "config");
        assert_eq!(Path::new(&resolved.program), exe);
        let err = resolve_deepseek_command(Some("dsh-inexistant-xyz")).unwrap_err();
        assert!(err.contains("introuvable"), "{err}");
        assert!(err.contains("DeepSeek"), "{err}");
        assert!(err.contains("dsh"), "{err}");
    }

    #[test]
    fn deepseek_install_candidates_match_platform_layout() {
        let home = Path::new("/home/test");
        let local = Path::new("/local");
        let candidates = deepseek_install_candidates(Some(home), Some(local));
        if cfg!(windows) {
            let from_local = local
                .join("Programs")
                .join("DeepSeek Harness")
                .join("resources")
                .join("runtime")
                .join("cli")
                .join("bin")
                .join("dsh.cmd");
            assert_eq!(candidates[0], from_local, "LOCALAPPDATA prioritaire");
            let derived = home
                .join("AppData")
                .join("Local")
                .join("Programs")
                .join("DeepSeek Harness")
                .join("resources")
                .join("runtime")
                .join("cli")
                .join("bin")
                .join("dsh.cmd");
            assert_eq!(candidates[1], derived);
            // Dédoublonnage : LOCALAPPDATA dérivé de home ne produit pas de doublon.
            let local_from_home = home.join("AppData").join("Local");
            let deduped = deepseek_install_candidates(Some(home), Some(local_from_home.as_path()));
            assert_eq!(deduped.len(), 1, "candidats: {deduped:?}");
            assert!(
                deduped.iter().all(|c| c.ends_with("dsh.cmd")),
                "Windows : le CLI bundlé Desktop est dsh.cmd, pas un .exe: {deduped:?}"
            );
        } else {
            assert_eq!(
                candidates,
                vec![
                    home.join(".local").join("bin").join("dsh"),
                    home.join("Applications")
                        .join("DeepSeek Harness.app")
                        .join("Contents")
                        .join("Resources")
                        .join("runtime")
                        .join("cli")
                        .join("bin")
                        .join("dsh"),
                ]
            );
        }
        assert!(deepseek_install_candidates(None, None).is_empty());
    }

    #[test]
    fn deepseek_auto_detects_desktop_bundle_when_present() {
        // Sur ce poste (et tout poste avec l'app Desktop), l'auto doit
        // trouver dsh via un candidat — PATH (menu Manage dsh Command),
        // Desktop bundlé ou ~/.local/bin — jamais une erreur "config".
        for configured in [None, Some("auto")] {
            if let Ok(resolved) = resolve_deepseek_command(configured) {
                assert!(
                    ["path", "desktop"].contains(&resolved.source),
                    "source inattendue: {}",
                    resolved.source
                );
                assert!(Path::new(&resolved.program).is_file());
            }
        }
    }

    #[test]
    fn deepseek_auto_treats_empty_and_auto_as_detection() {
        for configured in [None, Some(""), Some("  "), Some("auto"), Some("AUTO")] {
            if let Err(err) = resolve_deepseek_command(configured) {
                assert!(err.contains("essayé"), "{err}");
                assert!(err.contains("DeepSeek"), "{err}");
                assert!(err.contains("dsh"), "{err}");
            }
        }
    }

    #[test]
    fn claude_auto_treats_empty_and_auto_as_detection() {
        // Sans configuration explicite, la fonction ne retourne jamais une
        // erreur de chemin "config" : seule l'absence d'installation échoue,
        // avec les candidats essayés.
        for configured in [None, Some(""), Some("  "), Some("auto"), Some("AUTO")] {
            if let Err(err) = resolve_claude_command(configured) {
                assert!(err.contains("essayé"), "{err}");
                assert!(err.contains("Claude"), "{err}");
                assert!(err.contains("claude-agent-acp"), "{err}");
            }
        }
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
    fn grok_explicit_resolution_and_missing_error() {
        let dir = tempfile::TempDir::new().unwrap();
        let exe = dir
            .path()
            .join(if cfg!(windows) { "grok.exe" } else { "grok" });
        std::fs::write(&exe, b"stub").unwrap();
        let resolved = resolve_grok_command(Some(&exe.to_string_lossy())).unwrap();
        assert_eq!(resolved.source, "config");
        assert_eq!(Path::new(&resolved.program), exe);
        let err = resolve_grok_command(Some("grok-inexistant-xyz")).unwrap_err();
        assert!(err.contains("introuvable"), "{err}");
        assert!(err.contains("Grok"), "{err}");
    }

    #[test]
    fn grok_auto_treats_empty_and_auto_as_detection() {
        for configured in [None, Some(""), Some("  "), Some("auto"), Some("AUTO")] {
            if let Err(err) = resolve_grok_command(configured) {
                assert!(err.contains("essayé"), "{err}");
                assert!(err.contains("Grok"), "{err}");
                assert!(err.contains("grok"), "{err}");
            }
        }
        let home = Path::new("/home/test");
        let grok_home = Path::new("/opt/grok");
        let candidates = grok_install_candidates(Some(grok_home), Some(home));
        let name = if cfg!(windows) { "grok.exe" } else { "grok" };
        assert_eq!(candidates[0], grok_home.join("bin").join(name));
        assert!(candidates.contains(&home.join(".grok").join("bin").join(name)));
        assert!(grok_install_candidates(None, None).is_empty());
    }

    #[test]
    fn kimi_explicit_resolution_and_missing_error() {
        let dir = tempfile::TempDir::new().unwrap();
        let exe = dir
            .path()
            .join(if cfg!(windows) { "kimi.exe" } else { "kimi" });
        std::fs::write(&exe, b"stub").unwrap();
        let resolved = resolve_kimi_command(Some(&exe.to_string_lossy())).unwrap();
        assert_eq!(resolved.source, "config");
        assert_eq!(Path::new(&resolved.program), exe);
        let err = resolve_kimi_command(Some("kimi-inexistant-xyz")).unwrap_err();
        assert!(err.contains("introuvable"), "{err}");
        assert!(err.contains("Kimi"), "{err}");
    }

    #[test]
    fn kimi_auto_treats_empty_and_auto_as_detection() {
        for configured in [None, Some(""), Some("  "), Some("auto"), Some("AUTO")] {
            if let Err(err) = resolve_kimi_command(configured) {
                assert!(err.contains("essayé"), "{err}");
                assert!(err.contains("Kimi"), "{err}");
                assert!(err.contains("kimi"), "{err}");
            }
        }
        let home = Path::new("/home/test");
        let install_dir = Path::new("/opt/kimi");
        let candidates = kimi_install_candidates(Some(install_dir), Some(home));
        let name = if cfg!(windows) { "kimi.exe" } else { "kimi" };
        assert_eq!(candidates[0], install_dir.join("bin").join(name));
        assert!(candidates.contains(&home.join(".kimi-code").join("bin").join(name)));
        if cfg!(windows) {
            assert!(!candidates.iter().any(|c| c.ends_with(".local")));
        } else {
            assert!(candidates.contains(&home.join(".local").join("bin").join("kimi")));
        }
        assert!(kimi_install_candidates(None, None).is_empty());
    }

    #[test]
    fn muse_explicit_resolution_and_missing_error() {
        let dir = tempfile::TempDir::new().unwrap();
        let exe = dir
            .path()
            .join(if cfg!(windows) { "muse.exe" } else { "muse" });
        std::fs::write(&exe, b"stub").unwrap();
        let resolved = resolve_muse_command(Some(&exe.to_string_lossy())).unwrap();
        assert_eq!(resolved.source, "config");
        assert_eq!(Path::new(&resolved.program), exe);
        let err = resolve_muse_command(Some("muse-inexistant-xyz")).unwrap_err();
        assert!(err.contains("introuvable"), "{err}");
        assert!(err.contains("Muse"), "{err}");
    }

    #[test]
    fn muse_auto_treats_empty_and_auto_as_detection() {
        for configured in [None, Some(""), Some("  "), Some("auto"), Some("AUTO")] {
            if let Err(err) = resolve_muse_command(configured) {
                assert!(err.contains("essayé"), "{err}");
                assert!(err.contains("Muse"), "{err}");
            }
        }
        let home = Path::new("/home/test");
        let local = Path::new("/local");
        let install = Path::new("/opt/muse");
        let candidates = muse_install_candidates(Some(install), Some(home), Some(local));
        let name = if cfg!(windows) { "muse.exe" } else { "muse" };
        assert_eq!(candidates[0], install.join(name));
        assert!(candidates.contains(&install.join("bin").join(name)));
        if cfg!(windows) {
            assert!(candidates.contains(&local.join("Programs").join("muse").join(name)));
        } else {
            assert!(candidates.contains(&home.join(".local").join("bin").join(name)));
        }
        assert!(muse_install_candidates(None, None, None).is_empty());
    }

    #[test]
    fn copilot_explicit_resolution_and_missing_error() {
        let dir = tempfile::TempDir::new().unwrap();
        let exe = dir.path().join(if cfg!(windows) {
            "copilot.exe"
        } else {
            "copilot"
        });
        std::fs::write(&exe, b"stub").unwrap();
        let resolved = resolve_copilot_command(Some(&exe.to_string_lossy())).unwrap();
        assert_eq!(resolved.source, "config");
        assert_eq!(Path::new(&resolved.program), exe);
        let err = resolve_copilot_command(Some("copilot-inexistant-xyz")).unwrap_err();
        assert!(err.contains("introuvable"), "{err}");
        assert!(err.contains("Copilot"), "{err}");
    }

    #[test]
    fn copilot_auto_treats_empty_and_auto_as_detection() {
        for configured in [None, Some(""), Some("  "), Some("auto"), Some("AUTO")] {
            if let Err(err) = resolve_copilot_command(configured) {
                assert!(err.contains("essayé"), "{err}");
                assert!(err.contains("Copilot"), "{err}");
            }
        }
        let home = Path::new("/home/test");
        let candidates = copilot_install_candidates(Some(home));
        if cfg!(windows) {
            assert!(candidates.is_empty(), "aucun candidat user-install Windows");
        } else {
            assert_eq!(
                candidates,
                vec![home.join(".local").join("bin").join("copilot")]
            );
        }
        assert!(copilot_install_candidates(None).is_empty());
    }

    #[test]
    fn zcode_explicit_resolution_and_missing_error() {
        let dir = tempfile::TempDir::new().unwrap();
        let exe = dir.path().join(if cfg!(windows) {
            "zcode-acp-server.cmd"
        } else {
            "zcode-acp-server"
        });
        std::fs::write(&exe, b"stub").unwrap();
        let resolved = resolve_zcode_command(Some(&exe.to_string_lossy())).unwrap();
        assert_eq!(resolved.source, "config");
        assert_eq!(Path::new(&resolved.program), exe);
        let err = resolve_zcode_command(Some("zcode-acp-server-inexistant-xyz")).unwrap_err();
        assert!(err.contains("introuvable"), "{err}");
        assert!(err.contains("ZCode"), "{err}");
        assert!(err.contains("zcode-acp-server"), "{err}");
    }

    #[test]
    fn zcode_auto_treats_empty_and_auto_as_detection() {
        for configured in [None, Some(""), Some("  "), Some("auto"), Some("AUTO")] {
            if let Err(err) = resolve_zcode_command(configured) {
                assert!(err.contains("essayé"), "{err}");
                assert!(err.contains("ZCode"), "{err}");
                assert!(err.contains("zcode-acp-server"), "{err}");
                assert!(err.contains("npm install -g zcode-acp-server"), "{err}");
            }
        }
        let home = Path::new("/home/test");
        let appdata = Path::new("/appdata");
        let candidates = zcode_bridge_candidates(Some(appdata), Some(home));
        if cfg!(windows) {
            assert_eq!(
                candidates[0],
                (appdata.join("npm").join("zcode-acp-server.cmd"), "npm")
            );
            assert!(candidates.iter().any(|(path, source)| {
                *source == "npm" && path.ends_with("zcode-acp-server.cmd")
            }));
            // Dédoublonnage quand APPDATA est dérivé de home.
            let derived_appdata = home.join("AppData").join("Roaming");
            let deduped = zcode_bridge_candidates(Some(derived_appdata.as_path()), Some(home));
            assert_eq!(deduped.len(), 1, "candidats: {deduped:?}");
        } else {
            assert_eq!(
                candidates,
                vec![(
                    home.join(".local").join("bin").join("zcode-acp-server"),
                    "user-install"
                )]
            );
        }
        assert!(zcode_bridge_candidates(None, None).is_empty());
    }

    const CREDENTIALS_WITH_DESKTOP_LOGIN: &str = "version: 1\nrecords:\n  deepseek-account-platform/device:\n    kind: grant\n    payload:\n      id: abc\n  deepseek-account-platform/default:\n    kind: grant\n    payload:\n      version: 1\n      token: un-token-non-vide\n      issuer: https://platform.deepseek.com\n  client-remote-connection/browser-session:\n    kind: grant\n    payload:\n      secret: autre\nrefs:\n  DEEPSEEK_API_KEY: \"****0000\"\n";

    #[test]
    fn deepseek_desktop_login_detection_covers_records() {
        assert!(deepseek_has_desktop_account_login(
            CREDENTIALS_WITH_DESKTOP_LOGIN
        ));
        // Token vide sous le record compte : pas de login exploitable.
        let empty_token = CREDENTIALS_WITH_DESKTOP_LOGIN.replace("un-token-non-vide", "\"\"");
        assert!(!deepseek_has_desktop_account_login(&empty_token));
        let blank_token = CREDENTIALS_WITH_DESKTOP_LOGIN.replace("un-token-non-vide", " ");
        assert!(!deepseek_has_desktop_account_login(&blank_token));
        // Token sous un autre record seulement.
        assert!(!deepseek_has_desktop_account_login(
            "records:\n  autre/record:\n    payload:\n      token: abc\n"
        ));
        // Record compte sans token.
        assert!(!deepseek_has_desktop_account_login(
            "records:\n  deepseek-account-platform/default:\n    kind: grant\n    payload:\n      version: 1\n"
        ));
        // Token après la fin du record compte (record suivant).
        assert!(!deepseek_has_desktop_account_login(
            "records:\n  deepseek-account-platform/default:\n    payload:\n      version: 1\n  autre/record:\n    payload:\n      token: abc\n"
        ));
        assert!(!deepseek_has_desktop_account_login(""));
        assert!(!deepseek_has_desktop_account_login("pas du yaml"));
    }

    #[test]
    fn deepseek_desktop_patch_model_extraction() {
        let patch = "- id: agent-default-model\n  config:\n    provider: deepseek-account\n    model: deepseek-flash\n    reasoningEffort: max\n- id: acp\n  config:\n    model: autre-modele\n";
        assert_eq!(
            deepseek_desktop_patch_model(patch).as_deref(),
            Some("deepseek-flash")
        );
        // Guillemets retirés, commentaire ignoré.
        let quoted =
            "- id: agent-default-model\n  config:\n    model: \"deepseek-pro\" # commentaire\n";
        assert_eq!(
            deepseek_desktop_patch_model(quoted).as_deref(),
            Some("deepseek-pro")
        );
        // Absent / autre bloc seulement.
        assert_eq!(
            deepseek_desktop_patch_model("- id: acp\n  config:\n    model: x\n"),
            None
        );
        assert_eq!(deepseek_desktop_patch_model(""), None);
        // Valeur !!js ignorée.
        assert_eq!(
            deepseek_desktop_patch_model(
                "- id: agent-default-model\n  config:\n    model: !!js/function process.env.X\n"
            ),
            None
        );
        // Commentaires avant le modèle ignorés.
        assert_eq!(
            deepseek_desktop_patch_model(
                "# commentaire\n- id: agent-default-model # bloc\n  config:\n    # model: pas-celui-ci\n    model: deepseek-flash\n"
            )
            .as_deref(),
            Some("deepseek-flash")
        );
    }

    #[test]
    fn deepseek_account_patch_yaml_content() {
        assert_eq!(
            deepseek_account_patch_yaml("deepseek-flash"),
            "- id: agent-default-model\n  config:\n    provider: deepseek-account\n    model: deepseek-flash\n- id: acp\n  config:\n    provider: deepseek-account\n    model: deepseek-flash\n- id: llm-deepseek\n  disabled: true\n"
        );
    }

    #[test]
    fn ensure_deepseek_account_patch_in_creates_and_updates_overlay() {
        let dir = tempfile::TempDir::new().unwrap();
        let home = dir.path();
        // Sans login compte : rien n'est créé.
        std::fs::write(home.join(".credentials.yaml"), "version: 1\nrecords: {}\n").unwrap();
        assert_eq!(ensure_deepseek_account_patch_in(home), None);
        assert!(!home.join(DEEPSEEK_ACCOUNT_PATCH_FILE).exists());

        // Avec login compte + profil desktop déclarant un modèle.
        std::fs::write(
            home.join(".credentials.yaml"),
            CREDENTIALS_WITH_DESKTOP_LOGIN,
        )
        .unwrap();
        let desktop_dir = home.join("profiles").join("desktop");
        std::fs::create_dir_all(&desktop_dir).unwrap();
        std::fs::write(
            desktop_dir.join("cordis.patch.yml"),
            "- id: agent-default-model\n  config:\n    provider: deepseek-account\n    model: deepseek-pro\n",
        )
        .unwrap();
        let target = ensure_deepseek_account_patch_in(home).expect("overlay créé");
        assert_eq!(target, home.join(DEEPSEEK_ACCOUNT_PATCH_FILE));
        let content = std::fs::read_to_string(&target).unwrap();
        assert_eq!(content, deepseek_account_patch_yaml("deepseek-pro"));
        assert!(!content.contains("token"), "aucun secret dans l'overlay");

        // Réexécution sans changement : même chemin, contenu inchangé.
        assert_eq!(ensure_deepseek_account_patch_in(home), Some(target.clone()));
        assert_eq!(
            std::fs::read_to_string(&target).unwrap(),
            deepseek_account_patch_yaml("deepseek-pro")
        );

        // Le modèle du profil desktop change : l'overlay est réécrit.
        std::fs::write(
            desktop_dir.join("cordis.patch.yml"),
            "- id: agent-default-model\n  config:\n    model: deepseek-flash\n",
        )
        .unwrap();
        assert_eq!(ensure_deepseek_account_patch_in(home), Some(target.clone()));
        assert_eq!(
            std::fs::read_to_string(&target).unwrap(),
            deepseek_account_patch_yaml("deepseek-flash")
        );

        // Sans profil desktop : repli deepseek-flash.
        std::fs::remove_file(desktop_dir.join("cordis.patch.yml")).unwrap();
        std::fs::write(
            desktop_dir.join("cordis.patch.yml"),
            "- id: agent-default-model\n  config:\n    model: deepseek-pro\n",
        )
        .unwrap();
        assert_eq!(ensure_deepseek_account_patch_in(home), Some(target));
    }

    #[test]
    fn ensure_deepseek_account_patch_in_fallback_model_without_desktop_patch() {
        let dir = tempfile::TempDir::new().unwrap();
        std::fs::write(
            dir.path().join(".credentials.yaml"),
            CREDENTIALS_WITH_DESKTOP_LOGIN,
        )
        .unwrap();
        let target = ensure_deepseek_account_patch_in(dir.path()).expect("overlay créé");
        assert_eq!(
            std::fs::read_to_string(&target).unwrap(),
            deepseek_account_patch_yaml(DEEPSEEK_ACCOUNT_FALLBACK_MODEL)
        );
    }

    #[test]
    fn normalize_deepseek_args_repairs_or_strips_bare_patch() {
        let patch = Path::new("/home/test/.dsh/rucher-acp-account.patch.yml");
        let patch_str = patch.to_string_lossy().into_owned();
        let strings = |values: &[&str]| -> Vec<String> {
            values.iter().map(|value| (*value).to_owned()).collect()
        };

        // Vide + patch -> défaut + patch.
        assert_eq!(
            normalize_deepseek_args(vec![], Some(patch)),
            strings(&["--profile", "acp", "--patch", &patch_str])
        );
        // Défaut + patch -> ajout.
        assert_eq!(
            normalize_deepseek_args(strings(&["--profile", "acp"]), Some(patch)),
            strings(&["--profile", "acp", "--patch", &patch_str])
        );
        // Défaut avec espaces nettoyés -> ajout.
        assert_eq!(
            normalize_deepseek_args(strings(&[" --profile ", " acp"]), Some(patch)),
            strings(&["--profile", "acp", "--patch", &patch_str])
        );
        // --patch nu en fin de liste + patch -> chemin ajouté.
        assert_eq!(
            normalize_deepseek_args(strings(&["--profile", "acp", "--patch"]), Some(patch)),
            strings(&["--profile", "acp", "--patch", &patch_str])
        );
        // --patch nu sans patch dispo -> retiré, défaut conservé.
        assert_eq!(
            normalize_deepseek_args(strings(&["--profile", "acp", "--patch"]), None),
            strings(&["--profile", "acp"])
        );
        // --patch suivi d'un autre flag + patch -> chemin inséré avant.
        assert_eq!(
            normalize_deepseek_args(
                strings(&["--profile", "acp", "--patch", "--foo"]),
                Some(patch)
            ),
            strings(&["--profile", "acp", "--patch", &patch_str, "--foo"])
        );
        // --patch= vide + patch -> réparé ; sans patch -> retiré.
        assert_eq!(
            normalize_deepseek_args(strings(&["--profile", "acp", "--patch="]), Some(patch)),
            strings(&["--profile", "acp", "--patch", &patch_str])
        );
        assert_eq!(
            normalize_deepseek_args(strings(&["--profile", "acp", "--patch="]), None),
            strings(&["--profile", "acp"])
        );
        // --patch vide suivi d'un flag, sans patch -> --patch retiré.
        assert_eq!(
            normalize_deepseek_args(strings(&["--profile", "acp", "--patch", "", "--foo"]), None),
            strings(&["--profile", "acp", "--foo"])
        );
        // Patch valide existant -> inchangé (avec ou sans auto-patch dispo).
        let valid = strings(&["--profile", "acp", "--patch", "mon-chemin.yml"]);
        assert_eq!(normalize_deepseek_args(valid.clone(), Some(patch)), valid);
        assert_eq!(normalize_deepseek_args(valid.clone(), None), valid);
        let valid_eq = strings(&["--profile", "acp", "--patch=mon-chemin.yml"]);
        assert_eq!(
            normalize_deepseek_args(valid_eq.clone(), Some(patch)),
            valid_eq
        );
        // Args sans --patch respectés (hors défaut exact).
        assert_eq!(
            normalize_deepseek_args(strings(&["acp"]), Some(patch)),
            strings(&["acp"])
        );
        assert_eq!(
            normalize_deepseek_args(strings(&["--profile", "acp", "--foo"]), Some(patch)),
            strings(&["--profile", "acp", "--foo"])
        );
        assert_eq!(
            normalize_deepseek_args(strings(&["--profile", "acp"]), None),
            strings(&["--profile", "acp"])
        );
        // Vide sans patch -> défaut seul.
        assert_eq!(
            normalize_deepseek_args(vec![], None),
            strings(&["--profile", "acp"])
        );
    }

    #[test]
    fn deepseek_uses_account_patch_detects_overlay_arg() {
        let overlay = "/home/test/.dsh/rucher-acp-account.patch.yml";
        assert!(deepseek_uses_account_patch(&[
            "--profile".to_owned(),
            "acp".to_owned(),
            "--patch".to_owned(),
            overlay.to_owned()
        ]));
        assert!(deepseek_uses_account_patch(&[format!("--patch={overlay}")]));
        if cfg!(windows) {
            assert!(deepseek_uses_account_patch(&[
                "--patch".to_owned(),
                "C:\\Users\\test\\.dsh\\rucher-acp-account.patch.yml".to_owned()
            ]));
        }
        assert!(!deepseek_uses_account_patch(&[
            "--profile".to_owned(),
            "acp".to_owned()
        ]));
        assert!(!deepseek_uses_account_patch(&[
            "--patch".to_owned(),
            "autre-overlay.yml".to_owned()
        ]));
        assert!(!deepseek_uses_account_patch(&["--patch".to_owned()]));
        assert!(!deepseek_uses_account_patch(&["--patch=".to_owned()]));
        assert!(!deepseek_uses_account_patch(&[]));
    }

    #[test]
    fn deepseek_official_model_remap_to_account() {
        assert!(is_deepseek_official_model_id(
            "[\"deepseek-official\",\"deepseek-flash\"]"
        ));
        assert!(is_deepseek_official_model_id(
            "[ \"deepseek-official\" , \"deepseek-v4-flash\" ]"
        ));
        assert!(!is_deepseek_official_model_id(
            "[\"deepseek-account\",\"deepseek-flash\"]"
        ));
        assert!(!is_deepseek_official_model_id("deepseek-default"));
        assert!(!is_deepseek_official_model_id("deepseek-flash"));
        assert!(!is_deepseek_official_model_id("[\"autre\",\"x\"]"));
        assert!(!is_deepseek_official_model_id("pas du json"));
        assert!(!is_deepseek_official_model_id(
            "[{\"deepseek-official\": 1}]"
        ));

        assert_eq!(
            remap_deepseek_account_model("[\"deepseek-official\",\"deepseek-flash\"]"),
            "[\"deepseek-account\",\"deepseek-flash\"]"
        );
        assert_eq!(
            remap_deepseek_account_model("[ \"deepseek-official\" , \"deepseek-v4-flash\" ]"),
            "[\"deepseek-account\",\"deepseek-v4-flash\"]"
        );
        // Déjà compte / non-JSONarray : inchangé.
        assert_eq!(
            remap_deepseek_account_model("[\"deepseek-account\",\"deepseek-flash\"]"),
            "[\"deepseek-account\",\"deepseek-flash\"]"
        );
        assert_eq!(
            remap_deepseek_account_model("deepseek-default"),
            "deepseek-default"
        );
        assert_eq!(
            remap_deepseek_account_model("deepseek-flash"),
            "deepseek-flash"
        );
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
