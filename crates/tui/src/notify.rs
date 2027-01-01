//! Notifications bureau de la TUI : préférences lues dans la section
//! `[notifications]` du `config.toml` partagé avec le serveur, formatage des
//! messages et envoi natif non bloquant (PowerShell/WinForms sous Windows,
//! `osascript` sous macOS, `notify-send` sous Linux).

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use rucher_protocol::{
    NotificationsConfig, Run, RunStatus, format_duration_ms, run_duration_ms, run_status_label,
    truncate_chars,
};

/// Préférences de notification bureau (section `[notifications]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotificationPrefs {
    pub desktop: bool,
    pub long_run_seconds: u64,
    pub notify_permission: bool,
}

impl Default for NotificationPrefs {
    fn default() -> Self {
        Self {
            desktop: true,
            long_run_seconds: 30,
            notify_permission: true,
        }
    }
}

impl NotificationPrefs {
    /// Convertit la section `[notifications]` partagée (`rucher-protocol`)
    /// en préférences bureau de la TUI. Conversion pure : la surcharge
    /// `RUCHER_TUI_DESKTOP` n'est pas appliquée ici.
    pub fn from_config(config: &NotificationsConfig) -> Self {
        Self {
            desktop: config.desktop,
            long_run_seconds: config.long_run_seconds,
            notify_permission: config.notify_permission,
        }
    }

    /// Applique la surcharge `RUCHER_TUI_DESKTOP` décrite par `value`
    /// (`"0"`/`"false"` désactive, `"1"`/`"true"` active, autre valeur ou
    /// absence : inchangé). Fonction pure, testable sans environnement.
    pub fn with_desktop_override(mut self, value: Option<&str>) -> Self {
        if let Some(enabled) = desktop_enabled_by_env(value) {
            self.desktop = enabled;
        }
        self
    }

    /// [`Self::from_config`] + surcharge `RUCHER_TUI_DESKTOP` lue dans
    /// l'environnement courant.
    pub fn from_config_with_env_override(config: &NotificationsConfig) -> Self {
        let value = std::env::var("RUCHER_TUI_DESKTOP").ok();
        Self::from_config(config).with_desktop_override(value.as_deref())
    }
}

/// Charge les préférences depuis le fichier de configuration résolu par
/// `rucher_protocol::config` (`RUCHER_CONFIG`, sinon `RUCHER_CONFIG_DIR`,
/// sinon `~/.config/rucher/config.toml` avec repli légué plateforme), avec
/// surcharge par la variable d'environnement `RUCHER_TUI_DESKTOP`.
/// Fichier absent ou invalide → défauts.
pub fn load() -> NotificationPrefs {
    let path = rucher_protocol::config::resolve_config_path().ok();
    load_from_path(path.as_deref()).with_desktop_override(env_desktop_value().as_deref())
}

fn env_desktop_value() -> Option<String> {
    std::env::var("RUCHER_TUI_DESKTOP").ok()
}

/// Charge les préférences depuis un fichier de configuration explicite
/// (`None`, fichier absent ou illisible → défauts). Aucune surcharge
/// d'environnement n'est appliquée ici : elle est réservée à [`load`].
pub fn load_from_path(path: Option<&Path>) -> NotificationPrefs {
    let Some(path) = path else {
        return NotificationPrefs::default();
    };
    match std::fs::read_to_string(path) {
        Ok(source) => load_from_str(&source),
        Err(_) => NotificationPrefs::default(),
    }
}

/// Parse la section `[notifications]` d'un contenu TOML via le schéma
/// partagé `rucher_protocol::NotificationsConfig` (défauts intégrés).
/// Contenu invalide → défauts. Fonction pure (aucune lecture
/// d'environnement ni de fichier), donc directement testable.
pub fn load_from_str(source: &str) -> NotificationPrefs {
    match NotificationsConfig::from_toml_str(source) {
        Ok(config) => NotificationPrefs::from_config(&config),
        Err(_) => NotificationPrefs::default(),
    }
}

