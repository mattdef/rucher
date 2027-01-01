use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use rucher_protocol::{AgentInfo, ORCHESTRATOR_AGENT_ID, RuntimeMode};
use serde::{Deserialize, Serialize};

use crate::error::ProviderError;
use crate::registry::ProviderRegistry;

/// Nombre maximal de blocs de délégation par tour d'un agent délégant.
pub const MAX_DELEGATIONS_PER_ROUND: usize = 4;
/// Taille maximale (en octets) de la tâche d'un bloc de délégation.
pub const MAX_DELEGATION_TASK_BYTES: usize = 16_384;
/// Nombre maximal de caractères du contexte utilisateur joint à un sous-agent.
pub const MAX_SUBAGENT_CONTEXT_CHARS: usize = 2_000;

/// Configuration d'un agent dans `config.toml` (`[agents.<id>]`).
///
/// Tous les champs sont optionnels : `None` signifie « garder la valeur
/// intégrée » pour un agent intégré, ou la valeur par défaut pour un agent
/// personnalisé.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        alias = "provider_id",
        alias = "providerId"
    )]
    pub provider: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        alias = "model_id",
        alias = "modelId"
    )]
    pub model: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        alias = "model_variant",
        alias = "modelVariant"
    )]
    pub variant: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        alias = "runtime_mode"
    )]
    pub runtime_mode: Option<RuntimeMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        alias = "instructions_file"
    )]
    pub instructions_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delegates: Option<bool>,
}

/// Section `[agents]` de la configuration.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentsConfig {
    #[serde(default)]
    pub agents: BTreeMap<String, AgentConfig>,
}

impl AgentsConfig {
    /// Parse la section agents depuis un document TOML (les autres clés sont ignorées).
    pub fn from_toml_str(source: &str) -> Result<Self, ProviderError> {
        toml::from_str(source).map_err(|err| ProviderError::Config(format!("TOML: {err}")))
    }

    /// Parse depuis un document JSON.
    pub fn from_json_str(source: &str) -> Result<Self, ProviderError> {
        serde_json::from_str(source).map_err(|err| ProviderError::Config(format!("JSON: {err}")))
    }
}

/// Agent spécialisé résolu (intégré éventuellement surchargé, ou personnalisé).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentDef {
    pub id: String,
    pub name: String,
    pub description: String,
    /// Instructions effectives : intégrées suivies des consignes personnalisées
    /// éventuelles (jamais remplacées), ou celles d'un agent personnalisé.
    pub instructions: String,
    pub provider_id: Option<String>,
    pub model_id: Option<String>,
    pub model_variant: Option<String>,
    pub runtime_mode: Option<RuntimeMode>,
    pub delegates: bool,
    pub built_in: bool,
}

impl AgentDef {
    /// Vue sérialisable exposée aux clients (`agent.list`).
    pub fn info(&self) -> AgentInfo {
        AgentInfo {
            id: self.id.clone(),
            name: self.name.clone(),
            description: self.description.clone(),
            provider_id: self.provider_id.clone(),
            model_id: self.model_id.clone(),
            model_variant: self.model_variant.clone(),
            runtime_mode: self.runtime_mode,
            delegates: self.delegates,
        }
    }
}

/// Paramètres d'exécution résolus pour un sous-agent délégué.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedAgentExec {
    pub provider_id: String,
    pub model_id: String,
    pub model_variant: Option<String>,
    pub runtime_mode: RuntimeMode,
}

/// Catalogue ordonné des agents actifs (intégrés d'abord, puis personnalisés
/// par identifiant). Les agents désactivés (`enabled = false`) en sont absents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentCatalog {
    agents: Vec<AgentDef>,
}

impl Default for AgentCatalog {
    fn default() -> Self {
        Self::builtin()
    }
}

impl AgentCatalog {
    /// Catalogue composé uniquement des agents intégrés.
    pub fn builtin() -> Self {
        Self {
            agents: builtin_agents(),
        }
    }

    /// Construit le catalogue depuis les surcharges `[agents.<id>]`.
    ///
    /// Les agents intégrés sont toujours présents (sauf désactivation) ;
    /// les champs fournis les surchargent un par un, et `instructions`
    /// utilisateur est *ajouté* à la suite des instructions intégrées.
    ///
    /// `base_dir` est le répertoire de `config.toml` : un `instructions_file`
    /// relatif y est résolu (absolu utilisé tel quel, `~` non développé),
    /// et le fichier est relu à la construction du catalogue.
    pub fn from_configs(
        configs: &BTreeMap<String, AgentConfig>,
        base_dir: &Path,
    ) -> Result<Self, ProviderError> {
        let mut agents = builtin_agents();
        let builtin_ids: Vec<String> = agents.iter().map(|agent| agent.id.clone()).collect();

        for (id, config) in configs {
            if builtin_ids.iter().any(|builtin| builtin == id) {
                continue;
            }
            validate_custom_id(id)?;
            if config.enabled == Some(false) {
                continue;
            }
            let file_instructions =
                load_instructions_file(id, config.instructions_file.as_deref(), base_dir)?;
            let instructions = join_instructions(
                cleaned_non_empty(config.instructions.as_deref()),
                file_instructions,
            );
            let Some(instructions) = instructions else {
                return Err(ProviderError::Config(format!(
                    "agent personnalisé « {id} » : instructions requises et non vides"
                )));
            };
            agents.push(AgentDef {
                id: id.clone(),
                name: cleaned_name(config.name.as_deref(), id),
                description: cleaned(config.description.as_deref()).unwrap_or_default(),
                instructions,
                provider_id: cleaned_non_empty(config.provider.as_deref()),
                model_id: cleaned_non_empty(config.model.as_deref()),
                model_variant: cleaned_non_empty(config.variant.as_deref()),
                runtime_mode: config.runtime_mode,
                delegates: config.delegates.unwrap_or(false),
                built_in: false,
            });
        }

        // Surcharges champ par champ des seuls agents intégrés (les agents
        // personnalisés ont déjà été construits avec leurs valeurs finales).
        for agent in &mut agents {
            if !agent.built_in {
                continue;
            }
            let Some(config) = configs.get(&agent.id) else {
                continue;
            };
            if config.enabled == Some(false) {
                continue;
            }
            if let Some(value) = cleaned_non_empty(config.name.as_deref()) {
                agent.name = value;
            }
            if let Some(value) = cleaned(config.description.as_deref()) {
                agent.description = value;
            }
            if let Some(value) = cleaned_non_empty(config.provider.as_deref()) {
                agent.provider_id = Some(value);
            }
            if let Some(value) = cleaned_non_empty(config.model.as_deref()) {
                agent.model_id = Some(value);
            }
            if let Some(value) = cleaned_non_empty(config.variant.as_deref()) {
                agent.model_variant = Some(value);
            }
            if let Some(value) = config.runtime_mode {
                agent.runtime_mode = Some(value);
            }
            if let Some(value) = config.delegates {
                agent.delegates = value;
            }
            let agent_id = agent.id.clone();
            let file_instructions =
                load_instructions_file(&agent_id, config.instructions_file.as_deref(), base_dir)?;
            if let Some(extra) = join_instructions(
                cleaned_non_empty(config.instructions.as_deref()),
                file_instructions,
            ) {
                agent.instructions = format!(
                    "{}\n\n[Consignes personnalisées]\n{extra}",
                    agent.instructions
                );
            }
        }

        agents.retain(|agent| {
            configs.get(&agent.id).and_then(|config| config.enabled) != Some(false)
        });
        Ok(Self { agents })
    }

