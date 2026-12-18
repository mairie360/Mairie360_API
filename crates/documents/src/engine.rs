//! The engine the handlers render with (MAIR-1275): the templates of the last good bundle of the
//! bucket, kept in memory and refreshed in the background, over the copy compiled into the
//! binary. A request never reads the bucket.
//!
//! - At startup the engine serves the embedded templates, then reads the bucket once (bounded by
//!   [`STARTUP_LOAD_TIMEOUT`]); the API is ready either way, since the embedded copy is checked
//!   before the server starts.
//! - Every `DOCUMENT_TEMPLATES_REFRESH_SECS` it asks the bucket for the tag of the bundle, and
//!   reads it again only when the tag changed.
//! - Each template of a new bundle is checked before it replaces the one in use: its example
//!   follows its schema, the data the API produces for it (its [`Contract`]) too, and both
//!   compile. A template that fails keeps the previous one; a bucket that does not answer keeps
//!   the whole last bundle.

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock, RwLock};
use std::time::Duration;

use crate::bundle::{Bundle, BundleError};
use crate::source::{S3TemplateSource, SourceError, TemplateSource, TemplatesConfig};
use crate::template::{Template, TemplateError};
use crate::world::Resources;

/// How long the startup read of the bucket may take before the API starts on the embedded
/// templates (the refresh task keeps trying).
pub const STARTUP_LOAD_TIMEOUT: Duration = Duration::from_secs(15);

/// The data a document of the API sends to its template: the name of the document and a sample
/// built by the same code as a real render. Every template of a bundle is checked against the
/// samples of its document before it is served, and `document-check` checks a bundle the same
/// way in the CI of the templates repository.
#[derive(Debug, Clone, Copy)]
pub struct Contract {
    pub document: &'static str,
    pub sample: fn() -> serde_json::Value,
}

/// Why a document could not be rendered. The texts hold no value of the request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenderError {
    /// Neither the bucket nor the binary holds a template of that name.
    UnknownDocument(String),
    /// The data does not follow the schema of the template (JSON pointers only).
    InvalidData {
        document: String,
        version: String,
        paths: Vec<String>,
    },
    /// Typst failed on that data (its messages are left out: they may quote it).
    Render { document: String, version: String },
}

impl std::fmt::Display for RenderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RenderError::UnknownDocument(name) => write!(f, "no template for document `{name}`"),
            RenderError::InvalidData {
                document,
                version,
                paths,
            } => write!(
                f,
                "the data of `{document}` does not follow the schema of template version {version} at {}",
                paths.join(", ")
            ),
            RenderError::Render { document, version } => {
                write!(f, "template `{document}` version {version} failed to render")
            }
        }
    }
}

impl std::error::Error for RenderError {}

/// Where a template in use comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    /// The bucket, bundle `version`.
    Bucket(String),
    /// The copy compiled into the binary.
    Embedded,
}

/// What a bundle brought.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LoadReport {
    pub version: String,
    /// Documents whose template now comes from this bundle.
    pub loaded: Vec<String>,
    /// Documents whose template of this bundle was refused, with the reason.
    pub refused: Vec<(String, String)>,
    /// Documents of the API ([`Contract`]) this bundle holds no template for.
    pub missing: Vec<String>,
}

impl LoadReport {
    /// Nothing refused and nothing the API needs missing.
    #[must_use]
    pub fn is_clean(&self) -> bool {
        self.refused.is_empty() && self.missing.is_empty()
    }
}

/// What a refresh did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refresh {
    /// Same tag as the bundle in use: nothing read.
    Unchanged,
    /// Nothing published in the bucket yet.
    NothingPublished,
    /// A new bundle was read (some of its templates may have been refused).
    Loaded(LoadReport),
}

#[derive(Default)]
struct Loaded {
    templates: BTreeMap<String, Arc<Template>>,
    etag: Option<String>,
}

/// The document engine, shared by every worker.
pub struct DocumentEngine {
    contracts: Vec<Contract>,
    embedded: BTreeMap<String, Arc<Template>>,
    bucket: RwLock<Loaded>,
}

impl std::fmt::Debug for DocumentEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DocumentEngine")
            .field("documents", &self.documents())
            .finish_non_exhaustive()
    }
}

