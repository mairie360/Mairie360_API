//! A set of templates as published by the templates repository (MAIR-1273, MAIR-1274): one
//! gzipped tar holding `manifest.json`, `templates/<document>/{template.typ,schema.json,
//! example.json}`, and the shared `fonts/` and `assets/`. The same layout is read from a
//! directory (a checkout of the repository) and from the copy compiled into the binary.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Component, Path};

use serde::Deserialize;
use typst::foundations::Bytes;

/// Largest compressed bundle the API downloads.
pub const MAX_BUNDLE_BYTES: u64 = 32 * 1024 * 1024;
/// Largest total of the files of a bundle once extracted.
pub const MAX_EXTRACTED_BYTES: u64 = 96 * 1024 * 1024;
/// Most files a bundle may hold.
pub const MAX_FILES: usize = 2_000;
/// Most entries an archive may hold, directories and ignored files included.
const MAX_ENTRIES: usize = 4 * MAX_FILES;
/// Room for the tar framing (headers, padding, extended headers) on top of the file contents:
/// [`MAX_EXTRACTED_BYTES`] bounds the contents alone.
const MAX_FRAMING_BYTES: u64 = 4 * 1024 * (MAX_ENTRIES as u64);

/// The only bundle format this API reads (`format` of `manifest.json`).
pub const BUNDLE_FORMAT: u32 = 1;

/// Top-level folders of a bundle; anything else is ignored.
const TOP_LEVEL: [&str; 3] = ["templates", "fonts", "assets"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BundleError {
    /// Not a gzipped tar, or a truncated one.
    Archive(String),
    /// A path outside the bundle (`..`, absolute), a link, or another unsafe entry.
    UnsafeEntry(String),
    /// Over [`MAX_EXTRACTED_BYTES`] or [`MAX_FILES`].
    TooLarge,
    /// `manifest.json` missing, unreadable or of another format.
    Manifest(String),
    /// A directory that could not be read.
    Io(String),
}

impl std::fmt::Display for BundleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BundleError::Archive(e) => write!(f, "unreadable bundle archive: {e}"),
            BundleError::UnsafeEntry(path) => write!(f, "unsafe bundle entry `{path}`"),
            BundleError::TooLarge => write!(
                f,
                "bundle over {MAX_EXTRACTED_BYTES} bytes or {MAX_FILES} files once extracted"
            ),
            BundleError::Manifest(e) => write!(f, "invalid manifest.json: {e}"),
            BundleError::Io(e) => write!(f, "cannot read the bundle directory: {e}"),
        }
    }
}

impl std::error::Error for BundleError {}

#[derive(Debug, Deserialize)]
struct Manifest {
    format: u32,
    version: String,
    #[serde(default)]
    commit: Option<String>,
}

/// The files of a bundle, by path relative to its root (`templates/attestation/template.typ`).
#[derive(Debug, Clone)]
pub struct Bundle {
    version: String,
    commit: Option<String>,
    files: BTreeMap<String, Bytes>,
}

impl Bundle {
    /// A bundle from its files; `manifest.json` must be one of them.
    ///
    /// # Errors
    ///
    /// When the manifest is missing, unreadable, or of another format.
    pub fn from_files(files: BTreeMap<String, Bytes>) -> Result<Self, BundleError> {
        let manifest = files
            .get("manifest.json")
            .ok_or_else(|| BundleError::Manifest("missing".to_string()))?;
        let manifest: Manifest = serde_json::from_slice(manifest.as_slice())
            .map_err(|e| BundleError::Manifest(e.to_string()))?;
        if manifest.format != BUNDLE_FORMAT {
            return Err(BundleError::Manifest(format!(
                "format {} (this API reads format {BUNDLE_FORMAT})",
                manifest.format
            )));
        }
        if manifest.version.trim().is_empty() {
            return Err(BundleError::Manifest("empty version".to_string()));
        }
        Ok(Self {
            version: manifest.version,
            commit: manifest.commit.filter(|c| !c.trim().is_empty()),
            files,
        })
    }

