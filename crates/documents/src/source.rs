//! Where the published bundle is read (MAIR-1274, MAIR-1275): one object of the templates
//! bucket of the instance, read with a read-only key. Only the refresh task reads it, never a
//! request.

use async_trait::async_trait;
use mairie360_api_lib::env_manager::get_env_var;
use s3::creds::Credentials;
use s3::error::S3Error;
use s3::{Bucket, Region};

use crate::bundle::MAX_BUNDLE_BYTES;

/// Object key of the bundle in the bucket, unless `DOCUMENT_TEMPLATES_OBJECT` names another.
pub const DEFAULT_OBJECT: &str = "templates/bundle.tar.gz";
/// Seconds between two reads of the bucket, unless `DOCUMENT_TEMPLATES_REFRESH_SECS` says
/// otherwise.
pub const DEFAULT_REFRESH_SECS: u64 = 300;
/// The shortest refresh interval accepted (a smaller value is raised to it).
pub const MIN_REFRESH_SECS: u64 = 10;

/// Why the bucket could not be read. The texts carry no URL nor key: the S3 client quotes the
/// signed request in its errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceError {
    /// Missing or invalid `DOCUMENT_TEMPLATES_*` setting.
    Config(String),
    /// The bucket did not answer, or answered an error.
    Unavailable(String),
    /// The object is over [`MAX_BUNDLE_BYTES`].
    TooLarge,
}

impl std::fmt::Display for SourceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SourceError::Config(e) => write!(f, "templates bucket configuration: {e}"),
            SourceError::Unavailable(e) => write!(f, "templates bucket unavailable: {e}"),
            SourceError::TooLarge => write!(f, "bundle over {MAX_BUNDLE_BYTES} bytes"),
        }
    }
}

impl std::error::Error for SourceError {}

/// The published bundle as read from the bucket.
#[derive(Debug, Clone)]
pub struct Fetched {
    /// Identifies the object version: an unchanged tag means an unchanged bundle.
    pub etag: Option<String>,
    pub bytes: Vec<u8>,
}

/// A place the published bundle is read from (the bucket, a fake in tests).
#[async_trait]
pub trait TemplateSource: Send + Sync {
    /// The tag of the current bundle, `None` when none is published yet. Cheap (`HEAD`).
    async fn etag(&self) -> Result<Option<String>, SourceError>;
    /// The current bundle, `None` when none is published yet.
    async fn fetch(&self) -> Result<Option<Fetched>, SourceError>;
}

/// Settings of the templates bucket (`DOCUMENT_TEMPLATES_*`).
#[derive(Clone, PartialEq, Eq)]
pub struct TemplatesConfig {
    pub bucket: String,
    pub region: String,
    pub endpoint: String,
    pub access_key: String,
    pub secret_key: String,
    pub object: String,
    pub refresh_secs: u64,
}

impl std::fmt::Debug for TemplatesConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TemplatesConfig")
            .field("bucket", &self.bucket)
            .field("region", &self.region)
            .field("endpoint", &self.endpoint)
            .field("object", &self.object)
            .field("refresh_secs", &self.refresh_secs)
            .finish_non_exhaustive()
    }
}

impl TemplatesConfig {
    /// The settings from the environment, `Ok(None)` when `DOCUMENT_TEMPLATES_BUCKET` is unset
    /// or empty: the API then renders with the templates of its binary only.
    ///
    /// `DOCUMENT_TEMPLATES_ENDPOINT` / `_REGION` default to `S3_ENDPOINT` / `S3_REGION` (same
    /// Object Storage); the key (`_ACCESS_KEY`, `_SECRET_KEY`) is the read-only key of the
    /// templates bucket, never the one of the course files.
    ///
    /// # Errors
    ///
    /// When the bucket is set without an endpoint, a region or a key.
    pub fn from_env() -> Result<Option<Self>, SourceError> {
        Self::from_lookup(get_env_var)
    }

