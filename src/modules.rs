//! The business modules of the API and the state each one runs with.
//!
//! A module keeps the Postgres role its former API had (Database's `api_roles.sql`), so it gets
//! an `AppState` of its own: a connection pool opened as that role. A query outside the grants of
//! the module fails with `permission denied` whatever the other modules are allowed to do.

use actix_web::web;
use mairie360_api_lib::env_manager::get_critical_env_var;
use mairie360_api_lib::state::AppState;

use crate::database::pg_url::build_pg_url;

/// Where Postgres and Redis are, shared by every module; only the role differs.
pub struct Connection {
    pub redis_url: String,
    pub db_host: String,
    pub db_port: String,
    pub db_name: String,
}

impl Connection {
    /// Opens a state as the role named by `<PREFIX>_DB_USER` / `<PREFIX>_DB_PASSWORD`, both
    /// required: the API refuses to start without the credentials of a module.
    async fn state_as(&self, prefix: &str) -> web::Data<AppState> {
        let user = get_critical_env_var(&format!("{prefix}_DB_USER"));
        let password = get_critical_env_var(&format!("{prefix}_DB_PASSWORD"));
        let pg_url = build_pg_url(
            &user,
            &password,
            &self.db_host,
            &self.db_port,
            &self.db_name,
        );
        web::Data::new(AppState::new(self.redis_url.clone(), pg_url).await)
    }
}

/// The state of every module, built once at startup and shared by the workers.
#[derive(Clone)]
pub struct ModuleStates {
    /// Events, their members and the calendar view, as `calendar_api`.
    pub calendar: web::Data<AppState>,
    /// Courses, their attachments, progress and certificates, as `elearning_api`.
    pub elearning: elearning_api::ElearningModule,
    /// Chats, messages and their realtime delivery, as `message_api`.
    pub message: message_api::MessageModule,
    /// Projects, tasks, statuses, templates and members, as `project_api`.
    pub project: web::Data<AppState>,
}

impl ModuleStates {
    /// One pool per module, from `<MODULE>_DB_USER` / `<MODULE>_DB_PASSWORD` (`CALENDAR_...`,
    /// `ELEARNING_...`, `MESSAGE_...`, `PROJECT_...`).
    pub async fn from_env(connection: &Connection) -> Self {
        Self {
            calendar: connection.state_as("CALENDAR").await,
            // The API refuses to start without the S3 configuration of the attachments.
            elearning: elearning_api::ElearningModule::from_env(
                connection.state_as("ELEARNING").await,
            )
            .unwrap_or_else(|error| panic!("S3 file storage of the ELearning module: {error}")),
            // Also starts the relay and the listener of the WebSocket events.
            message: message_api::MessageModule::start(
                connection.state_as("MESSAGE").await,
                &connection.redis_url,
            ),
            project: connection.state_as("PROJECT").await,
        }
    }

    /// Every module with its name, for the checks that walk them (readiness, startup).
    #[must_use]
    pub fn named(&self) -> Vec<(&'static str, &AppState)> {
        vec![
            ("calendar", self.calendar.get_ref()),
            ("elearning", self.elearning.state.get_ref()),
            ("message", self.message.state.get_ref()),
            ("project", self.project.get_ref()),
        ]
    }
}