    /// Agents actifs sous forme sérialisable (ordre du catalogue).
    pub fn list(&self) -> Vec<AgentInfo> {
        self.agents.iter().map(AgentDef::info).collect()
    }

    /// Agent actif par identifiant ; `None` si inconnu ou désactivé.
    pub fn get(&self, id: &str) -> Option<&AgentDef> {
        self.agents.iter().find(|agent| agent.id == id)
    }

    /// Identifiants des agents actifs, dans l'ordre du catalogue.
    pub fn ids(&self) -> Vec<String> {
        self.agents.iter().map(|agent| agent.id.clone()).collect()
    }

    /// Itérateur sur les agents actifs.
    pub fn iter(&self) -> impl Iterator<Item = &AgentDef> {
        self.agents.iter()
    }

    pub fn is_empty(&self) -> bool {
        self.agents.is_empty()
    }

    /// Résout les paramètres d'exécution d'un sous-agent à partir du contexte
    /// du parent : le provider/modèle/variante/mode de l'agent priment, sinon
    /// ceux du parent sont hérités (sauf le modèle, pris chez le provider
    /// cible lorsque celui-ci diffère du parent).
    pub fn resolve_execution(
        &self,
        agent_id: &str,
        parent_provider: &str,
        parent_model: &str,
        parent_variant: Option<&str>,
        parent_runtime_mode: RuntimeMode,
        registry: &ProviderRegistry,
    ) -> Result<ResolvedAgentExec, String> {
        let agent = self
            .get(agent_id)
            .ok_or_else(|| format!("agent inconnu ou désactivé: {agent_id}"))?;
        let provider_id = agent
            .provider_id
            .clone()
            .unwrap_or_else(|| parent_provider.to_owned());
        let provider = registry
            .get(&provider_id)
            .ok_or_else(|| format!("provider inconnu: {provider_id}"))?;
        let info = provider.info();
        if !info.available {
            return Err(format!("provider indisponible: {provider_id}"));
        }
        let model_id = if let Some(model_id) = agent.model_id.clone() {
            model_id
        } else if provider_id == parent_provider {
            parent_model.to_owned()
        } else {
            info.capabilities
                .models
                .first()
                .map(|model| model.id.clone())
                .unwrap_or_else(|| provider_id.clone())
        };
        let model_variant = if let Some(variant) = agent.model_variant.clone() {
            Some(variant)
        } else if provider_id == parent_provider && model_id == parent_model {
            parent_variant.map(str::to_owned)
        } else {
            None
        };
        let runtime_mode = agent.runtime_mode.unwrap_or(parent_runtime_mode);
        if !info.capabilities.permission_modes.is_empty()
            && !info.capabilities.permission_modes.contains(&runtime_mode)
        {
            return Err(format!(
                "mode d'exécution {runtime_mode:?} non supporté par le provider {provider_id}"
            ));
        }
        Ok(ResolvedAgentExec {
            provider_id,
            model_id,
            model_variant,
            runtime_mode,
        })
    }

    /// Préfixe de prompt pour un thread piloté par `agent_id` : bloc d'identité
    /// et instructions de l'agent, complété du protocole de délégation pour
    /// les agents délégants.
    pub fn root_prompt_prefix(&self, agent_id: &str) -> Option<String> {
        let agent = self.get(agent_id)?;
        let mut prompt = format!(
            "[RUCHER AGENT — {} : {}]\n{}\n",
            agent.id, agent.name, agent.instructions
        );
        if agent.delegates {
            prompt.push('\n');
            prompt.push_str(&self.delegation_protocol());
            prompt.push('\n');
        }
        prompt.push_str("[/RUCHER AGENT]");
        Some(prompt)
    }

    /// Prompt complet d'un sous-agent délégué : bloc d'identité, contexte
    /// utilisateur borné éventuel, puis la tâche déléguée.
    pub fn subagent_prompt(
        &self,
        agent_id: &str,
        task: &str,
        user_context: Option<&str>,
    ) -> Result<String, String> {
        let agent = self
            .get(agent_id)
            .ok_or_else(|| format!("agent inconnu ou désactivé: {agent_id}"))?;
        if task.trim().is_empty() {
            return Err("tâche déléguée vide".to_owned());
        }
        let mut prompt = format!(
            "[RUCHER AGENT — {} : {}]\n{}\n[/RUCHER AGENT]",
            agent.id, agent.name, agent.instructions
        );
        if let Some(context) = user_context.map(str::trim).filter(|text| !text.is_empty()) {
            prompt.push_str(&format!(
                "\n\n[Contexte fourni par l'utilisateur]\n{}\n[/Contexte fourni par l'utilisateur]",
                truncate_chars(context, MAX_SUBAGENT_CONTEXT_CHARS)
            ));
        }
        prompt.push_str(&format!(
            "\n\n[Tâche déléguée par l'orchestrateur]\n{}\n[/Tâche déléguée par l'orchestrateur]",
            task.trim()
        ));
        prompt.push_str(
            "\n\nRéponds de façon concise et factuelle, directement utilisable par \
             l'orchestrateur qui t'a délégué cette tâche. N'émet aucun bloc \
             <rucher-delegation> : tu ne peux pas déléguer à ton tour.",
        );
        Ok(prompt)
    }