    /// [`TemplatesConfig::from_env`] on another variable lookup (tests).
    ///
    /// # Errors
    ///
    /// See [`TemplatesConfig::from_env`].
    pub fn from_lookup(
        lookup: impl Fn(&str) -> Option<String>,
    ) -> Result<Option<Self>, SourceError> {
        let get = |name: &str| {
            lookup(name)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        let Some(bucket) = get("DOCUMENT_TEMPLATES_BUCKET") else {
            return Ok(None);
        };
        let required = |name: &str, fallback: Option<&str>| {
            get(name).or_else(|| fallback.and_then(get)).ok_or_else(|| {
                SourceError::Config(format!("{name} is required with DOCUMENT_TEMPLATES_BUCKET"))
            })
        };
        let refresh_secs = match get("DOCUMENT_TEMPLATES_REFRESH_SECS") {
            None => DEFAULT_REFRESH_SECS,
            Some(value) => value
                .parse::<u64>()
                .map_err(|_| {
                    SourceError::Config(
                        "DOCUMENT_TEMPLATES_REFRESH_SECS is not a number of seconds".to_string(),
                    )
                })?
                .max(MIN_REFRESH_SECS),
        };
        Ok(Some(Self {
            bucket,
            region: required("DOCUMENT_TEMPLATES_REGION", Some("S3_REGION"))?,
            endpoint: required("DOCUMENT_TEMPLATES_ENDPOINT", Some("S3_ENDPOINT"))?,
            access_key: required("DOCUMENT_TEMPLATES_ACCESS_KEY", None)?,
            secret_key: required("DOCUMENT_TEMPLATES_SECRET_KEY", None)?,
            object: get("DOCUMENT_TEMPLATES_OBJECT").unwrap_or_else(|| DEFAULT_OBJECT.to_string()),
            refresh_secs,
        }))
    }
}

/// The bundle object of the templates bucket.
pub struct S3TemplateSource {
    bucket: Box<Bucket>,
    object: String,
}

impl S3TemplateSource {
    /// The source of `config`. No network I/O.
    ///
    /// # Errors
    ///
    /// When the credentials or the region cannot be built.
    pub fn new(config: &TemplatesConfig) -> Result<Self, SourceError> {
        let credentials = Credentials::new(
            Some(&config.access_key),
            Some(&config.secret_key),
            None,
            None,
            None,
        )
        .map_err(|e| SourceError::Config(e.to_string()))?;
        let region = Region::Custom {
            region: config.region.clone(),
            endpoint: config.endpoint.clone(),
        };
        let mut bucket = Bucket::new(&config.bucket, region, credentials)
            .map_err(|e| SourceError::Config(e.to_string()))?
            .with_path_style();
        // A bucket that hangs must not hold the refresh task: the last bundle keeps serving.
        bucket.set_request_timeout(Some(std::time::Duration::from_secs(20)));
        Ok(Self {
            bucket,
            object: config.object.clone(),
        })
    }
}

fn unavailable(error: &S3Error) -> SourceError {
    // Never the error's text: it quotes the signed request URL.
    match error {
        S3Error::HttpFailWithBody(status, _) => {
            SourceError::Unavailable(format!("answered {status}"))
        }
        _ => SourceError::Unavailable("request failed".to_string()),
    }
}

#[async_trait]
impl TemplateSource for S3TemplateSource {
    async fn etag(&self) -> Result<Option<String>, SourceError> {
        match self.bucket.head_object(&self.object).await {
            Ok((head, 200)) => {
                let size = head
                    .content_length
                    .and_then(|l| u64::try_from(l).ok())
                    .unwrap_or(0);
                if size > MAX_BUNDLE_BYTES {
                    return Err(SourceError::TooLarge);
                }
                Ok(Some(head.e_tag.unwrap_or_default()))
            }
            Ok((_, 404)) | Err(S3Error::HttpFailWithBody(404, _)) => Ok(None),
            Ok((_, status)) => Err(SourceError::Unavailable(format!("HEAD answered {status}"))),
            Err(error) => Err(unavailable(&error)),
        }
    }

    async fn fetch(&self) -> Result<Option<Fetched>, SourceError> {
        // HEAD first: a bundle announced over the limit is not downloaded at all.
        let Some(etag) = self.etag().await? else {
            return Ok(None);
        };
        // Streamed, and bounded while reading: the object may have been replaced by a larger
        // one since the HEAD. The ETag is the HEAD's; a bundle replaced in between is read
        // again at the next refresh, its ETag having changed.
        let mut stream = match self.bucket.get_object_stream(&self.object).await {
            Ok(stream) => stream,
            Err(S3Error::HttpFailWithBody(404, _)) => return Ok(None),
            Err(error) => return Err(unavailable(&error)),
        };
        match stream.status_code {
            200 => {}
            404 => return Ok(None),
            status => return Err(SourceError::Unavailable(format!("GET answered {status}"))),
        }
        let bytes = read_bounded(&mut stream, MAX_BUNDLE_BYTES).await?;
        Ok(Some(Fetched {
            etag: Some(etag).filter(|e| !e.is_empty()),
            bytes,
        }))
    }
}

/// The body of `stream`, refused as soon as it goes over `limit` bytes.
async fn read_bounded<S, B, E>(stream: &mut S, limit: u64) -> Result<Vec<u8>, SourceError>
where
    S: futures_util::Stream<Item = Result<B, E>> + Unpin,
    B: AsRef<[u8]>,
{
    use futures_util::StreamExt;
    let mut bytes = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| SourceError::Unavailable("GET body failed".to_string()))?;
        if (bytes.len() + chunk.as_ref().len()) as u64 > limit {
            return Err(SourceError::TooLarge);
        }
        bytes.extend_from_slice(chunk.as_ref());
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn chunks(sizes: &[usize]) -> impl futures_util::Stream<Item = Result<Vec<u8>, ()>> + Unpin {
        futures_util::stream::iter(sizes.iter().map(|n| Ok(vec![7u8; *n])).collect::<Vec<_>>())
    }

