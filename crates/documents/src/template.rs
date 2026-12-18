//! One document template loaded from a bundle: its Typst source, its data contract
//! (`schema.json`) and its example data, checked before the API serves it.

use std::sync::Arc;

use typst::diag::SourceDiagnostic;
use typst_layout::PagedDocument;

use crate::bundle::Bundle;
use crate::world::{RenderWorld, Resources};

/// Why a template of a bundle is not served.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TemplateError {
    /// A file of `templates/<document>/` is missing or unreadable.
    Missing(&'static str),
    /// `schema.json` is not JSON, or not a valid JSON Schema.
    Schema(String),
    /// `example.json` (or the data the API produces for this document) does not follow
    /// `schema.json`: the JSON pointers of the offending values, never the values.
    Data(Vec<String>),
    /// Typst could not compile the template with that data.
    Compile(Vec<String>),
    /// The compiled document could not be written as PDF.
    Pdf(Vec<String>),
}

impl std::fmt::Display for TemplateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TemplateError::Missing(file) => write!(f, "{file} missing or not UTF-8"),
            TemplateError::Schema(e) => write!(f, "invalid schema.json: {e}"),
            TemplateError::Data(paths) => {
                write!(
                    f,
                    "data does not follow schema.json at {}",
                    paths.join(", ")
                )
            }
            TemplateError::Compile(messages) => {
                write!(f, "does not compile: {}", messages.join("; "))
            }
            TemplateError::Pdf(messages) => write!(f, "PDF export failed: {}", messages.join("; ")),
        }
    }
}

impl std::error::Error for TemplateError {}

/// A template ready to render.
pub struct Template {
    name: String,
    version: String,
    main_path: String,
    source: String,
    validator: Arc<jsonschema::Validator>,
    example: serde_json::Value,
    resources: Arc<Resources>,
}

impl std::fmt::Debug for Template {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Template")
            .field("name", &self.name)
            .field("version", &self.version)
            .finish_non_exhaustive()
    }
}

