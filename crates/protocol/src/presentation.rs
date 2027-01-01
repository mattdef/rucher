//! Helpers de présentation partagés (durées de run, libellés de statut,
//! troncature) — source unique pour le serveur, l'export et la TUI.

use crate::types::{Run, RunStatus};

/// Durée d'un run en millisecondes : `finished_at - started_at`, avec repli
/// sur `created_at` pour le début et sur `now_ms` pour la fin, bornée à 0.
pub fn run_duration_ms(run: &Run, now_ms: i64) -> i64 {
    let end = run.finished_at.unwrap_or(now_ms);
    let start = run.started_at.unwrap_or(run.created_at);
    (end - start).max(0)
}

/// Formate une durée en millisecondes (arrondi à la seconde) :
/// `"0 s"`, `"45 s"`, `"1 min 30 s"`, `"2 h 05 min"`.
pub fn format_duration_ms(ms: i64) -> String {
    let total_seconds = u64::try_from((i128::from(ms.max(0)) + 500) / 1_000).unwrap_or(u64::MAX);
    if total_seconds < 60 {
        format!("{total_seconds} s")
    } else if total_seconds < 3_600 {
        let minutes = total_seconds / 60;
        let seconds = total_seconds % 60;
        if seconds == 0 {
            format!("{minutes} min")
        } else {
            format!("{minutes} min {seconds} s")
        }
    } else {
        let hours = total_seconds / 3_600;
        let minutes = (total_seconds % 3_600) / 60;
        format!("{hours} h {minutes:02} min")
    }
}

/// Libellé français d'un statut de run.
pub fn run_status_label(status: RunStatus) -> &'static str {
    match status {
        RunStatus::Queued => "en attente",
        RunStatus::Running => "en cours",
        RunStatus::WaitingPermission => "en attente de permission",
        RunStatus::Completed => "terminé",
        RunStatus::Failed => "échoué",
        RunStatus::Cancelled => "annulé",
        RunStatus::Interrupted => "interrompu",
    }
}

/// Tronque à `max` caractères (frontières unicode respectées, sans ellipse).
pub fn truncate_chars(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::{RunId, ThreadId};

    fn run(
        status: RunStatus,
        created_at: i64,
        started_at: Option<i64>,
        finished_at: Option<i64>,
    ) -> Run {
        Run {
            id: RunId::new(),
            thread_id: ThreadId::new(),
            status,
            error: None,
            usage: None,
            diff_stats: None,
            created_at,
            started_at,
            finished_at,
        }
    }

    #[test]
    fn run_duration_fallbacks_and_bounds() {
        // started_at absent → created_at ; finished_at absent → now_ms fourni.
        let running = run(RunStatus::Running, 10_000, None, None);
        assert_eq!(run_duration_ms(&running, 70_000), 60_000);
        // finished_at présent prime sur now_ms.
        let completed = run(RunStatus::Completed, 0, Some(2_000), Some(12_000));
        assert_eq!(run_duration_ms(&completed, 999_000), 10_000);
        // Durée négative bornée à 0.
        let backwards = run(RunStatus::Completed, 0, Some(5_000), Some(1_000));
        assert_eq!(run_duration_ms(&backwards, 0), 0);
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
    fn run_status_labels_are_the_server_canonical_ones() {
        assert_eq!(run_status_label(RunStatus::Queued), "en attente");
        assert_eq!(run_status_label(RunStatus::Running), "en cours");
        assert_eq!(
            run_status_label(RunStatus::WaitingPermission),
            "en attente de permission"
        );
        assert_eq!(run_status_label(RunStatus::Completed), "terminé");
        assert_eq!(run_status_label(RunStatus::Failed), "échoué");
        assert_eq!(run_status_label(RunStatus::Cancelled), "annulé");
        assert_eq!(run_status_label(RunStatus::Interrupted), "interrompu");
    }

    #[test]
    fn truncate_chars_is_char_safe_without_ellipsis() {
        assert_eq!(truncate_chars("bonjour", 20), "bonjour");
        assert_eq!(truncate_chars("bonjour", 0), "");
        assert_eq!(truncate_chars("café résumé", 4), "café");
        assert_eq!(truncate_chars("a😀b", 2), "a😀");
        assert_eq!(truncate_chars("", 5), "");
    }
}