    #[tokio::test]
    async fn a_body_within_the_limit_is_read_whole() {
        let bytes = read_bounded(&mut chunks(&[3, 4, 3]), 10).await;
        assert_eq!(bytes.map(|b| b.len()), Ok(10));
    }

    #[tokio::test]
    async fn a_body_over_the_limit_is_refused_while_reading() {
        assert_eq!(
            read_bounded(&mut chunks(&[6, 5, 1_000_000]), 10).await,
            Err(SourceError::TooLarge)
        );
    }

    #[tokio::test]
    async fn a_failed_body_is_unavailable() {
        let mut failing = futures_util::stream::iter(vec![Ok(vec![1u8]), Err(())]);
        assert!(matches!(
            read_bounded(&mut failing, 10).await,
            Err(SourceError::Unavailable(_))
        ));
    }

    fn lookup(vars: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let vars: HashMap<String, String> = vars
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        move |name| vars.get(name).cloned()
    }

    #[test]
    fn without_a_bucket_there_is_no_source() {
        assert_eq!(TemplatesConfig::from_lookup(lookup(&[])), Ok(None));
        assert_eq!(
            TemplatesConfig::from_lookup(lookup(&[("DOCUMENT_TEMPLATES_BUCKET", " ")])),
            Ok(None)
        );
    }

    #[test]
    fn the_bucket_defaults_to_the_object_storage_of_the_api() {
        let config = TemplatesConfig::from_lookup(lookup(&[
            ("DOCUMENT_TEMPLATES_BUCKET", "mairie360-templates-dev"),
            ("S3_ENDPOINT", "https://s3.fr-par.scw.cloud"),
            ("S3_REGION", "fr-par"),
            ("DOCUMENT_TEMPLATES_ACCESS_KEY", "SCWREAD"),
            ("DOCUMENT_TEMPLATES_SECRET_KEY", "secret"),
        ]))
        .unwrap()
        .unwrap();
        assert_eq!(config.endpoint, "https://s3.fr-par.scw.cloud");
        assert_eq!(config.region, "fr-par");
        assert_eq!(config.object, DEFAULT_OBJECT);
        assert_eq!(config.refresh_secs, DEFAULT_REFRESH_SECS);
        assert!(!format!("{config:?}").contains("secret"));
    }

    #[test]
    fn the_settings_of_the_templates_win_and_the_interval_has_a_floor() {
        let config = TemplatesConfig::from_lookup(lookup(&[
            ("DOCUMENT_TEMPLATES_BUCKET", "b"),
            ("DOCUMENT_TEMPLATES_ENDPOINT", "http://s3mock:9090"),
            ("DOCUMENT_TEMPLATES_REGION", "us-east-1"),
            ("S3_ENDPOINT", "https://elsewhere"),
            ("DOCUMENT_TEMPLATES_ACCESS_KEY", "a"),
            ("DOCUMENT_TEMPLATES_SECRET_KEY", "s"),
            ("DOCUMENT_TEMPLATES_OBJECT", "templates/other.tar.gz"),
            ("DOCUMENT_TEMPLATES_REFRESH_SECS", "1"),
        ]))
        .unwrap()
        .unwrap();
        assert_eq!(config.endpoint, "http://s3mock:9090");
        assert_eq!(config.object, "templates/other.tar.gz");
        assert_eq!(config.refresh_secs, MIN_REFRESH_SECS);
    }

    #[test]
    fn a_bucket_without_its_key_is_refused() {
        let error = TemplatesConfig::from_lookup(lookup(&[
            ("DOCUMENT_TEMPLATES_BUCKET", "b"),
            ("S3_ENDPOINT", "e"),
            ("S3_REGION", "r"),
        ]))
        .unwrap_err();
        assert!(error.to_string().contains("DOCUMENT_TEMPLATES_ACCESS_KEY"));
        let error = TemplatesConfig::from_lookup(lookup(&[
            ("DOCUMENT_TEMPLATES_BUCKET", "b"),
            ("S3_ENDPOINT", "e"),
            ("S3_REGION", "r"),
            ("DOCUMENT_TEMPLATES_ACCESS_KEY", "a"),
            ("DOCUMENT_TEMPLATES_SECRET_KEY", "s"),
            ("DOCUMENT_TEMPLATES_REFRESH_SECS", "soon"),
        ]))
        .unwrap_err();
        assert!(matches!(error, SourceError::Config(_)));
    }
}
