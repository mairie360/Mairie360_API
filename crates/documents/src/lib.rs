//! The document engine of the Mairie 360 API (epic MAIR-1263): PDF documents rendered with Typst
//! from templates the team writes in the templates repository (`mairie360/Templates`), published
//! to a bucket of each instance and read by the API without a release.
//!
//! - [`Bundle`]: the published set of templates (one gzipped tar), also compiled into the binary
//!   as a fallback ([`Bundle::embedded`]).
//! - [`Template`]: one document, its Typst source, its data contract (`schema.json`) and example.
//! - [`DocumentEngine`]: what the handlers render with, cached in memory and refreshed from the
//!   bucket ([`TemplatesConfig`]) in the background; a request never reads the bucket.
//!
//! A handler builds the data of its document (the JSON its template's `schema.json` describes)
//! and calls [`DocumentEngine::render`] on the blocking pool.

pub mod bundle;
pub mod engine;
pub mod source;
pub mod template;
mod world;

pub use bundle::{Bundle, BundleError};
pub use engine::{
    Contract, DocumentEngine, LoadReport, Origin, Refresh, RefreshError, RenderError,
    STARTUP_LOAD_TIMEOUT,
};
pub use source::{Fetched, S3TemplateSource, SourceError, TemplateSource, TemplatesConfig};
pub use template::{Template, TemplateError};

/// Typst version the templates are compiled with (the templates repository checks with it).
pub const TYPST_VERSION: &str = "0.15.1";
