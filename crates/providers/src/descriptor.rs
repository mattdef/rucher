//! Table de descripteurs des providers connus.
//!
//! Source unique des métadonnées affichées (`label`, `description`,
//! `default_args`), de la résolution du binaire et de la construction du
//! provider : le registre (`registry.rs`) et le snapshot `config.get`
//! (`rpc_setup.rs` côté serveur) itèrent cette table au lieu de redéclarer le
//! catalogue. Les providers `fake` et générique `acp` restent hors table,
//! gérés directement par le registre.

use std::sync::Arc;

use crate::acp::AcpProvider;
use crate::binary::ResolvedCommand;
use crate::codex::CodexProvider;
use crate::registry::ProviderConfig;
use crate::traits::Provider;

/// Descripteur d'un provider connu.
pub struct ProviderDescriptor {
    /// Identifiant de configuration (`[providers.<id>]`).
    pub id: &'static str,
    /// Libellé affiché dans le menu de configuration.
    pub label: &'static str,
    /// Description courte affichée dans le menu de configuration.
    pub description: &'static str,
    /// Arguments par défaut quand aucun `args` n'est configuré.
    pub default_args: &'static [&'static str],
    /// Résolution du binaire (explicite, `PATH`, candidats d'installation).
    pub resolve: fn(Option<&str>) -> Result<ResolvedCommand, String>,
    /// Construction du provider depuis sa configuration.
    pub build: fn(&ProviderDescriptor, &ProviderConfig) -> Arc<dyn Provider>,
}

fn build_codex(_descriptor: &ProviderDescriptor, config: &ProviderConfig) -> Arc<dyn Provider> {
    Arc::new(CodexProvider::from_config(config))
}

fn build_acp(descriptor: &ProviderDescriptor, config: &ProviderConfig) -> Arc<dyn Provider> {
    AcpProvider::from_descriptor(descriptor, config)
}

/// Providers connus, dans l'ordre d'affichage du menu de configuration.
pub static PROVIDER_DESCRIPTORS: &[ProviderDescriptor] = &[
    ProviderDescriptor {
        id: "codex",
        label: "Codex CLI",
        description: "Codex app-server",
        default_args: &["app-server"],
        resolve: crate::binary::resolve_codex_command,
        build: build_codex,
    },
    ProviderDescriptor {
        id: "opencode",
        label: "OpenCode",
        description: "OpenCode ACP (opencode acp)",
        default_args: &["acp"],
        resolve: crate::binary::resolve_opencode_command,
        build: build_acp,
    },
    ProviderDescriptor {
        id: "vibe",
        label: "Mistral Vibe",
        description: "Mistral Vibe ACP (vibe-acp)",
        default_args: &[],
        resolve: crate::binary::resolve_vibe_acp_command,
        build: build_acp,
    },
    ProviderDescriptor {
        id: "antigravity",
        label: "Google Antigravity",
        description: "Google Antigravity CLI (agy acp)",
        default_args: &["acp"],
        resolve: crate::binary::resolve_antigravity_command,
        build: build_acp,
    },
    ProviderDescriptor {
        id: "claude",
        label: "Claude CLI",
        description: "Claude Agent ACP (claude-agent-acp)",
        default_args: &[],
        resolve: crate::binary::resolve_claude_command,
        build: build_acp,
    },
    ProviderDescriptor {
        id: "deepseek",
        label: "DeepSeek Harness",
        description: "DeepSeek Harness ACP (dsh --profile acp)",
        default_args: &["--profile", "acp"],
        resolve: crate::binary::resolve_deepseek_command,
        build: build_acp,
    },
    ProviderDescriptor {
        id: "grok",
        label: "Grok Build",
        description: "Grok Build ACP (grok agent stdio)",
        default_args: &["agent", "stdio"],
        resolve: crate::binary::resolve_grok_command,
        build: build_acp,
    },
    ProviderDescriptor {
        id: "kimi",
        label: "Kimi Code",
        description: "Kimi Code CLI ACP (kimi acp)",
        default_args: &["acp"],
        resolve: crate::binary::resolve_kimi_command,
        build: build_acp,
    },
    ProviderDescriptor {
        id: "muse",
        label: "Muse Code",
        description: "Muse Code ACP (muse acp)",
        default_args: &["acp"],
        resolve: crate::binary::resolve_muse_command,
        build: build_acp,
    },
    ProviderDescriptor {
        id: "copilot",
        label: "GitHub Copilot",
        description: "GitHub Copilot CLI ACP (copilot --acp --stdio)",
        default_args: &["--acp", "--stdio"],
        resolve: crate::binary::resolve_copilot_command,
        build: build_acp,
    },
    ProviderDescriptor {
        id: "zcode",
        label: "Z.ai ZCode",
        description: "Z.ai ZCode ACP (zcode-acp-server)",
        default_args: &[],
        resolve: crate::binary::resolve_zcode_command,
        build: build_acp,
    },
];