/// Interprète la valeur de `RUCHER_TUI_DESKTOP` : `"0"`/`"false"` désactive,
/// `"1"`/`"true"` active (insensible à la casse) ; toute autre valeur (ou son
/// absence) ne surcharge rien. Fonction pure, testable sans toucher à
/// l'environnement global.
pub fn desktop_enabled_by_env(value: Option<&str>) -> Option<bool> {
    let normalized = value.map(|value| value.trim().to_ascii_lowercase());
    match normalized.as_deref() {
        Some("0" | "false") => Some(false),
        Some("1" | "true") => Some(true),
        _ => None,
    }
}

fn env_desktop_override() -> Option<bool> {
    let value = env_desktop_value()?;
    desktop_enabled_by_env(Some(&value))
}

/// Horodatage courant en millisecondes, pour `rucher_protocol::run_duration_ms`.
fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(i64::MAX as u128) as i64)
        .unwrap_or(0)
}

/// Vrai si la fin d'un run doit déclencher une notification bureau : bureau
/// activé et durée au moins égale au seuil (`0` = tous les runs). La durée
/// vient de `rucher_protocol::run_duration_ms` (fin absente → maintenant).
pub fn should_notify_desktop_run(prefs: &NotificationPrefs, run: &Run) -> bool {
    if !prefs.desktop {
        return false;
    }
    if prefs.long_run_seconds == 0 {
        return true;
    }
    i128::from(run_duration_ms(run, now_ms()))
        >= i128::from(prefs.long_run_seconds).saturating_mul(1_000)
}

/// Titre et corps de la notification de fin de run. En échec, l'erreur du run
/// (tronquée à 120 caractères) est appendue au corps.
pub fn format_run_notification(thread_title: &str, run: &Run) -> (String, String) {
    let title = "Rucher — run terminé".to_owned();
    let mut body = format!(
        "{thread_title} — {} ({})",
        run_status_label(run.status),
        format_duration_ms(run_duration_ms(run, now_ms()))
    );
    if run.status == RunStatus::Failed
        && let Some(error) = run.error.as_deref()
    {
        let error = error.trim();
        if !error.is_empty() {
            body.push_str(" : ");
            body.push_str(&truncate_chars(error, 120));
        }
    }
    (title, body)
}

/// Titre et corps de la notification de demande de permission (détail tronqué
/// à 120 caractères).
pub fn format_permission_notification(
    thread_title: &str,
    tool: &str,
    detail: &str,
) -> (String, String) {
    let title = "Rucher — permission requise".to_owned();
    let body = format!(
        "{thread_title} — {tool} : {}",
        truncate_chars(detail.trim(), 120)
    );
    (title, body)
}

/// Envoie une notification bureau native, sans attendre sa fin (processus
/// détaché, stdio sur `/dev/null`). Retourne `true` si le spawn a réussi.
/// Si `RUCHER_TUI_DESKTOP` vaut `"0"`/`"false"`, ne lance rien et retourne
/// `false`.
pub fn desktop_notification(title: &str, body: &str) -> bool {
    if env_desktop_override() == Some(false) {
        return false;
    }
    #[cfg(windows)]
    {
        // Titre et corps passés uniquement par variables d'environnement :
        // jamais interpolés dans le script PowerShell (statique).
        const SCRIPT: &str = concat!(
            "Add-Type -AssemblyName System.Windows.Forms; ",
            "$icon = New-Object System.Windows.Forms.NotifyIcon; ",
            "$icon.Icon = [System.Drawing.SystemIcons]::Information; ",
            "$icon.Visible = $true; ",
            "$icon.ShowBalloonTip(5000, $env:RUCHER_NOTIFY_TITLE, $env:RUCHER_NOTIFY_BODY, 'Info'); ",
            "Start-Sleep -Seconds 6; ",
            "$icon.Dispose()",
        );
        let mut command = Command::new("powershell");
        command
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-Command",
                SCRIPT,
            ])
            .env("RUCHER_NOTIFY_TITLE", title)
            .env("RUCHER_NOTIFY_BODY", body);
        spawn_detached(&mut command)
    }
    #[cfg(target_os = "macos")]
    {
        const SCRIPT: &str = "on run argv\n\tdisplay notification (item 2 of argv) with title (item 1 of argv)\nend run";
        let mut command = Command::new("osascript");
        command.arg("-e").arg(SCRIPT).arg(title).arg(body);
        spawn_detached(&mut command)
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let mut command = Command::new("notify-send");
        command.args(["--app-name", "Rucher", title, body]);
        spawn_detached(&mut command)
    }
}

