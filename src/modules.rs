//! The business modules of the API and the state they run with.
//!
//! The whole API connects to Postgres with one role and one connection pool: every module runs on
//! the state of the server. A module still receives its state explicitly, so its scopes do not
//! depend on what the application registers.

use std::sync::Arc;

use actix_web::web;
use documents::DocumentEngine;
use mairie360_api_lib::state::AppState;

/// The state of every module, built once at startup and shared by the workers.
#[derive(Clone)]
pub struct ModuleStates {
    /// Events, their members and the calendar view.
    pub calendar: web::Data<AppState>,
    /// Courses, their attachments, progress and certificates.
    pub elearning: elearning_api::ElearningModule,
    /// Chats, messages (and their attachments, in the bucket of the ELearning module) and their
    /// realtime delivery.
    pub message: message_api::MessageModule,
    /// The notifications of the agents: written by the other modules, listed, pushed and e-mailed.
    pub notification: notification::NotificationModule,
    /// Projects, tasks, statuses, templates and members.
    pub project: web::Data<AppState>,
}

impl ModuleStates {
    /// Every module on the state of the server (`DB_USER` / `DB_PASSWORD`), rendering its PDF
    /// documents with `documents`.
    ///
    /// # Panics
    ///
    /// When the S3 configuration of the attachments is missing: the API refuses to start.
    #[must_use]
    pub fn from_state(
        state: &web::Data<AppState>,
        redis_url: &str,
        documents: Arc<DocumentEngine>,
    ) -> Self {
        let elearning = elearning_api::ElearningModule::from_env(state.clone())
            .unwrap_or_else(|error| panic!("S3 file storage of the ELearning module: {error}"))
            .with_documents(documents);
        // One bucket for the course files and the attachments of the messages.
        let storage = elearning.storage.clone();
        Self {
            calendar: state.clone(),
            elearning,
            // Also starts the relay and the listener of the WebSocket events.
            message: message_api::MessageModule::start(state.clone(), redis_url)
                .with_storage(storage),
            // Also starts its stream, the purge, the sign-in alerts and the mailer.
            notification: notification::NotificationModule::start(state.clone(), redis_url),
            project: state.clone(),
        }
    }
}
