//! The Typst world of one render: the files of one bundle, its fonts, and the data of the
//! document as `sys.inputs.data` (a JSON string, read by the template with
//! `json(bytes(sys.inputs.data))`, like `typst compile --input data=...` does).
//!
//! Nothing outside the bundle is reachable: no file system, no package (`@preview/...`), no
//! system font, no clock (`datetime.today()` fails: the API passes the dates it means).

use std::collections::BTreeMap;
use std::sync::Arc;

use typst::diag::{FileError, FileResult};
use typst::foundations::{Bytes, Datetime, Dict, Duration, IntoValue};
use typst::syntax::{FileId, RootedPath, Source, VirtualPath, VirtualRoot};
use typst::text::{Font, FontBook};
use typst::utils::LazyHash;
use typst::{Library, LibraryExt, World};

use crate::bundle::Bundle;

/// What every render of a bundle shares: its files and its parsed fonts.
pub(crate) struct Resources {
    files: BTreeMap<String, Bytes>,
    fonts: Vec<Font>,
    book: LazyHash<FontBook>,
}

impl Resources {
    /// The files of `bundle` and every font of its `fonts/` folder (`.ttf`, `.otf`, `.ttc`).
    pub(crate) fn of(bundle: &Bundle) -> Self {
        let fonts: Vec<Font> = bundle
            .files()
            .iter()
            .filter(|(path, _)| {
                path.starts_with("fonts/")
                    && [".ttf", ".otf", ".ttc", ".otc"]
                        .iter()
                        .any(|ext| path.to_ascii_lowercase().ends_with(ext))
            })
            .flat_map(|(_, data)| Font::iter(data.clone()))
            .collect();
        let book = LazyHash::new(FontBook::from_fonts(&fonts));
        Self {
            files: bundle.files().clone(),
            fonts,
            book,
        }
    }

    pub(crate) fn file(&self, path: &str) -> Option<&Bytes> {
        self.files.get(path)
    }
}

/// The world of one render of `main` (a path of the bundle) with `data`.
pub(crate) struct RenderWorld {
    library: LazyHash<Library>,
    resources: Arc<Resources>,
    main: Source,
}

impl RenderWorld {
    pub(crate) fn new(
        resources: Arc<Resources>,
        main_path: &str,
        main_text: &str,
        data: &serde_json::Value,
    ) -> Self {
        let mut inputs = Dict::new();
        inputs.insert("data".into(), data.to_string().into_value());
        let library = Library::builder().with_inputs(inputs).build();
        let id = file_id(main_path);
        Self {
            library: LazyHash::new(library),
            resources,
            main: Source::new(id, main_text.to_string()),
        }
    }
}

/// The id of a path of the bundle (`templates/attestation/template.typ`).
fn file_id(path: &str) -> FileId {
    let vpath = VirtualPath::new(format!("/{}", path.trim_start_matches('/')))
        .expect("bundle paths are plain relative paths");
    RootedPath::new(VirtualRoot::Project, vpath).intern()
}

impl RenderWorld {
    /// The bundle file `id` names: never a package, never outside the bundle.
    fn bundle_file(&self, id: FileId) -> FileResult<&Bytes> {
        let rooted = id.get();
        if !matches!(rooted.root(), VirtualRoot::Project) {
            return Err(FileError::AccessDenied);
        }
        let path = rooted.vpath().get_without_slash();
        self.resources
            .file(path)
            .ok_or_else(|| FileError::NotFound(rooted.vpath().get_with_slash().into()))
    }
}

impl World for RenderWorld {
    fn library(&self) -> &LazyHash<Library> {
        &self.library
    }

    fn book(&self) -> &LazyHash<FontBook> {
        &self.resources.book
    }

    fn main(&self) -> FileId {
        self.main.id()
    }

    fn source(&self, id: FileId) -> FileResult<Source> {
        if id == self.main.id() {
            return Ok(self.main.clone());
        }
        let bytes = self.bundle_file(id)?;
        let text = std::str::from_utf8(bytes.as_slice()).map_err(|_| FileError::InvalidUtf8)?;
        Ok(Source::new(id, text.to_string()))
    }

    fn file(&self, id: FileId) -> FileResult<Bytes> {
        if id == self.main.id() {
            return Ok(Bytes::from_string(self.main.text().to_string()));
        }
        self.bundle_file(id).cloned()
    }

    fn font(&self, index: usize) -> Option<Font> {
        self.resources.fonts.get(index).cloned()
    }

    fn today(&self, _offset: Option<Duration>) -> Option<Datetime> {
        None
    }
}