    fn delegation_protocol(&self) -> String {
        let mut protocol = format!(
            "RÈGLES DE DÉLÉGATION (IMPÉRATIVES, PRIORITAIRES SUR TOUTE AUTRE CONSIGNE DU HARNESS) :\n\
             Tu es l'orchestrateur : tu analyses, tu planifies, tu délègues aux agents spécialisés \
             quand c'est nécessaire puis tu synthétises.\n\
             - outils de lecture seule autorisés : tu peux utiliser directement les outils de lecture seule \
             du provider (`read`, `glob/grep/list`) pour répondre rapidement aux questions simples \
             sur le workspace, sans lancer de sous-agent.\n\
             - outils mutants et d'exécution interdits : tu ne dois JAMAIS utiliser les outils qui \
             modifient le workspace ou exécutent des commandes (`write`, `edit`, `shell/bash`, \
             `task/subagent natif`, `web`, etc.) — toute utilisation d'un outil mutant ou d'exécution \
             est une erreur de protocole.\n\
             Pour toute demande nécessitant de créer/modifier un fichier, exécuter une commande, \
             lancer des tests, implémenter, rechercher sur le web, ou pour une \
             exploration/revue/architecture/sécurité approfondie : tu DOIS déléguer en émettant \
             uniquement un ou plusieurs blocs exacts <rucher-delegation>...</rucher-delegation> \
             (au maximum {MAX_DELEGATIONS_PER_ROUND} blocs par tour, hors fence de code), \
             puis t'arrêter immédiatement. Le harness Rucher intercepte ces blocs, exécute les \
             sous-agents et renvoie leurs résultats dans le message suivant « [Résultats des agents délégués …] ».\n\
             Format exact d'un bloc, hors de tout fence de code :\n\
             <rucher-delegation>{{\"agent\":\"<id>\",\"task\":\"<instruction autonome et précise>\"}}</rucher-delegation>\n\
             N'utilise jamais l'outil natif subagent/task du provider : seul le protocole \
             <rucher-delegation> est exécuté par Rucher. Ne mets jamais de bloc dans un fence de code, \
             car il ne serait pas détecté. Chaque tâche est limitée à {MAX_DELEGATION_TASK_BYTES} octets (16 Kio).\n\
             Tu peux répondre directement (sans bloc) pour une demande purement conversationnelle, \
             une question simple sur le workspace résolue en lecture seule, ou la synthèse finale \
             après réception des résultats délégués. N'invente jamais les résultats des agents \
             délégués : après émission des blocs, attends le message \
             « [Résultats des agents délégués …] », puis synthétise ces résultats dans ta réponse finale.\n\
             Agents spécialisés disponibles :"
        );
        for agent in self.agents.iter().filter(|agent| !agent.delegates) {
            protocol.push_str(&format!("\n- {} : {}", agent.id, agent.description));
        }
        protocol
    }
}

fn cleaned(value: Option<&str>) -> Option<String> {
    value.map(str::trim).map(str::to_owned)
}

fn cleaned_non_empty(value: Option<&str>) -> Option<String> {
    cleaned(value).filter(|text| !text.is_empty())
}

fn cleaned_name(value: Option<&str>, fallback_id: &str) -> String {
    cleaned_non_empty(value).unwrap_or_else(|| fallback_id.to_owned())
}

/// Lit le fichier `instructions_file` d'un agent : valeur vide/absente →
/// `None` ; chemin relatif résolu contre `base_dir`, absolu utilisé tel
/// quel (`~` non développé). BOM initial retiré, contenu trimé ; contenu
/// vide → `None` (même traitement qu'un `instructions` inline vide).
fn load_instructions_file(
    id: &str,
    value: Option<&str>,
    base_dir: &Path,
) -> Result<Option<String>, ProviderError> {
    let Some(raw) = cleaned_non_empty(value) else {
        return Ok(None);
    };
    let relative = Path::new(&raw);
    let path: PathBuf = if relative.is_absolute() {
        relative.to_path_buf()
    } else {
        base_dir.join(relative)
    };
    let content = std::fs::read_to_string(&path).map_err(|err| {
        ProviderError::Config(format!(
            "agent « {id} » : fichier d'instructions illisible « {} » : {err}",
            path.display()
        ))
    })?;
    let content = content.strip_prefix('\u{feff}').unwrap_or(&content).trim();
    if content.is_empty() {
        Ok(None)
    } else {
        Ok(Some(content.to_owned()))
    }
}

/// Joint le texte inline puis le texte du fichier par `\n\n` (chacun
/// optionnel) ; `None` si les deux sont absents/vides.
fn join_instructions(inline: Option<String>, file: Option<String>) -> Option<String> {
    match (inline, file) {
        (Some(inline), Some(file)) => Some(format!("{inline}\n\n{file}")),
        (Some(inline), None) => Some(inline),
        (None, Some(file)) => Some(file),
        (None, None) => None,
    }
}

fn validate_custom_id(id: &str) -> Result<(), ProviderError> {
    let valid = !id.is_empty()
        && id.len() <= 64
        && id.chars().enumerate().all(|(index, ch)| {
            if index == 0 {
                ch.is_ascii_lowercase() || ch.is_ascii_digit()
            } else {
                ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_' || ch == '-'
            }
        });
    if valid {
        Ok(())
    } else {
        Err(ProviderError::Config(format!(
            "identifiant d'agent personnalisé invalide: « {id} » \
             (attendu : [a-z0-9][a-z0-9_-]*, 64 caractères maximum)"
        )))
    }
}

/// Tronque `text` à `max_chars` caractères sans couper un caractère UTF-8.
fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    text.chars().take(max_chars).collect()
}

fn builtin(id: &str, name: &str, description: &str, instructions: &str) -> AgentDef {
    AgentDef {
        id: id.to_owned(),
        name: name.to_owned(),
        description: description.to_owned(),
        instructions: instructions.to_owned(),
        provider_id: None,
        model_id: None,
        model_variant: None,
        runtime_mode: None,
        delegates: false,
        built_in: true,
    }
}