/// Descripteur d'un provider connu par son identifiant, s'il existe.
pub fn provider_descriptor(id: &str) -> Option<&'static ProviderDescriptor> {
    PROVIDER_DESCRIPTORS
        .iter()
        .find(|descriptor| descriptor.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptors_match_expected_table_in_order() {
        let expected: &[(&str, &str, &str, &[&str])] = &[
            ("codex", "Codex CLI", "Codex app-server", &["app-server"]),
            (
                "opencode",
                "OpenCode",
                "OpenCode ACP (opencode acp)",
                &["acp"],
            ),
            ("vibe", "Mistral Vibe", "Mistral Vibe ACP (vibe-acp)", &[]),
            (
                "antigravity",
                "Google Antigravity",
                "Google Antigravity CLI (agy acp)",
                &["acp"],
            ),
            (
                "claude",
                "Claude CLI",
                "Claude Agent ACP (claude-agent-acp)",
                &[],
            ),
            (
                "deepseek",
                "DeepSeek Harness",
                "DeepSeek Harness ACP (dsh --profile acp)",
                &["--profile", "acp"],
            ),
            (
                "grok",
                "Grok Build",
                "Grok Build ACP (grok agent stdio)",
                &["agent", "stdio"],
            ),
            (
                "kimi",
                "Kimi Code",
                "Kimi Code CLI ACP (kimi acp)",
                &["acp"],
            ),
            ("muse", "Muse Code", "Muse Code ACP (muse acp)", &["acp"]),
            (
                "copilot",
                "GitHub Copilot",
                "GitHub Copilot CLI ACP (copilot --acp --stdio)",
                &["--acp", "--stdio"],
            ),
            (
                "zcode",
                "Z.ai ZCode",
                "Z.ai ZCode ACP (zcode-acp-server)",
                &[],
            ),
        ];
        assert_eq!(PROVIDER_DESCRIPTORS.len(), expected.len());
        for (descriptor, (id, label, description, default_args)) in
            PROVIDER_DESCRIPTORS.iter().zip(expected.iter())
        {
            assert_eq!(descriptor.id, *id);
            assert_eq!(descriptor.label, *label, "label de {id}");
            assert_eq!(descriptor.description, *description, "description de {id}");
            assert_eq!(
                descriptor.default_args, *default_args,
                "default_args de {id}"
            );
        }
    }

    #[test]
    fn provider_descriptor_lookup_finds_known_and_rejects_unknown() {
        let vibe = provider_descriptor("vibe").expect("descripteur vibe");
        assert_eq!(vibe.label, "Mistral Vibe");
        assert_eq!(provider_descriptor("codex").map(|d| d.id), Some("codex"));
        // `fake` et le générique `acp` restent hors table (gérés par le registre).
        assert!(provider_descriptor("fake").is_none());
        assert!(provider_descriptor("acp").is_none());
        assert!(provider_descriptor("inconnu").is_none());
    }

    #[test]
    fn descriptor_resolve_wiring_accepts_explicit_existing_file_for_all() {
        let dir = tempfile::TempDir::new().unwrap();
        let exe = dir.path().join("provider-stub");
        std::fs::write(&exe, b"stub").unwrap();
        let program = exe.to_string_lossy().into_owned();
        for descriptor in PROVIDER_DESCRIPTORS {
            let resolved = (descriptor.resolve)(Some(&program))
                .unwrap_or_else(|err| panic!("{}: {err}", descriptor.id));
            assert_eq!(resolved.source, "config", "{}", descriptor.id);
            assert_eq!(resolved.program, program, "{}", descriptor.id);
        }
    }

    #[test]
    fn descriptor_build_constructs_provider_with_descriptor_id() {
        let dir = tempfile::TempDir::new().unwrap();
        let exe = dir.path().join("provider-stub");
        std::fs::write(&exe, b"stub").unwrap();
        let config = ProviderConfig {
            enabled: Some(true),
            command: Some(exe.to_string_lossy().into_owned()),
            args: Vec::new(),
            scenario: None,
        };
        for descriptor in PROVIDER_DESCRIPTORS {
            let provider = (descriptor.build)(descriptor, &config);
            let info = provider.info();
            assert_eq!(info.id, descriptor.id);
            assert!(
                info.available,
                "{} indisponible: {:?}",
                info.id, info.detail
            );
        }
        // Provenance conservée pour les providers qui l'exposent
        // (antigravity/claude/… via `with_source`, codex via son cache).
        let antigravity = provider_descriptor("antigravity").expect("antigravity");
        assert_eq!(
            (antigravity.build)(antigravity, &config)
                .info()
                .detail
                .as_deref(),
            Some("source: config")
        );
        let codex = provider_descriptor("codex").expect("codex");
        assert_eq!(
            (codex.build)(codex, &config).info().detail.as_deref(),
            Some("source: config")
        );
        // Vibe ne renseigne pas la provenance (comportement historique).
        let vibe = provider_descriptor("vibe").expect("vibe");
        assert_eq!((vibe.build)(vibe, &config).info().detail, None);
    }
}
