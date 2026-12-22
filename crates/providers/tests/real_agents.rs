//! Tests d'intégration réels, ignorés par défaut (agents installés requis).
//!
//! Variables d'environnement :
//! - `RUCHER_TEST_ACP_COMMAND` (+ `RUCHER_TEST_ACP_ARGS` séparés par espaces)
//! - `RUCHER_TEST_CODEX_COMMAND` (+ `RUCHER_TEST_CODEX_ARGS`)

use rucher_providers::{AcpProvider, CodexProvider, Provider};

#[test]
#[ignore = "nécessite un agent ACP installé (RUCHER_TEST_ACP_COMMAND)"]
fn acp_real_agent_is_detected() {
    let Ok(command) = std::env::var("RUCHER_TEST_ACP_COMMAND") else {
        eprintln!("RUCHER_TEST_ACP_COMMAND non défini : test ignoré");
        return;
    };
    let args = std::env::var("RUCHER_TEST_ACP_ARGS")
        .map(|value| value.split_whitespace().map(str::to_owned).collect())
        .unwrap_or_default();
    let provider = AcpProvider::new(command, args);
    let info = provider.info();
    assert!(info.available, "agent ACP introuvable: {:?}", info.detail);
    assert_eq!(info.id, "acp");
}

#[test]
#[ignore = "nécessite codex installé (RUCHER_TEST_CODEX_COMMAND)"]
fn codex_real_agent_is_detected() {
    let command = std::env::var("RUCHER_TEST_CODEX_COMMAND").unwrap_or_else(|_| "codex".to_owned());
    let args = std::env::var("RUCHER_TEST_CODEX_ARGS")
        .map(|value| value.split_whitespace().map(str::to_owned).collect())
        .unwrap_or_default();
    let provider = CodexProvider::new(command, args);
    let info = provider.info();
    assert!(info.available, "Codex introuvable: {:?}", info.detail);
    assert_eq!(info.id, "codex");
}