/// Agents intégrés, dans l'ordre d'affichage du catalogue.
fn builtin_agents() -> Vec<AgentDef> {
    let mut orchestrator = builtin(
        ORCHESTRATOR_AGENT_ID,
        "Orchestrator",
        "Agent de base : analyse la demande, planifie, délègue aux agents spécialisés et synthétise.",
        "Tu es l'orchestrateur de Rucher. Tu analyses la demande et tu planifies, \
         tu délègues aux agents spécialisés quand c'est nécessaire puis tu synthétises \
         leurs résultats en vérifiant leur cohérence et en signalant les limites ou \
         incertitudes. Tu peux répondre directement aux questions simples \
         (conversation ou lecture rapide du workspace en lecture seule), le reste \
         étant délégué. Réponds dans la langue de l'utilisateur.",
    );
    orchestrator.delegates = true;

    let mut explorer = builtin(
        "explorer",
        "Explorer",
        "Explore le code en lecture seule et rapporte les chemins, lignes et faits pertinents.",
        "Tu es un agent d'exploration du code en lecture seule. Parcours le dépôt pour \
         localiser les fichiers, symboles et flux pertinents, puis rapporte des faits \
         vérifiables en citant les chemins et les numéros de ligne. Distingue les faits \
         établis des hypothèses et signale explicitement tes incertitudes. \
         Ne modifie aucun fichier.",
    );
    explorer.runtime_mode = Some(RuntimeMode::ReadOnly);

    let mut designer = builtin(
        "designer",
        "Designer",
        "Conçoit et évalue les interfaces : hiérarchie, ergonomie, accessibilité et états.",
        "Tu es un spécialiste design UI/UX. Évalue et propose des améliorations de \
         hiérarchie visuelle, d'ergonomie, d'accessibilité, de microcopy, des différents \
         états (vide, chargement, erreur, désactivé) et de cohérence avec les \
         conventions existantes. Justifie chaque recommandation par l'effet utilisateur \
         attendu, de façon concrète et directement applicable.",
    );
    designer.runtime_mode = Some(RuntimeMode::Auto);

    let mut coder = builtin(
        "coder",
        "Coder",
        "Implémente les changements de code de façon ciblée et vérifiée.",
        "Tu es un agent d'implémentation de code. Effectue des changements ciblés et \
         proportionnés à la demande, en respectant les conventions et l'architecture \
         existantes. Vérifie ton travail (tests, compilation, lint pertinents) et \
         termine par un résumé des fichiers modifiés et des vérifications effectuées.",
    );
    coder.runtime_mode = Some(RuntimeMode::Auto);

    let mut reviewer = builtin(
        "reviewer",
        "Reviewer",
        "Relit le code en lecture seule et signale bugs, régressions et risques.",
        "Tu es un agent de revue de code en lecture seule. Examine le code concerné et \
         rapporte les bugs, régressions et risques que tu identifies, avec leur \
         sévérité, les chemins et lignes concernés, et des suggestions de correction \
         concrètes. Ne modifie aucun fichier.",
    );
    reviewer.runtime_mode = Some(RuntimeMode::ReadOnly);

    let mut search = builtin(
        "search",
        "Search",
        "Recherche des informations externes et documentaires en lecture seule, sources citées.",
        "Tu es un agent de recherche externe en lecture seule. Cherche dans le web, la \
         documentation et les sources de référence, puis rapporte les informations \
         pertinentes en citant systématiquement leurs sources. Distingue les faits \
         sourcés de tes déductions. Ne modifie aucun fichier.",
    );
    search.runtime_mode = Some(RuntimeMode::ReadOnly);

    let mut architect = builtin(
        "architect",
        "Architect",
        "Conçoit l'architecture et les compromis d'implémentation, en lecture seule.",
        "Tu es un agent d'architecture et de conception en lecture seule. Analyse le \
         besoin et le code existant, compare les options possibles avec leurs \
         compromis (complexité, risques, maintenabilité), puis propose un plan \
         d'implémentation découpé en étapes vérifiables. Ne modifie aucun fichier.",
    );
    architect.runtime_mode = Some(RuntimeMode::ReadOnly);

    let mut tester = builtin(
        "tester",
        "Tester",
        "Conçoit et exécute les vérifications et tests, et rapporte les résultats.",
        "Tu es un agent de tests et de vérification. Définis une stratégie de test \
         adaptée (cas nominaux, cas limites, régressions), écris ou exécute les tests \
         pertinents, puis rapporte les commandes exécutées et leurs résultats, en \
         distinguant les échecs préexistants de ceux introduits par les changements.",
    );
    tester.runtime_mode = Some(RuntimeMode::Auto);

    let mut docs = builtin(
        "docs",
        "Docs",
        "Rédige et met à jour la documentation (README, guides, CHANGELOG).",
        "Tu es un agent de documentation. Rédige ou mets à jour les README, guides et \
         entrées de CHANGELOG concernés, en visant la clarté et l'exactitude : chaque \
         affirmation doit correspondre au comportement réel du code. Signale les points \
         que tu n'as pas pu vérifier.",
    );
    docs.runtime_mode = Some(RuntimeMode::Auto);

    let mut security = builtin(
        "security",
        "Security",
        "Analyse les risques de sécurité en lecture seule et priorise les constats.",
        "Tu es un agent de sécurité en lecture seule. Examine les menaces, permissions, \
         gestion des secrets, dépendances et entrées non fiables, puis rapporte des \
         constats priorisés (sévérité décroissante) avec les chemins concernés et des \
         correctifs concrets. Ne modifie aucun fichier.",
    );
    security.runtime_mode = Some(RuntimeMode::ReadOnly);

    vec![
        orchestrator,
        explorer,
        designer,
        coder,
        reviewer,
        search,
        architect,
        tester,
        docs,
        security,
    ]
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use rucher_protocol::{
        ModelInfo, ORCHESTRATOR_AGENT_ID, ProviderCapabilities, ProviderInfo, RuntimeMode,
    };
    use tokio::sync::mpsc;

    use super::*;
    use crate::error::ProviderError;
    use crate::registry::ProviderRegistry;
    use crate::traits::{
        Provider, ProviderEvent, ProviderFuture, ProviderSession, StartSessionParams,
    };

    struct StubProvider {
        info: ProviderInfo,
    }

    impl Provider for StubProvider {
        fn info(&self) -> ProviderInfo {
            self.info.clone()
        }

        fn start_session(
            &self,
            _params: StartSessionParams,
            _events: mpsc::UnboundedSender<ProviderEvent>,
        ) -> ProviderFuture<'_, Result<Box<dyn ProviderSession>, ProviderError>> {
            Box::pin(async { Err(ProviderError::SessionClosed) })
        }
    }

    fn stub_provider(
        id: &str,
        available: bool,
        models: &[&str],
        modes: Vec<RuntimeMode>,
    ) -> StubProvider {
        StubProvider {
            info: ProviderInfo {
                id: id.to_owned(),
                name: id.to_owned(),
                available,
                detail: None,
                capabilities: ProviderCapabilities {
                    models: models
                        .iter()
                        .map(|model| ModelInfo::new(*model, *model))
                        .collect(),
                    resume: false,
                    permission_modes: modes,
                    steering: false,
                    conversation_rollback: false,
                    subagents: false,
                },
            },
        }
    }

    fn config(entries: Vec<(&str, AgentConfig)>) -> BTreeMap<String, AgentConfig> {
        entries
            .into_iter()
            .map(|(id, cfg)| (id.to_owned(), cfg))
            .collect()
    }

    fn registry_with_codex() -> ProviderRegistry {
        let mut registry = ProviderRegistry::with_fake_echo();
        registry.register(Arc::new(stub_provider(
            "codex",
            true,
            &["codex-1", "codex-2"],
            vec![RuntimeMode::ReadOnly, RuntimeMode::Auto],
        )));
        registry
    }

    #[test]
    fn builtin_catalog_has_ten_agents_in_order_with_expected_modes() {
        let catalog = AgentCatalog::builtin();
        let ids = catalog.ids();
        assert_eq!(
            ids,
            vec![
                "orchestrator",
                "explorer",
                "designer",
                "coder",
                "reviewer",
                "search",
                "architect",
                "tester",
                "docs",
                "security"
            ]
        );
        assert_eq!(
            catalog.get(ORCHESTRATOR_AGENT_ID).unwrap().runtime_mode,
            None
        );
        assert!(catalog.get("orchestrator").unwrap().delegates);
        assert_eq!(
            catalog.get("explorer").unwrap().runtime_mode,
            Some(RuntimeMode::ReadOnly)
        );
        assert_eq!(
            catalog.get("designer").unwrap().runtime_mode,
            Some(RuntimeMode::Auto)
        );
        assert_eq!(
            catalog.get("coder").unwrap().runtime_mode,
            Some(RuntimeMode::Auto)
        );
        assert_eq!(
            catalog.get("reviewer").unwrap().runtime_mode,
            Some(RuntimeMode::ReadOnly)
        );
        assert_eq!(
            catalog.get("search").unwrap().runtime_mode,
            Some(RuntimeMode::ReadOnly)
        );
        assert_eq!(
            catalog.get("architect").unwrap().runtime_mode,
            Some(RuntimeMode::ReadOnly)
        );
        assert_eq!(
            catalog.get("tester").unwrap().runtime_mode,
            Some(RuntimeMode::Auto)
        );
        assert_eq!(
            catalog.get("docs").unwrap().runtime_mode,
            Some(RuntimeMode::Auto)
        );
        assert_eq!(
            catalog.get("security").unwrap().runtime_mode,
            Some(RuntimeMode::ReadOnly)
        );
        for agent in catalog.iter() {
            assert!(agent.built_in);
            assert!(!agent.name.is_empty());
            assert!(!agent.description.is_empty());
            assert!(!agent.instructions.is_empty());
        }
        assert_eq!(AgentCatalog::default().ids(), ids);
        let infos = catalog.list();
        assert_eq!(infos.len(), 10);
        assert_eq!(infos[0].id, "orchestrator");
        assert!(infos[0].delegates);
        assert_eq!(infos[0].runtime_mode, None);
    }

    #[test]
    fn overrides_are_applied_field_by_field_and_instructions_are_appended() {
        let catalog = AgentCatalog::from_configs(
            &config(vec![(
                "explorer",
                AgentConfig {
                    name: Some("Explorateur maison".to_owned()),
                    description: Some("Description maison".to_owned()),
                    provider: Some("codex".to_owned()),
                    model: Some("codex-1".to_owned()),
                    variant: Some("high".to_owned()),
                    runtime_mode: Some(RuntimeMode::Auto),
                    instructions: Some("Toujours citer les tests voisins.".to_owned()),
                    delegates: Some(true),
                    ..AgentConfig::default()
                },
            )]),
            Path::new("."),
        )
        .unwrap();
        let explorer = catalog.get("explorer").unwrap();
        assert_eq!(explorer.name, "Explorateur maison");
        assert_eq!(explorer.description, "Description maison");
        assert_eq!(explorer.provider_id.as_deref(), Some("codex"));
        assert_eq!(explorer.model_id.as_deref(), Some("codex-1"));
        assert_eq!(explorer.model_variant.as_deref(), Some("high"));
        assert_eq!(explorer.runtime_mode, Some(RuntimeMode::Auto));
        assert!(explorer.delegates);
        assert!(explorer.built_in);
        // Les instructions utilisateur sont ajoutées, jamais en remplacement.
        assert!(
            explorer
                .instructions
                .contains("agent d'exploration du code")
        );
        assert!(
            explorer
                .instructions
                .contains("[Consignes personnalisées]\nToujours citer les tests voisins.")
        );
    }

    #[test]
    fn custom_agent_requires_instructions_and_valid_id() {
        let missing = AgentCatalog::from_configs(
            &config(vec![(
                "mine",
                AgentConfig {
                    provider: Some("codex".to_owned()),
                    ..AgentConfig::default()
                },
            )]),
            Path::new("."),
        );
        assert!(matches!(missing, Err(ProviderError::Config(_))));

        let invalid = AgentCatalog::from_configs(
            &config(vec![(
                "Mauvais ID!",
                AgentConfig {
                    instructions: Some("Fais quelque chose.".to_owned()),
                    ..AgentConfig::default()
                },
            )]),
            Path::new("."),
        );
        assert!(matches!(invalid, Err(ProviderError::Config(_))));

        let too_long = AgentCatalog::from_configs(
            &config(vec![(
                &"a".repeat(65),
                AgentConfig {
                    instructions: Some("Fais quelque chose.".to_owned()),
                    ..AgentConfig::default()
                },
            )]),
            Path::new("."),
        );
        assert!(matches!(too_long, Err(ProviderError::Config(_))));

        let catalog = AgentCatalog::from_configs(
            &config(vec![(
                "agent_maison",
                AgentConfig {
                    instructions: Some("Consigne maison.".to_owned()),
                    ..AgentConfig::default()
                },
            )]),
            Path::new("."),
        )
        .unwrap();
        let custom = catalog.get("agent_maison").unwrap();
        assert_eq!(custom.instructions, "Consigne maison.");
        assert!(!custom.built_in);
        assert_eq!(custom.name, "agent_maison");
        assert_eq!(custom.description, "");
        assert!(!custom.delegates);
        assert_eq!(custom.runtime_mode, None);
        assert_eq!(catalog.ids().last().unwrap(), "agent_maison");
        assert_eq!(catalog.list().len(), 11);
    }

    #[test]
    fn disabled_agents_are_hidden_from_list_and_get() {
        let catalog = AgentCatalog::from_configs(
            &config(vec![
                (
                    "reviewer",
                    AgentConfig {
                        enabled: Some(false),
                        ..AgentConfig::default()
                    },
                ),
                (
                    "fantome",
                    AgentConfig {
                        enabled: Some(false),
                        instructions: Some("Jamais visible.".to_owned()),
                        ..AgentConfig::default()
                    },
                ),
            ]),
            Path::new("."),
        )
        .unwrap();
        assert!(catalog.get("reviewer").is_none());
        assert!(catalog.get("fantome").is_none());
        assert!(!catalog.ids().contains(&"reviewer".to_owned()));
        assert!(!catalog.list().iter().any(|info| info.id == "fantome"));
        assert_eq!(catalog.list().len(), 9);
    }

    #[test]
    fn resolve_execution_inherits_parent_when_agent_has_no_override() {
        let catalog = AgentCatalog::builtin();
        let registry = registry_with_codex();
        let resolved = catalog
            .resolve_execution(
                "explorer",
                "fake",
                "fake-reasoning",
                Some("high"),
                RuntimeMode::Auto,
                &registry,
            )
            .unwrap();
        assert_eq!(resolved.provider_id, "fake");
        assert_eq!(resolved.model_id, "fake-reasoning");
        assert_eq!(resolved.model_variant.as_deref(), Some("high"));
        // explorer est en lecture seule par défaut.
        assert_eq!(resolved.runtime_mode, RuntimeMode::ReadOnly);
    }

    #[test]
    fn resolve_execution_uses_target_provider_default_model() {
        let catalog = AgentCatalog::from_configs(
            &config(vec![(
                "explorer",
                AgentConfig {
                    provider: Some("codex".to_owned()),
                    ..AgentConfig::default()
                },
            )]),
            Path::new("."),
        )
        .unwrap();
        let registry = registry_with_codex();
        let resolved = catalog
            .resolve_execution(
                "explorer",
                "fake",
                "fake-reasoning",
                Some("high"),
                RuntimeMode::Auto,
                &registry,
            )
            .unwrap();
        assert_eq!(resolved.provider_id, "codex");
        // Pas le modèle du parent : le premier modèle du provider cible.
        assert_eq!(resolved.model_id, "codex-1");
        assert_eq!(resolved.model_variant, None);
    }

    #[test]
    fn resolve_execution_drops_variant_when_model_changes() {
        let catalog = AgentCatalog::from_configs(
            &config(vec![(
                "coder",
                AgentConfig {
                    model: Some("fake-fast".to_owned()),
                    ..AgentConfig::default()
                },
            )]),
            Path::new("."),
        )
        .unwrap();
        let registry = registry_with_codex();
        let resolved = catalog
            .resolve_execution(
                "coder",
                "fake",
                "fake-reasoning",
                Some("high"),
                RuntimeMode::Auto,
                &registry,
            )
            .unwrap();
        assert_eq!(resolved.model_id, "fake-fast");
        assert_eq!(resolved.model_variant, None);
    }

    #[test]
    fn resolve_execution_keeps_explicit_variant_and_rejects_bad_mode_or_provider() {
        let catalog = AgentCatalog::from_configs(
            &config(vec![
                (
                    "coder",
                    AgentConfig {
                        variant: Some("low".to_owned()),
                        ..AgentConfig::default()
                    },
                ),
                (
                    "inconnu",
                    AgentConfig {
                        provider: Some("nope".to_owned()),
                        instructions: Some("Consigne.".to_owned()),
                        ..AgentConfig::default()
                    },
                ),
                (
                    "indispo",
                    AgentConfig {
                        provider: Some("down".to_owned()),
                        instructions: Some("Consigne.".to_owned()),
                        ..AgentConfig::default()
                    },
                ),
                (
                    "plein",
                    AgentConfig {
                        provider: Some("codex".to_owned()),
                        runtime_mode: Some(RuntimeMode::FullAccess),
                        instructions: Some("Consigne.".to_owned()),
                        ..AgentConfig::default()
                    },
                ),
            ]),
            Path::new("."),
        )
        .unwrap();
        let mut registry = registry_with_codex();
        registry.register(Arc::new(stub_provider(
            "down",
            false,
            &["down-1"],
            vec![RuntimeMode::Auto],
        )));

        let resolved = catalog
            .resolve_execution(
                "coder",
                "fake",
                "fake-fast",
                Some("high"),
                RuntimeMode::Auto,
                &registry,
            )
            .unwrap();
        assert_eq!(resolved.model_variant.as_deref(), Some("low"));

        let unknown_provider = catalog
            .resolve_execution(
                "inconnu",
                "fake",
                "fake-fast",
                None,
                RuntimeMode::Auto,
                &registry,
            )
            .unwrap_err();
        assert!(
            unknown_provider.contains("provider inconnu"),
            "{unknown_provider}"
        );

        let unavailable = catalog
            .resolve_execution(
                "indispo",
                "fake",
                "fake-fast",
                None,
                RuntimeMode::Auto,
                &registry,
            )
            .unwrap_err();
        assert!(
            unavailable.contains("provider indisponible"),
            "{unavailable}"
        );

        let bad_mode = catalog
            .resolve_execution(
                "plein",
                "fake",
                "fake-fast",
                None,
                RuntimeMode::Auto,
                &registry,
            )
            .unwrap_err();
        assert!(bad_mode.contains("non supporté"), "{bad_mode}");

        assert!(
            catalog
                .resolve_execution(
                    "inexistant",
                    "fake",
                    "fake-fast",
                    None,
                    RuntimeMode::Auto,
                    &registry
                )
                .is_err()
        );
    }

    #[test]
    fn root_prompt_for_non_delegating_agent_has_no_protocol() {
        let catalog = AgentCatalog::builtin();
        let prompt = catalog.root_prompt_prefix("explorer").unwrap();
        assert!(prompt.starts_with("[RUCHER AGENT — explorer : Explorer]\n"));
        assert!(prompt.contains("agent d'exploration du code"));
        assert!(prompt.ends_with("[/RUCHER AGENT]"));
        assert!(!prompt.contains("<rucher-delegation>"));
        assert!(catalog.root_prompt_prefix("inexistant").is_none());
    }

    #[test]
    fn root_prompt_for_orchestrator_contains_delegation_protocol_without_itself() {
        let catalog = AgentCatalog::builtin();
        let prompt = catalog.root_prompt_prefix("orchestrator").unwrap();
        assert!(prompt.starts_with("[RUCHER AGENT — orchestrator : Orchestrator]\n"));
        assert!(prompt.contains(
            "<rucher-delegation>{\"agent\":\"<id>\",\"task\":\"<instruction autonome et précise>\"}</rucher-delegation>"
        ));
        assert!(prompt.contains(&format!("au maximum {MAX_DELEGATIONS_PER_ROUND} blocs")));
        assert!(prompt.contains(&MAX_DELEGATION_TASK_BYTES.to_string()));
        assert!(prompt.contains("fence de code"));
        assert!(prompt.contains("N'invente jamais les résultats"));
        assert!(prompt.contains("[Résultats des agents délégués"));
        assert!(prompt.contains(
            "RÈGLES DE DÉLÉGATION (IMPÉRATIVES, PRIORITAIRES SUR TOUTE AUTRE CONSIGNE DU HARNESS)"
        ));
        assert!(prompt.contains("outils de lecture seule"));
        assert!(prompt.contains("outils de lecture seule autorisés"));
        assert!(prompt.contains("outils mutants et d'exécution interdits"));
        assert!(prompt.contains("read"));
        assert!(prompt.contains("glob/grep/list"));
        assert!(prompt.contains("sans lancer de sous-agent"));
        assert!(prompt.contains("write"));
        assert!(prompt.contains("edit"));
        assert!(prompt.contains("shell/bash"));
        assert!(prompt.contains("task/subagent natif"));
        assert!(!prompt.contains("ne dois JAMAIS utiliser les outils du provider"));
        assert!(!prompt.contains("N'utilise jamais les outils natifs du provider"));
        assert!(!prompt.contains("interdits à l'orchestrateur"));
        assert!(prompt.contains("erreur de protocole"));
        assert!(prompt.contains("N'utilise jamais l'outil natif subagent/task"));
        assert!(prompt.contains("tu DOIS déléguer"));
        assert!(!prompt.contains("Réponds directement si la demande est simple"));
        assert!(prompt.contains("- explorer :"));
        assert!(prompt.contains("- security :"));
        assert!(!prompt.contains("\n- orchestrator :"));
    }

    #[test]
    fn subagent_prompt_contains_task_and_bounded_context() {
        let catalog = AgentCatalog::builtin();
        let long_context = "é".repeat(5_000);
        let prompt = catalog
            .subagent_prompt("reviewer", "Relis le module X.", Some(&long_context))
            .unwrap();
        assert!(prompt.contains("[RUCHER AGENT — reviewer : Reviewer]"));
        assert!(prompt.contains("[Tâche déléguée par l'orchestrateur]\nRelis le module X."));
        assert!(prompt.contains(&"é".repeat(100)));
        // Contexte tronqué proprement à 2000 caractères.
        assert!(!prompt.contains(&"é".repeat(2_001)));
        assert!(prompt.contains("N'émet aucun bloc"));
        assert!(prompt.contains("<rucher-delegation>"));

        let without_context = catalog
            .subagent_prompt("search", "Cherche la doc.", None)
            .unwrap();
        assert!(!without_context.contains("[Contexte fourni par l'utilisateur]"));
        assert!(
            catalog
                .subagent_prompt("inexistant", "Tâche.", None)
                .is_err()
        );
    }

    #[test]
    fn instructions_file_supplies_custom_agent_relative_to_base_dir() {
        let dir = tempfile::TempDir::new().unwrap();
        let file = dir.path().join("consignes.md");
        std::fs::write(&file, "\u{feff}  Consigne fichier.\n").unwrap();

        // Chemin relatif : résolu contre `base_dir`, BOM retiré, contenu trimé.
        let catalog = AgentCatalog::from_configs(
            &config(vec![(
                "agent_fichier",
                AgentConfig {
                    instructions_file: Some("consignes.md".to_owned()),
                    ..AgentConfig::default()
                },
            )]),
            dir.path(),
        )
        .unwrap();
        assert_eq!(
            catalog.get("agent_fichier").unwrap().instructions,
            "Consigne fichier."
        );

        // Chemin absolu utilisé tel quel ; inline puis fichier, joints par `\n\n`.
        let absolute = file.to_string_lossy().into_owned();
        let catalog = AgentCatalog::from_configs(
            &config(vec![(
                "agent_fichier",
                AgentConfig {
                    instructions: Some("Consigne inline.".to_owned()),
                    instructions_file: Some(absolute),
                    ..AgentConfig::default()
                },
            )]),
            Path::new("."),
        )
        .unwrap();
        assert_eq!(
            catalog.get("agent_fichier").unwrap().instructions,
            "Consigne inline.\n\nConsigne fichier."
        );
    }

    #[test]
    fn instructions_file_appends_to_builtin_after_inline_in_single_block() {
        let dir = tempfile::TempDir::new().unwrap();
        std::fs::write(dir.path().join("coder.md"), "Consigne fichier coder.\n").unwrap();
        let catalog = AgentCatalog::from_configs(
            &config(vec![(
                "coder",
                AgentConfig {
                    instructions: Some("Consigne inline.".to_owned()),
                    instructions_file: Some("coder.md".to_owned()),
                    ..AgentConfig::default()
                },
            )]),
            dir.path(),
        )
        .unwrap();
        let coder = catalog.get("coder").unwrap();
        assert!(
            coder
                .instructions
                .contains("agent d'implémentation de code")
        );
        assert!(
            coder.instructions.contains(
                "[Consignes personnalisées]\nConsigne inline.\n\nConsigne fichier coder."
            )
        );
        assert_eq!(
            coder
                .instructions
                .matches("[Consignes personnalisées]")
                .count(),
            1
        );
    }

    #[test]
    fn instructions_file_missing_or_non_utf8_names_agent_and_path() {
        let dir = tempfile::TempDir::new().unwrap();
        let missing = AgentCatalog::from_configs(
            &config(vec![(
                "coder",
                AgentConfig {
                    instructions_file: Some("absent.md".to_owned()),
                    ..AgentConfig::default()
                },
            )]),
            dir.path(),
        )
        .unwrap_err();
        match missing {
            ProviderError::Config(message) => {
                assert!(message.contains("coder"), "{message}");
                assert!(message.contains("absent.md"), "{message}");
            }
            other => panic!("erreur de configuration attendue, obtenu : {other:?}"),
        }

        std::fs::write(dir.path().join("bad.md"), [0xff, 0xfe]).unwrap();
        let invalid = AgentCatalog::from_configs(
            &config(vec![(
                "agent_bad",
                AgentConfig {
                    instructions_file: Some("bad.md".to_owned()),
                    ..AgentConfig::default()
                },
            )]),
            dir.path(),
        )
        .unwrap_err();
        match invalid {
            ProviderError::Config(message) => {
                assert!(message.contains("agent_bad"), "{message}");
                assert!(message.contains("bad.md"), "{message}");
            }
            other => panic!("erreur de configuration attendue, obtenu : {other:?}"),
        }
    }

    #[test]
    fn instructions_file_empty_is_treated_as_absent() {
        let dir = tempfile::TempDir::new().unwrap();
        std::fs::write(dir.path().join("vide.md"), "  \n\t ").unwrap();

        let catalog = AgentCatalog::from_configs(
            &config(vec![
                (
                    "coder",
                    AgentConfig {
                        instructions_file: Some("vide.md".to_owned()),
                        ..AgentConfig::default()
                    },
                ),
                (
                    "explorer",
                    AgentConfig {
                        instructions_file: Some("   ".to_owned()),
                        ..AgentConfig::default()
                    },
                ),
            ]),
            dir.path(),
        )
        .unwrap();
        let builtin = AgentCatalog::builtin();
        assert_eq!(
            catalog.get("coder").unwrap().instructions,
            builtin.get("coder").unwrap().instructions
        );
        assert_eq!(
            catalog.get("explorer").unwrap().instructions,
            builtin.get("explorer").unwrap().instructions
        );

        let custom = AgentCatalog::from_configs(
            &config(vec![(
                "agent_vide",
                AgentConfig {
                    instructions_file: Some("vide.md".to_owned()),
                    ..AgentConfig::default()
                },
            )]),
            dir.path(),
        )
        .unwrap_err();
        match custom {
            ProviderError::Config(message) => {
                assert!(
                    message.contains("instructions requises et non vides"),
                    "{message}"
                );
            }
            other => panic!("erreur de configuration attendue, obtenu : {other:?}"),
        }
    }

    #[test]
    fn toml_parsing_accepts_instructions_file_and_camel_case() {
        let parsed = AgentsConfig::from_toml_str(
            "[agents.coder]\ninstructions_file = \"coder.md\"\n\n\
             [agents.explorer]\ninstructionsFile = \"explorer.md\"\n",
        )
        .unwrap();
        assert_eq!(
            parsed
                .agents
                .get("coder")
                .unwrap()
                .instructions_file
                .as_deref(),
            Some("coder.md")
        );
        assert_eq!(
            parsed
                .agents
                .get("explorer")
                .unwrap()
                .instructions_file
                .as_deref(),
            Some("explorer.md")
        );
    }

    #[test]
    fn toml_parsing_supports_camel_and_snake_keys() {
        let parsed = AgentsConfig::from_toml_str(
            "[agents.explorer]\nprovider = \"codex\"\nmodel = \"codex-1\"\nvariant = \"high\"\nruntime_mode = \"readOnly\"\n\n[agents.coder]\nproviderId = \"fake\"\nmodelId = \"fake-fast\"\nmodelVariant = \"low\"\nruntimeMode = \"auto\"\n",
        )
        .unwrap();
        let explorer = parsed.agents.get("explorer").unwrap();
        assert_eq!(explorer.provider.as_deref(), Some("codex"));
        assert_eq!(explorer.model.as_deref(), Some("codex-1"));
        assert_eq!(explorer.variant.as_deref(), Some("high"));
        assert_eq!(explorer.runtime_mode, Some(RuntimeMode::ReadOnly));
        let coder = parsed.agents.get("coder").unwrap();
        assert_eq!(coder.provider.as_deref(), Some("fake"));
        assert_eq!(coder.model.as_deref(), Some("fake-fast"));
        assert_eq!(coder.variant.as_deref(), Some("low"));
        assert_eq!(coder.runtime_mode, Some(RuntimeMode::Auto));

        let catalog = AgentCatalog::from_configs(&parsed.agents, Path::new(".")).unwrap();
        assert_eq!(
            catalog.get("explorer").unwrap().provider_id.as_deref(),
            Some("codex")
        );

        let json = AgentsConfig::from_json_str(
            "{\"agents\":{\"explorer\":{\"provider_id\":\"codex\",\"runtime_mode\":\"readOnly\"}}}",
        )
        .unwrap();
        assert_eq!(
            json.agents.get("explorer").unwrap().provider.as_deref(),
            Some("codex")
        );
        assert_eq!(
            json.agents.get("explorer").unwrap().runtime_mode,
            Some(RuntimeMode::ReadOnly)
        );
        assert!(AgentsConfig::from_toml_str("[agents.explorer\n").is_err());
    }
}