impl DocumentEngine {
    /// An engine on the embedded templates only, each checked against `contracts`.
    ///
    /// # Panics
    ///
    /// When an embedded template fails its checks: the copy of the binary is tested, so this is a
    /// build that must not ship.
    #[must_use]
    pub fn embedded(contracts: &[Contract]) -> Self {
        let (templates, report) = load_bundle(&Bundle::embedded(), contracts);
        assert!(
            report.is_clean(),
            "the embedded document templates fail their checks: {report:?}"
        );
        Self {
            contracts: contracts.to_vec(),
            embedded: templates,
            bucket: RwLock::new(Loaded::default()),
        }
    }

    /// The embedded engine of the process, checked against no contract: for the handlers of a
    /// module mounted without the engine of the server (module tests).
    #[must_use]
    pub fn shared_embedded() -> Arc<Self> {
        static ENGINE: OnceLock<Arc<DocumentEngine>> = OnceLock::new();
        ENGINE
            .get_or_init(|| Arc::new(DocumentEngine::embedded(&[])))
            .clone()
    }

    /// The engine of the server: the embedded templates, then the bucket of `config` read once
    /// and every `refresh_secs` by a background task (none without `config`).
    pub async fn start(contracts: &[Contract], config: Option<TemplatesConfig>) -> Arc<Self> {
        let engine = Arc::new(Self::embedded(contracts));
        let Some(config) = config else {
            tracing::info!(
                "DOCUMENT_TEMPLATES_BUCKET not set: documents are rendered with the templates of the binary"
            );
            return engine;
        };
        let source: Arc<dyn TemplateSource> = match S3TemplateSource::new(&config) {
            Ok(source) => Arc::new(source),
            Err(error) => {
                tracing::error!(%error, "templates bucket unusable: documents are rendered with the templates of the binary");
                return engine;
            }
        };
        match tokio::time::timeout(STARTUP_LOAD_TIMEOUT, engine.refresh(source.as_ref())).await {
            Ok(outcome) => log_refresh(&outcome),
            Err(_) => tracing::warn!(
                "templates bucket did not answer at startup: documents are rendered with the templates of the binary until the next refresh"
            ),
        }
        engine
            .clone()
            .spawn_refresh(source, Duration::from_secs(config.refresh_secs));
        engine
    }

    /// Reads the bucket every `every` in the background, for the life of the process.
    pub fn spawn_refresh(self: Arc<Self>, source: Arc<dyn TemplateSource>, every: Duration) {
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(every);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            interval.tick().await;
            loop {
                interval.tick().await;
                log_refresh(&self.refresh(source.as_ref()).await);
            }
        });
    }

    /// Reads the bundle of `source` when its tag changed, and takes its good templates.
    ///
    /// # Errors
    ///
    /// When the bucket does not answer or the archive is unreadable: the templates in use stay.
    pub async fn refresh(&self, source: &dyn TemplateSource) -> Result<Refresh, RefreshError> {
        let current = self.read().etag.clone();
        let Some(etag) = source.etag().await.map_err(RefreshError::Source)? else {
            return Ok(Refresh::NothingPublished);
        };
        if current.is_some() && current.as_deref() == Some(etag.as_str()) {
            return Ok(Refresh::Unchanged);
        }
        let Some(fetched) = source.fetch().await.map_err(RefreshError::Source)? else {
            return Ok(Refresh::NothingPublished);
        };
        // Parsing, font loading and the check compilations are CPU work: off the async workers.
        let contracts = self.contracts.clone();
        let (templates, report) = tokio::task::spawn_blocking(move || {
            let bundle = Bundle::from_tar_gz(&fetched.bytes)?;
            Ok::<_, BundleError>(load_bundle(&bundle, &contracts))
        })
        .await
        .map_err(|_| {
            RefreshError::Source(SourceError::Unavailable("check task failed".to_string()))
        })?
        .map_err(|error| {
            // Same tag next time: do not read a broken archive again and again.
            self.write().etag = fetched.etag.clone();
            RefreshError::Bundle(error)
        })?;
        let mut loaded = self.write();
        loaded.templates.extend(templates);
        loaded.etag = fetched.etag;
        Ok(Refresh::Loaded(report))
    }

    /// Takes the good templates of `bundle` (tests and tools; the server goes through
    /// [`DocumentEngine::refresh`]).
    pub fn apply(&self, bundle: &Bundle) -> LoadReport {
        let (templates, report) = load_bundle(bundle, &self.contracts);
        self.write().templates.extend(templates);
        report
    }

    /// The template a document renders with: the bucket's, else the embedded one.
    #[must_use]
    pub fn template(&self, document: &str) -> Option<Arc<Template>> {
        self.read()
            .templates
            .get(document)
            .cloned()
            .or_else(|| self.embedded.get(document).cloned())
    }

    /// Every document the engine can render, with the origin of its template.
    #[must_use]
    pub fn documents(&self) -> Vec<(String, Origin)> {
        let loaded = self.read();
        let mut documents: BTreeMap<String, Origin> = self
            .embedded
            .keys()
            .map(|name| (name.clone(), Origin::Embedded))
            .collect();
        for (name, template) in &loaded.templates {
            documents.insert(name.clone(), Origin::Bucket(template.version().to_string()));
        }
        documents.into_iter().collect()
    }

    /// Renders `document` with `data` as a PDF. CPU work: call it from a blocking task.
    ///
    /// # Errors
    ///
    /// When no template exists, the data does not follow its schema, or Typst fails. The cause
    /// is logged here, without the data.
    pub fn render(&self, document: &str, data: &serde_json::Value) -> Result<Vec<u8>, RenderError> {
        let template = self.template(document).ok_or_else(|| {
            tracing::error!(document, "no template for this document");
            RenderError::UnknownDocument(document.to_string())
        })?;
        match template.render(data) {
            Ok(pdf) => Ok(pdf),
            Err(TemplateError::Data(paths)) => {
                let error = RenderError::InvalidData {
                    document: document.to_string(),
                    version: template.version().to_string(),
                    paths,
                };
                tracing::error!(%error, "document data refused by its template");
                Err(error)
            }
            Err(_) => {
                let error = RenderError::Render {
                    document: document.to_string(),
                    version: template.version().to_string(),
                };
                tracing::error!(%error, "document render failed");
                Err(error)
            }
        }
    }

    fn read(&self) -> std::sync::RwLockReadGuard<'_, Loaded> {
        self.bucket
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn write(&self) -> std::sync::RwLockWriteGuard<'_, Loaded> {
        self.bucket
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Why a refresh kept the templates in use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefreshError {
    Source(SourceError),
    Bundle(BundleError),
}

