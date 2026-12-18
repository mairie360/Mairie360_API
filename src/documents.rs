//! The documents the API renders with the document engine (`crates/documents`, epic MAIR-1263),
//! and the data each one sends to its template.
//!
//! A new document adds its [`Contract`] here: the engine then checks every template of a
//! published bundle against it before serving it, and `document-check` refuses a bundle without
//! a template for it, or whose template refuses that data.

use std::sync::Arc;

use documents::{Contract, DocumentEngine, TemplatesConfig};

/// The data contract of every document of the API.
#[must_use]
pub fn contracts() -> Vec<Contract> {
    vec![elearning_api::certificate::contract()]
}

/// The engine of the server: the templates of the binary, then those of the bucket named by the
/// `DOCUMENT_TEMPLATES_*` variables, refreshed every `DOCUMENT_TEMPLATES_REFRESH_SECS`.
///
/// # Errors
///
/// When the bucket is named without its endpoint, region or key: the API refuses to start, like
/// on any other incomplete S3 configuration.
pub async fn start_engine() -> Result<Arc<DocumentEngine>, documents::SourceError> {
    let config = TemplatesConfig::from_env()?;
    Ok(DocumentEngine::start(&contracts(), config).await)
}