    /// A bundle from a gzipped tar, as the templates repository publishes it.
    ///
    /// # Errors
    ///
    /// On an unreadable archive, an unsafe entry, a bundle over the limits, or a bad manifest.
    pub fn from_tar_gz(archive: &[u8]) -> Result<Self, BundleError> {
        let decoder = flate2::read::GzDecoder::new(archive);
        // The contents are bounded below, entry by entry; this bounds what the decoder may
        // produce in all, framing included. One byte over the limit tells a bundle exactly at
        // it from one over it.
        let mut tar = tar::Archive::new(decoder.take(MAX_EXTRACTED_BYTES + MAX_FRAMING_BYTES + 1));
        let mut files = BTreeMap::new();
        let mut total: u64 = 0;
        let entries = tar
            .entries()
            .map_err(|e| BundleError::Archive(e.to_string()))?;
        for (index, entry) in entries.enumerate() {
            if index >= MAX_ENTRIES {
                return Err(BundleError::TooLarge);
            }
            let mut entry = entry.map_err(|e| BundleError::Archive(e.to_string()))?;
            let kind = entry.header().entry_type();
            let raw_path = entry
                .path()
                .map_err(|e| BundleError::Archive(e.to_string()))?
                .into_owned();
            if kind.is_dir() || kind.is_pax_global_extensions() || kind.is_pax_local_extensions() {
                continue;
            }
            let shown = raw_path.to_string_lossy().into_owned();
            if !kind.is_file() {
                return Err(BundleError::UnsafeEntry(shown));
            }
            let path = normalize(&raw_path).ok_or(BundleError::UnsafeEntry(shown))?;
            // Ignored files spend the content budget too, but only the kept ones count as files.
            total = total.saturating_add(entry.size());
            if total > MAX_EXTRACTED_BYTES {
                return Err(BundleError::TooLarge);
            }
            let keep = kept(&path);
            if keep && !files.contains_key(&path) && files.len() >= MAX_FILES {
                return Err(BundleError::TooLarge);
            }
            let mut content = Vec::with_capacity(usize::try_from(entry.size()).unwrap_or(0));
            entry
                .read_to_end(&mut content)
                .map_err(|e| BundleError::Archive(e.to_string()))?;
            if keep {
                files.insert(path, Bytes::new(content));
            }
        }
        Self::from_files(files)
    }