impl Template {
    /// The template `name` of `bundle`, its schema compiled and its example checked against it.
    /// It is not compiled yet: see [`Template::check`].
    pub(crate) fn load(
        bundle: &Bundle,
        resources: Arc<Resources>,
        name: &str,
    ) -> Result<Self, TemplateError> {
        let dir = format!("templates/{name}");
        let text = |file: &'static str| -> Result<String, TemplateError> {
            let bytes = bundle
                .file(&format!("{dir}/{file}"))
                .ok_or(TemplateError::Missing(file))?;
            String::from_utf8(bytes.as_slice().to_vec()).map_err(|_| TemplateError::Missing(file))
        };
        let source = text("template.typ")?;
        let schema: serde_json::Value = serde_json::from_str(&text("schema.json")?)
            .map_err(|e| TemplateError::Schema(e.to_string()))?;
        let validator =
            jsonschema::validator_for(&schema).map_err(|e| TemplateError::Schema(e.to_string()))?;
        let example: serde_json::Value = serde_json::from_str(&text("example.json")?)
            .map_err(|_| TemplateError::Missing("example.json"))?;
        let template = Self {
            name: name.to_string(),
            version: bundle.version().to_string(),
            main_path: format!("{dir}/template.typ"),
            source,
            validator: Arc::new(validator),
            example,
            resources,
        };
        template.validate(&template.example)?;
        Ok(template)
    }

    /// The document name (`attestation`).
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The version of the bundle it comes from (`embedded` for the copy of the binary).
    #[must_use]
    pub fn version(&self) -> &str {
        &self.version
    }

    /// The example data of the template (`example.json`).
    #[must_use]
    pub fn example(&self) -> &serde_json::Value {
        &self.example
    }

    /// Checks `data` against `schema.json`.
    ///
    /// # Errors
    ///
    /// [`TemplateError::Data`] with the JSON pointers of the values that do not follow it.
    pub fn validate(&self, data: &serde_json::Value) -> Result<(), TemplateError> {
        let mut paths: Vec<String> = self
            .validator
            .iter_errors(data)
            .map(|error| {
                let pointer = error.instance_path().to_string();
                if pointer.is_empty() {
                    "/".to_string()
                } else {
                    pointer
                }
            })
            .collect();
        if paths.is_empty() {
            return Ok(());
        }
        paths.sort();
        paths.dedup();
        Err(TemplateError::Data(paths))
    }

    /// Renders `data` (already validated) as a PDF.
    ///
    /// # Errors
    ///
    /// When Typst cannot compile the template with it or cannot write the PDF.
    pub fn render_unchecked(&self, data: &serde_json::Value) -> Result<Vec<u8>, TemplateError> {
        let world = RenderWorld::new(self.resources.clone(), &self.main_path, &self.source, data);
        let compiled = typst::compile::<PagedDocument>(&world).output;
        let result = compiled
            .map_err(|errors| TemplateError::Compile(messages(&errors)))
            .and_then(|document| {
                typst_pdf::pdf(&document, &self.pdf_options())
                    .map_err(|errors| TemplateError::Pdf(messages(&errors)))
            });
        // Typst memoizes every compilation in a process-wide cache: keep only the recent ones,
        // or each render with new data grows the memory of the API.
        typst::comemo::evict(4);
        result
    }

    /// The text lines of each page once `data` is laid out, top to bottom (each line its text
    /// runs left to right, joined with a space): what tests check a document says.
    ///
    /// # Errors
    ///
    /// See [`Template::render`].
    #[doc(hidden)]
    pub fn page_lines(&self, data: &serde_json::Value) -> Result<Vec<Vec<String>>, TemplateError> {
        self.validate(data)?;
        let world = RenderWorld::new(self.resources.clone(), &self.main_path, &self.source, data);
        let document = typst::compile::<PagedDocument>(&world)
            .output
            .map_err(|errors| TemplateError::Compile(messages(&errors)))?;
        Ok(document
            .pages()
            .iter()
            .map(|page| {
                let mut runs = Vec::new();
                collect_text(&page.frame, 0.0, 0.0, &mut runs);
                lines(runs)
            })
            .collect())
    }

    /// The PDF settings: the `Creator` of the file names the template and its version, so a
    /// delivered document tells which template produced it (support, integration checks).
    fn pdf_options(&self) -> typst_pdf::PdfOptions {
        typst_pdf::PdfOptions {
            creator: typst::foundations::Smart::Custom(Some(format!(
                "Mairie 360 - template {} {} - Typst {}",
                self.name,
                self.version,
                crate::TYPST_VERSION
            ))),
            ..typst_pdf::PdfOptions::default()
        }
    }

    /// Validates then renders `data`.
    ///
    /// # Errors
    ///
    /// See [`Template::validate`] and [`Template::render_unchecked`].
    pub fn render(&self, data: &serde_json::Value) -> Result<Vec<u8>, TemplateError> {
        self.validate(data)?;
        self.render_unchecked(data)
    }

    /// Compiles the template with its example data, and with each of `samples` (the data the API
    /// produces for this document), which must also follow its schema.
    ///
    /// # Errors
    ///
    /// The first failure.
    pub(crate) fn check<'a>(
        &self,
        samples: impl IntoIterator<Item = &'a serde_json::Value>,
    ) -> Result<(), TemplateError> {
        self.render_unchecked(&self.example)?;
        for sample in samples {
            self.render(sample)?;
        }
        Ok(())
    }
}

/// The messages of Typst diagnostics (the template's own errors, never the data of a request:
/// only example and sample data reach a logged check).
fn messages(diagnostics: &[SourceDiagnostic]) -> Vec<String> {
    diagnostics
        .iter()
        .take(5)
        .map(|diagnostic| diagnostic.message.to_string())
        .collect()
}

/// Every text run of `frame`, with its position on the page.
fn collect_text(
    frame: &typst::layout::Frame,
    dx: f64,
    dy: f64,
    runs: &mut Vec<(f64, f64, String)>,
) {
    for (point, item) in frame.items() {
        let (x, y) = (dx + point.x.to_pt(), dy + point.y.to_pt());
        match item {
            typst::layout::FrameItem::Group(group) => collect_text(&group.frame, x, y, runs),
            typst::layout::FrameItem::Text(text) => runs.push((y, x, text.text.to_string())),
            _ => {}
        }
    }
}

/// Text runs grouped by baseline (within half a point), each line left to right.
fn lines(mut runs: Vec<(f64, f64, String)>) -> Vec<String> {
    runs.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    let mut lines: Vec<(f64, Vec<String>)> = Vec::new();
    for (y, _, text) in runs {
        match lines.last_mut() {
            Some((line_y, parts)) if (y - *line_y).abs() < 0.5 => parts.push(text),
            _ => lines.push((y, vec![text])),
        }
    }
    lines
        .into_iter()
        .map(|(_, parts)| {
            parts
                .join(" ")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect()
}
