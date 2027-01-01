//! Routage des permissions provider : la réponse domaine est transmise à
//! la session qui a émis la demande, et la route n'est retirée qu'en cas de succès.

use rucher_protocol::{PermissionDecision, PermissionId, RunId, ThreadId};
use tracing::warn;

use super::ProviderRuntime;
use crate::EffectError;

impl ProviderRuntime {
    pub(super) async fn respond_permission(
        &self,
        thread_id: ThreadId,
        run_id: RunId,
        permission_id: PermissionId,
        decision: PermissionDecision,
    ) -> Result<(), EffectError> {
        let active = crate::lock_mutex(&self.sessions)
            .get(&(thread_id, run_id))
            .cloned();
        let Some(active) = active else {
            return Ok(());
        };
        let route = crate::lock_mutex(&active.permissions)
            .get(&permission_id)
            .cloned();
        let Some(route) = route else {
            warn!(%thread_id, %run_id, %permission_id, "permission provider introuvable");
            return Ok(());
        };
        // La route n'est retirée qu'en cas de succès : en cas d'échec, l'effet
        // outbox est réessayé et la route doit rester disponible.
        route
            .session
            .respond_permission(&route.request_id, decision)
            .await
            .map_err(|err| EffectError::new(err.to_string()))?;
        crate::lock_mutex(&active.permissions).remove(&permission_id);
        Ok(())
    }
}