/// Lance la commande en détaché (stdio sur null, sans attendre) et rapporte
/// le succès du spawn.
fn spawn_detached(command: &mut Command) -> bool {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rucher_protocol::{RunId, ThreadId};
    use std::time::SystemTime;

    fn test_run(
        status: RunStatus,
        created_at: i64,
        started_at: Option<i64>,
        finished_at: Option<i64>,
        error: Option<&str>,
    ) -> Run {
        Run {
            id: RunId::new(),
            thread_id: ThreadId::new(),
            status,
            error: error.map(ToOwned::to_owned),
            usage: None,
            diff_stats: None,
            created_at,
            started_at,
            finished_at,
        }
    }

    #[test]
    fn default_prefs_values() {
        let prefs = NotificationPrefs::default();
        assert!(prefs.desktop);
        assert_eq!(prefs.long_run_seconds, 30);
        assert!(prefs.notify_permission);
    }

    #[test]
    fn parse_partial_notifications_merges_with_defaults() {
        let prefs = load_from_str("[notifications]\ndesktop = false\n");
        assert!(!prefs.desktop);
        assert_eq!(prefs.long_run_seconds, 30);
        assert!(prefs.notify_permission);

        let prefs = load_from_str("[notifications]\nlong_run_seconds = 120\n");
        assert!(prefs.desktop);
        assert_eq!(prefs.long_run_seconds, 120);
        assert!(prefs.notify_permission);

        let prefs = load_from_str("[notifications]\nnotify_permission = false\n");
        assert!(prefs.desktop);
        assert_eq!(prefs.long_run_seconds, 30);
        assert!(!prefs.notify_permission);
    }

    #[test]
    fn parse_complete_notifications() {
        let source = "\
[notifications]\ndesktop = false\nlong_run_seconds = 0\nnotify_permission = false\n";
        let prefs = load_from_str(source);
        assert!(!prefs.desktop);
        assert_eq!(prefs.long_run_seconds, 0);
        assert!(!prefs.notify_permission);

        let source = "\
[notifications]\ndesktop = true\nlong_run_seconds = 45\nnotify_permission = true\n";
        assert_eq!(
            load_from_str(source),
            NotificationPrefs {
                desktop: true,
                long_run_seconds: 45,
                notify_permission: true,
            }
        );
    }

    #[test]
    fn parse_missing_section_or_invalid_toml_uses_defaults() {
        assert_eq!(load_from_str(""), NotificationPrefs::default());
        assert_eq!(
            load_from_str("[server]\nport = 7878\n"),
            NotificationPrefs::default()
        );
        assert_eq!(
            load_from_str("[notifications\n"),
            NotificationPrefs::default()
        );
        // Type inattendu : parse invalide → défauts complets.
        assert_eq!(
            load_from_str("[notifications]\ndesktop = \"oui\"\n"),
            NotificationPrefs::default()
        );
    }

    #[test]
    fn load_from_path_missing_none_and_valid_file() {
        assert_eq!(load_from_path(None), NotificationPrefs::default());
        assert_eq!(
            load_from_path(Some(Path::new("rucher-tui-config-inexistant.toml"))),
            NotificationPrefs::default()
        );

        let nanos = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir =
            std::env::temp_dir().join(format!("rucher-tui-notify-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("création du répertoire temporaire");
        let path = dir.join("config.toml");
        std::fs::write(
            &path,
            "[notifications]\ndesktop = false\nlong_run_seconds = 5\n",
        )
        .expect("écriture config.toml");

        let prefs = load_from_path(Some(&path));
        assert!(!prefs.desktop);
        assert_eq!(prefs.long_run_seconds, 5);
        assert!(prefs.notify_permission);

        std::fs::write(&path, "[notifications\n").expect("réécriture config.toml invalide");
        assert_eq!(load_from_path(Some(&path)), NotificationPrefs::default());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn desktop_env_override_parsing_is_case_insensitive() {
        assert_eq!(desktop_enabled_by_env(None), None);
        assert_eq!(desktop_enabled_by_env(Some("")), None);
        assert_eq!(desktop_enabled_by_env(Some("0")), Some(false));
        assert_eq!(desktop_enabled_by_env(Some("false")), Some(false));
        assert_eq!(desktop_enabled_by_env(Some("FALSE")), Some(false));
        assert_eq!(desktop_enabled_by_env(Some("False")), Some(false));
        assert_eq!(desktop_enabled_by_env(Some("1")), Some(true));
        assert_eq!(desktop_enabled_by_env(Some("true")), Some(true));
        assert_eq!(desktop_enabled_by_env(Some("TRUE")), Some(true));
        assert_eq!(desktop_enabled_by_env(Some("True")), Some(true));
        // Valeurs non reconnues : aucune surcharge.
        assert_eq!(desktop_enabled_by_env(Some("yes")), None);
        assert_eq!(desktop_enabled_by_env(Some("2")), None);
    }

    #[test]
    fn format_duration_ms_cases() {
        assert_eq!(format_duration_ms(0), "0 s");
        assert_eq!(format_duration_ms(-5_000), "0 s");
        assert_eq!(format_duration_ms(499), "0 s");
        assert_eq!(format_duration_ms(500), "1 s");
        assert_eq!(format_duration_ms(45_000), "45 s");
        // Arrondi à la seconde : 45,6 s → 46 s.
        assert_eq!(format_duration_ms(45_600), "46 s");
        assert_eq!(format_duration_ms(60_000), "1 min");
        assert_eq!(format_duration_ms(90_000), "1 min 30 s");
        assert_eq!(format_duration_ms(3_599_000), "59 min 59 s");
        assert_eq!(format_duration_ms(7_500_000), "2 h 05 min");
        assert_eq!(format_duration_ms(3_600_000), "1 h 00 min");
    }

    #[test]
    fn run_duration_ms_fallbacks_and_bounds() {
        // Helper partagé du protocole : `now_ms` explicite pour les runs
        // sans `finished_at` (repli sur `now_ms`, début sur `created_at`).
        let completed = test_run(RunStatus::Completed, 0, Some(1_000), Some(46_000), None);
        assert_eq!(run_duration_ms(&completed, 999_000), 45_000);

        // started_at absent → created_at.
        let no_start = test_run(RunStatus::Completed, 10_000, None, Some(70_000), None);
        assert_eq!(run_duration_ms(&no_start, 999_000), 60_000);

        // finished_at absent → now_ms fourni.
        let running = test_run(RunStatus::Running, 10_000, Some(20_000), None, None);
        assert_eq!(run_duration_ms(&running, 80_000), 60_000);

        // Ni started_at ni finished_at : created_at → now_ms.
        let queued = test_run(RunStatus::Queued, 10_000, None, None, None);
        assert_eq!(run_duration_ms(&queued, 10_000), 0);

        // Durée négative bornée à 0.
        let backwards = test_run(RunStatus::Completed, 0, Some(5_000), Some(1_000), None);
        assert_eq!(run_duration_ms(&backwards, 0), 0);
    }

    #[test]
    fn prefs_from_config_and_env_override() {
        let config = NotificationsConfig {
            desktop: false,
            long_run_seconds: 12,
            notify_permission: false,
            ..NotificationsConfig::default()
        };
        // Conversion pure depuis le schéma partagé.
        assert_eq!(
            NotificationPrefs::from_config(&config),
            NotificationPrefs {
                desktop: false,
                long_run_seconds: 12,
                notify_permission: false,
            }
        );
        // Surcharge d'environnement : désactive/active, autre valeur = inchangé.
        assert!(
            !NotificationPrefs::from_config(&NotificationsConfig::default())
                .with_desktop_override(Some("0"))
                .desktop
        );
        assert!(
            NotificationPrefs::from_config(&config)
                .with_desktop_override(Some("true"))
                .desktop
        );
        assert!(
            !NotificationPrefs::from_config(&config)
                .with_desktop_override(Some("yes"))
                .desktop
        );
        assert_eq!(
            NotificationPrefs::from_config(&config).with_desktop_override(None),
            NotificationPrefs::from_config(&config)
        );
    }

    #[test]
    fn should_notify_desktop_run_thresholds() {
        let short = test_run(RunStatus::Completed, 0, Some(0), Some(1_000), None);
        let long = test_run(RunStatus::Completed, 0, Some(0), Some(30_000), None);
        let just_under = test_run(RunStatus::Completed, 0, Some(0), Some(29_999), None);

        // Seuil 30 s (défaut) : en dessous aucun envoi, au seuil envoi.
        let prefs = NotificationPrefs::default();
        assert!(!should_notify_desktop_run(&prefs, &short));
        assert!(!should_notify_desktop_run(&prefs, &just_under));
        assert!(should_notify_desktop_run(&prefs, &long));

        // Seuil 0 : tous les runs, même instantanés.
        let prefs_zero = NotificationPrefs {
            long_run_seconds: 0,
            ..NotificationPrefs::default()
        };
        assert!(should_notify_desktop_run(&prefs_zero, &short));

        // Bureau désactivé : jamais d'envoi.
        let prefs_off = NotificationPrefs {
            desktop: false,
            long_run_seconds: 0,
            ..NotificationPrefs::default()
        };
        assert!(!should_notify_desktop_run(&prefs_off, &long));
        assert!(!should_notify_desktop_run(&prefs_off, &short));
    }

    #[test]
    fn format_run_notification_success_and_statuses() {
        let run = test_run(RunStatus::Completed, 0, Some(1_000), Some(46_000), None);
        let (title, body) = format_run_notification("Corriger le parseur", &run);
        assert_eq!(title, "Rucher — run terminé");
        assert_eq!(body, "Corriger le parseur — terminé (45 s)");

        let cancelled = test_run(RunStatus::Cancelled, 0, Some(0), Some(90_000), None);
        let (_, body) = format_run_notification("Titre", &cancelled);
        assert_eq!(body, "Titre — annulé (1 min 30 s)");

        let interrupted = test_run(RunStatus::Interrupted, 0, Some(0), Some(7_500_000), None);
        let (_, body) = format_run_notification("Titre", &interrupted);
        assert_eq!(body, "Titre — interrompu (2 h 05 min)");

        // Statuts non terminaux : libellé partagé du protocole.
        let running = test_run(RunStatus::Running, 0, Some(0), Some(5_000), None);
        let (_, body) = format_run_notification("Titre", &running);
        assert_eq!(body, "Titre — en cours (5 s)");
    }

    #[test]
    fn format_run_notification_failed_includes_truncated_error() {
        let run = test_run(RunStatus::Failed, 0, Some(0), Some(90_000), Some("boom"));
        let (title, body) = format_run_notification("Corriger le parseur", &run);
        assert_eq!(title, "Rucher — run terminé");
        assert_eq!(body, "Corriger le parseur — échoué (1 min 30 s) : boom");

        // Erreur longue : tronquée à 120 caractères.
        let long_error = "e".repeat(200);
        let run = test_run(
            RunStatus::Failed,
            0,
            Some(0),
            Some(1_000),
            Some(&long_error),
        );
        let (_, body) = format_run_notification("Titre", &run);
        assert!(body.contains(&"e".repeat(120)), "{body}");
        assert!(!body.contains(&"e".repeat(121)), "{body}");

        // Échec sans erreur (ou erreur blanche) : pas d'ajout.
        let run = test_run(RunStatus::Failed, 0, Some(0), Some(1_000), Some("  "));
        let (_, body) = format_run_notification("Titre", &run);
        assert_eq!(body, "Titre — échoué (1 s)");

        // Erreur ignorée hors échec.
        let run = test_run(RunStatus::Completed, 0, Some(0), Some(1_000), Some("boom"));
        let (_, body) = format_run_notification("Titre", &run);
        assert_eq!(body, "Titre — terminé (1 s)");
    }

    #[test]
    fn format_permission_notification_truncates_detail() {
        let (title, body) =
            format_permission_notification("Corriger le parseur", "shell", "cargo test");
        assert_eq!(title, "Rucher — permission requise");
        assert_eq!(body, "Corriger le parseur — shell : cargo test");

        let long_detail = "d".repeat(200);
        let (_, body) = format_permission_notification("Titre", "fs_write", &long_detail);
        assert!(body.contains(&"d".repeat(120)), "{body}");
        assert!(!body.contains(&"d".repeat(121)), "{body}");
    }
}
