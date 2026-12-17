#![recursion_limit = "256"]
//! Ids travel as `u64` in the API and as `INT4` in Postgres: convert them with
//! the lib's `id_to_sql` / `id_from_sql`, never `as` (MAIR-422).
#![deny(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss
)]

pub mod certificate;
pub mod database;
pub mod endpoints;
pub mod error;
pub mod storage;

use std::sync::Arc;

use actix_web::web;
use documents::DocumentEngine;
use mairie360_api_lib::state::AppState;

use storage::{FileStorage, S3FileStorage, StorageError};

/// What the module runs with inside the single API: its own state (the connection pool opened as
/// its Postgres role), the storage of the course attachments and the document engine of its
/// attestations.
#[derive(Clone)]
pub struct ElearningModule {
    pub state: web::Data<AppState>,
    pub storage: web::Data<dyn FileStorage>,
    pub documents: web::Data<DocumentEngine>,
}

impl ElearningModule {
    /// The module on `state`, with the S3 storage described by the `S3_*` environment variables.
    ///
    /// # Errors
    ///
    /// When the S3 configuration is missing or invalid.
    pub fn from_env(state: web::Data<AppState>) -> Result<Self, StorageError> {
        let storage: Arc<dyn FileStorage> = Arc::new(S3FileStorage::from_env()?);
        Ok(Self::new(state, storage))
    }

    /// The module on `state` with the given storage (a fake one in tests), rendering with the
    /// templates of the binary until [`ElearningModule::with_documents`] gives it the engine of
    /// the server.
    #[must_use]
    pub fn new(state: web::Data<AppState>, storage: Arc<dyn FileStorage>) -> Self {
        Self {
            state,
            storage: web::Data::from(storage),
            documents: web::Data::from(DocumentEngine::shared_embedded()),
        }
    }

    /// The module rendering its documents with `engine` (the templates of the bucket).
    #[must_use]
    pub fn with_documents(mut self, engine: Arc<DocumentEngine>) -> Self {
        self.documents = web::Data::from(engine);
        self
    }
}