impl std::fmt::Display for RefreshError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RefreshError::Source(e) => e.fmt(f),
            RefreshError::Bundle(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for RefreshError {}

/// Checks every template of `bundle`: the good ones, and what happened to each.
pub(crate) fn load_bundle(
    bundle: &Bundle,
    contracts: &[Contract],
) -> (BTreeMap<String, Arc<Template>>, LoadReport) {
    let resources = Arc::new(Resources::of(bundle));
    let documents = bundle.documents();
    let mut templates = BTreeMap::new();
    let mut report = LoadReport {
        version: bundle.version().to_string(),
        ..LoadReport::default()
    };
    for name in &documents {
        let samples: Vec<serde_json::Value> = contracts
            .iter()
            .filter(|c| c.document == name)
            .map(|c| (c.sample)())
            .collect();
        let checked = Template::load(bundle, resources.clone(), name)
            .and_then(|template| template.check(&samples).map(|()| template));
        match checked {
            Ok(template) => {
                templates.insert(name.clone(), Arc::new(template));
                report.loaded.push(name.clone());
            }
            Err(error) => report.refused.push((name.clone(), error.to_string())),
        }
    }
    for contract in contracts {
        if !documents.iter().any(|d| d == contract.document)
            && !report.missing.iter().any(|m| m == contract.document)
        {
            report.missing.push(contract.document.to_string());
        }
    }
    (templates, report)
}

fn log_refresh(outcome: &Result<Refresh, RefreshError>) {
    match outcome {
        Ok(Refresh::Unchanged) => tracing::debug!("document templates unchanged"),
        Ok(Refresh::NothingPublished) => tracing::warn!(
            "no document template bundle published in the bucket: the templates of the binary are used"
        ),
        Ok(Refresh::Loaded(report)) => {
            tracing::info!(
                version = %report.version,
                loaded = ?report.loaded,
                "document templates loaded from the bucket"
            );
            for (document, reason) in &report.refused {
                tracing::warn!(
                    version = %report.version,
                    document,
                    reason,
                    "document template refused: the previous one stays in use"
                );
            }
            if !report.missing.is_empty() {
                tracing::warn!(
                    version = %report.version,
                    missing = ?report.missing,
                    "document template bundle lacks documents of the API: the previous ones stay in use"
                );
            }
        }
        Err(error) => tracing::warn!(
            %error,
            "document templates not refreshed: the last loaded ones stay in use"
        ),
    }
}