    /// A bundle from a directory: a checkout of the templates repository (`document-check`,
    /// local previews). Without `manifest.json` it is versioned `local`.
    ///
    /// # Errors
    ///
    /// When the directory cannot be read, is over the limits, or holds a bad manifest.
    pub fn from_dir(root: &Path) -> Result<Self, BundleError> {
        let mut files = BTreeMap::new();
        let mut total: u64 = 0;
        let mut pending = vec![root.to_path_buf()];
        while let Some(dir) = pending.pop() {
            let entries = std::fs::read_dir(&dir).map_err(|e| BundleError::Io(e.to_string()))?;
            for entry in entries {
                let entry = entry.map_err(|e| BundleError::Io(e.to_string()))?;
                let path = entry.path();
                let relative = path.strip_prefix(root).unwrap_or(&path);
                let Some(name) = normalize(relative) else {
                    continue;
                };
                let kind = entry
                    .file_type()
                    .map_err(|e| BundleError::Io(e.to_string()))?;
                if kind.is_dir() {
                    let top = name.split('/').next().unwrap_or_default();
                    if TOP_LEVEL.contains(&top) {
                        pending.push(path);
                    }
                    continue;
                }
                if !kind.is_file() || !(kept(&name) || name == "manifest.json") {
                    continue;
                }
                if files.len() >= MAX_FILES {
                    return Err(BundleError::TooLarge);
                }
                // Never more than the remaining budget plus one byte is read, even when the
                // file grows after its size was looked at.
                let remaining = MAX_EXTRACTED_BYTES.saturating_sub(total);
                let size = entry
                    .metadata()
                    .map_err(|e| BundleError::Io(e.to_string()))?
                    .len();
                if size > remaining {
                    return Err(BundleError::TooLarge);
                }
                let mut content = Vec::with_capacity(usize::try_from(size).unwrap_or(0));
                std::fs::File::open(&path)
                    .and_then(|file| file.take(remaining + 1).read_to_end(&mut content))
                    .map_err(|e| BundleError::Io(e.to_string()))?;
                total = total.saturating_add(content.len() as u64);
                if total > MAX_EXTRACTED_BYTES {
                    return Err(BundleError::TooLarge);
                }
                files.insert(name, Bytes::new(content));
            }
        }
        files.entry("manifest.json".to_string()).or_insert_with(|| {
            Bytes::new(br#"{"format": 1, "version": "local", "commit": null}"#.to_vec())
        });
        Self::from_files(files)
    }

    /// The copy of the templates compiled into the binary (`embedded/`), the fallback of the
    /// API until a bundle could be read from the bucket (MAIR-1275).
    #[must_use]
    pub fn embedded() -> Self {
        macro_rules! embedded {
            ($($path:literal),* $(,)?) => {{
                let mut files = BTreeMap::new();
                $(
                    files.insert(
                        $path.to_string(),
                        Bytes::new(include_bytes!(concat!("../embedded/", $path)).as_slice()),
                    );
                )*
                files
            }};
        }
        let files = embedded!(
            "manifest.json",
            "templates/attestation/template.typ",
            "templates/attestation/schema.json",
            "templates/attestation/example.json",
            "fonts/DejaVuSans.ttf",
            "fonts/DejaVuSans-Bold.ttf",
        );
        Self::from_files(files).expect("the embedded manifest is valid")
    }

    /// The bundle as a gzipped tar, the format [`Bundle::from_tar_gz`] reads.
    #[must_use]
    pub fn to_tar_gz(&self) -> Vec<u8> {
        let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        let mut tar = tar::Builder::new(encoder);
        for (path, content) in &self.files {
            let mut header = tar::Header::new_gnu();
            header.set_size(content.len() as u64);
            header.set_mode(0o644);
            header.set_mtime(0);
            header.set_cksum();
            tar.append_data(&mut header, path, content.as_slice())
                .expect("writing to memory cannot fail");
        }
        tar.into_inner()
            .and_then(flate2::write::GzEncoder::finish)
            .expect("writing to memory cannot fail")
    }

    /// `version` of the manifest (the release of the templates repository).
    #[must_use]
    pub fn version(&self) -> &str {
        &self.version
    }

    /// `commit` of the manifest, when it names one.
    #[must_use]
    pub fn commit(&self) -> Option<&str> {
        self.commit.as_deref()
    }

    /// A file by its path from the root of the bundle.
    #[must_use]
    pub fn file(&self, path: &str) -> Option<&Bytes> {
        self.files.get(path.trim_start_matches('/'))
    }

    /// Every file, by path.
    #[must_use]
    pub fn files(&self) -> &BTreeMap<String, Bytes> {
        &self.files
    }

    /// The documents of the bundle: every `templates/<document>/template.typ` whose name is a
    /// valid document name.
    #[must_use]
    pub fn documents(&self) -> Vec<String> {
        self.files
            .keys()
            .filter_map(|path| {
                let name = path
                    .strip_prefix("templates/")?
                    .strip_suffix("/template.typ")?;
                valid_document_name(name).then(|| name.to_string())
            })
            .collect()
    }

    /// Replaces or adds a file (tests, local previews).
    pub fn insert(&mut self, path: &str, content: impl Into<Vec<u8>>) {
        self.files.insert(
            path.trim_start_matches('/').to_string(),
            Bytes::new(content.into()),
        );
    }

    /// Removes a file (tests).
    pub fn remove(&mut self, path: &str) {
        self.files.remove(path.trim_start_matches('/'));
    }

    /// Sets the version of the manifest (tests, publication).
    pub fn set_version(&mut self, version: &str) {
        self.version = version.to_string();
        let manifest = serde_json::json!({
            "format": BUNDLE_FORMAT,
            "version": version,
            "commit": self.commit,
        });
        self.insert("manifest.json", manifest.to_string());
    }
}

/// `attestation`, `export-2026`: lowercase ASCII letters, digits and dashes.
#[must_use]
pub fn valid_document_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// A relative path made of plain components only, `/`-separated (`None` for `..`, an absolute
/// path or an empty one). A leading `./` is dropped.
fn normalize(path: &Path) -> Option<String> {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_str()?.to_string()),
            Component::CurDir => {}
            _ => return None,
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// Whether a file of the archive belongs to the bundle: the manifest and the three top-level
/// folders, hidden files left out.
fn kept(path: &str) -> bool {
    if path == "manifest.json" {
        return true;
    }
    let mut parts = path.split('/');
    let top = parts.next().unwrap_or_default();
    TOP_LEVEL.contains(&top) && !path.split('/').any(|part| part.starts_with('.'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tar_gz(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut tar = tar::Builder::new(encoder);
        for (path, content) in entries {
            let mut header = tar::Header::new_gnu();
            header.set_size(content.len() as u64);
            header.set_mode(0o644);
            // `set_path` refuses `..`: write the raw name to build a hostile archive.
            let name: &mut [u8] = &mut header.as_old_mut().name;
            name[..path.len()].copy_from_slice(path.as_bytes());
            header.set_cksum();
            tar.append(&header, *content).unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap()
    }

    const MANIFEST: &[u8] = br#"{"format": 1, "version": "1.2.0", "commit": "abc"}"#;

    #[test]
    fn the_embedded_bundle_holds_the_attestation() {
        let bundle = Bundle::embedded();
        assert_eq!(bundle.version(), "embedded");
        assert_eq!(bundle.documents(), vec!["attestation".to_string()]);
        assert!(bundle.file("/fonts/DejaVuSans.ttf").is_some());
    }

    #[test]
    fn a_bundle_survives_its_archive() {
        let mut bundle = Bundle::embedded();
        bundle.set_version("2.0.0");
        let read = Bundle::from_tar_gz(&bundle.to_tar_gz()).unwrap();
        assert_eq!(read.version(), "2.0.0");
        assert_eq!(
            read.files().keys().collect::<Vec<_>>(),
            bundle.files().keys().collect::<Vec<_>>()
        );
    }

    #[test]
    fn an_archive_reads_its_manifest_and_skips_other_folders() {
        let archive = tar_gz(&[
            ("manifest.json", MANIFEST),
            ("./templates/a/template.typ", b"Hello"),
            ("README.md", b"ignored"),
            ("templates/.hidden/template.typ", b"ignored"),
            ("templates/Bad_Name/template.typ", b"not a document"),
        ]);
        let bundle = Bundle::from_tar_gz(&archive).unwrap();
        assert_eq!(bundle.version(), "1.2.0");
        assert_eq!(bundle.commit(), Some("abc"));
        assert_eq!(bundle.documents(), vec!["a".to_string()]);
        assert!(bundle.file("README.md").is_none());
    }

    #[test]
    fn ignored_entries_do_not_count_as_files() {
        let names: Vec<String> = (1..MAX_FILES).map(|i| format!("assets/f{i}.txt")).collect();
        let mut entries: Vec<(&str, &[u8])> = vec![("manifest.json", MANIFEST)];
        entries.extend(names.iter().map(|n| (n.as_str(), &b"x"[..])));
        entries.push(("README.md", b"ignored"));
        let bundle = Bundle::from_tar_gz(&tar_gz(&entries)).unwrap();
        assert_eq!(bundle.files().len(), MAX_FILES);
        // One more kept file is one too many.
        entries.push(("assets/one-more.txt", b"x"));
        assert!(matches!(
            Bundle::from_tar_gz(&tar_gz(&entries)),
            Err(BundleError::TooLarge)
        ));
    }

    #[test]
    fn contents_up_to_the_limit_are_read_whatever_the_framing() {
        // The tar headers and padding come on top of the contents: a bundle whose contents
        // are exactly at the limit is still read whole.
        let asset = vec![0u8; usize::try_from(MAX_EXTRACTED_BYTES).unwrap() - MANIFEST.len()];
        let archive = tar_gz(&[("manifest.json", MANIFEST), ("assets/big.bin", &asset)]);
        let bundle = Bundle::from_tar_gz(&archive).unwrap();
        assert_eq!(
            bundle.file("assets/big.bin").map(|b| b.len()),
            Some(asset.len())
        );
        let over = tar_gz(&[
            ("manifest.json", MANIFEST),
            ("assets/big.bin", &asset),
            ("assets/x", b"x"),
        ]);
        assert!(matches!(
            Bundle::from_tar_gz(&over),
            Err(BundleError::TooLarge)
        ));
    }

    #[test]
    fn a_path_out_of_the_bundle_is_refused() {
        let archive = tar_gz(&[("manifest.json", MANIFEST), ("../etc/passwd", b"x")]);
        assert!(matches!(
            Bundle::from_tar_gz(&archive),
            Err(BundleError::UnsafeEntry(_))
        ));
    }

    #[test]
    fn a_link_is_refused() {
        let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut tar = tar::Builder::new(encoder);
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Symlink);
        header.set_size(0);
        tar.append_link(&mut header, "templates/a/template.typ", "/etc/passwd")
            .unwrap();
        let archive = tar.into_inner().unwrap().finish().unwrap();
        assert!(matches!(
            Bundle::from_tar_gz(&archive),
            Err(BundleError::UnsafeEntry(_))
        ));
    }

    #[test]
    fn a_manifest_is_required_and_of_the_known_format() {
        let archive = tar_gz(&[("templates/a/template.typ", b"x")]);
        assert!(matches!(
            Bundle::from_tar_gz(&archive),
            Err(BundleError::Manifest(_))
        ));
        let archive = tar_gz(&[("manifest.json", br#"{"format": 2, "version": "1.0.0"}"#)]);
        assert!(matches!(
            Bundle::from_tar_gz(&archive),
            Err(BundleError::Manifest(_))
        ));
    }

    #[test]
    fn garbage_is_not_a_bundle() {
        assert!(matches!(
            Bundle::from_tar_gz(b"not a gzip"),
            Err(BundleError::Archive(_))
        ));
    }

    #[test]
    fn document_names_are_kebab_case() {
        assert!(valid_document_name("attestation"));
        assert!(valid_document_name("export-2026"));
        for bad in ["", "-a", "A", "a_b", "a/b", "a.b"] {
            assert!(!valid_document_name(bad), "{bad}");
        }
    }
}
