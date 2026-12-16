//! Object storage of the API: the Scaleway S3 bucket that holds the course files of the
//! e-learning module (`formations/` prefix) and the attachments of the messages (`messages/`).
//!
//! The bucket is private and the API never relays a file: it signs short-lived URLs instead.
//! A presigned `PUT` lets the browser send a file straight to the bucket, bound to its content
//! type and size; [`FileStorage::object_size`] then checks the object really arrived before the
//! key is recorded. A presigned `GET` lets a reader open the file, either inline
//! ([`FileStorage::presigned_view_url`]) or as a download under its own name
//! ([`FileStorage::presigned_download_url`]).

use std::collections::HashMap;

use s3::creds::Credentials;
use s3::error::S3Error;
use s3::{Bucket, Region};

use mairie360_api_lib::env_manager::{get_critical_env_var, get_env_var};

/// Default lifetime of a presigned URL when `S3_PRESIGN_TTL_SECS` is unset.
const DEFAULT_PRESIGN_TTL_SECS: u32 = 900;

/// Anything that can hand out a viewable URL for a stored object.
#[async_trait::async_trait]
pub trait FileStorage: Send + Sync {
    /// Returns a URL that renders the object at `key` inline in a browser.
    ///
    /// `content_type` is forced onto the response (`response-content-type`) so
    /// the object is served with the right MIME regardless of what was set at
    /// upload time.
    async fn presigned_view_url(
        &self,
        key: &str,
        content_type: &str,
    ) -> Result<String, StorageError>;

    /// Returns a URL the browser `PUT`s the object at `key` to. The URL is only valid
    /// with the given `Content-Type` and `Content-Length` headers, which are signed.
    async fn presigned_upload_url(
        &self,
        key: &str,
        content_type: &str,
        size_bytes: u64,
    ) -> Result<String, StorageError> {
        let _ = (key, content_type, size_bytes);
        Err(StorageError::Config(
            "uploads are not supported".to_string(),
        ))
    }

    /// Returns a URL that downloads the object at `key` as `file_name`
    /// (`Content-Disposition: attachment`), served with `content_type`.
    async fn presigned_download_url(
        &self,
        key: &str,
        content_type: &str,
        file_name: &str,
    ) -> Result<String, StorageError> {
        let _ = (key, content_type, file_name);
        Err(StorageError::Config(
            "downloads are not supported".to_string(),
        ))
    }

    /// The size in bytes of the object at `key`, `None` when there is no such object.
    async fn object_size(&self, key: &str) -> Result<Option<u64>, StorageError> {
        let _ = key;
        Err(StorageError::Config(
            "uploads are not supported".to_string(),
        ))
    }

    /// Lifetime, in seconds, of the URLs this storage signs.
    fn presign_ttl_secs(&self) -> u32 {
        DEFAULT_PRESIGN_TTL_SECS
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StorageError {
    /// The S3 client could not be built (bad credentials, bad region, …).
    Config(String),
    /// Signing the URL failed.
    Presign(String),
    /// The bucket could not be read (network, credentials, ...).
    Unavailable(String),
}

impl std::fmt::Display for StorageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StorageError::Config(msg) => write!(f, "file storage misconfigured: {msg}"),
            StorageError::Presign(msg) => write!(f, "could not presign object URL: {msg}"),
            StorageError::Unavailable(msg) => write!(f, "file storage unavailable: {msg}"),
        }
    }
}

impl std::error::Error for StorageError {}

/// [`FileStorage`] backed by an S3-compatible bucket (Scaleway Object Storage).
pub struct S3FileStorage {
    bucket: Box<Bucket>,
    ttl_secs: u32,
}

impl S3FileStorage {
    /// Builds the client from explicit settings. No network I/O.
    pub fn new(
        bucket: &str,
        region: &str,
        endpoint: &str,
        access_key: &str,
        secret_key: &str,
        ttl_secs: u32,
    ) -> Result<Self, StorageError> {
        let credentials = Credentials::new(Some(access_key), Some(secret_key), None, None, None)
            .map_err(|e| StorageError::Config(e.to_string()))?;
        let region = Region::Custom {
            region: region.to_string(),
            endpoint: endpoint.to_string(),
        };
        // `with_path_style` keeps the bucket in the path (`<endpoint>/<bucket>/<key>`);
        // Scaleway supports both, path-style avoids DNS/vhost surprises.
        let bucket = Bucket::new(bucket, region, credentials)
            .map_err(|e| StorageError::Config(e.to_string()))?
            .with_path_style();
        Ok(Self { bucket, ttl_secs })
    }

    /// Builds the client from the `S3_*` environment variables.
    ///
    /// Panics (like the rest of the config, via `get_critical_env_var`) if a
    /// required variable is missing. `S3_PRESIGN_TTL_SECS` is optional.
    pub fn from_env() -> Result<Self, StorageError> {
        let ttl_secs = get_env_var("S3_PRESIGN_TTL_SECS")
            .and_then(|v| v.parse().ok())
            .unwrap_or(DEFAULT_PRESIGN_TTL_SECS);
        Self::new(
            &get_critical_env_var("S3_BUCKET"),
            &get_critical_env_var("S3_REGION"),
            &get_critical_env_var("S3_ENDPOINT"),
            &get_critical_env_var("S3_ACCESS_KEY"),
            &get_critical_env_var("S3_SECRET_KEY"),
            ttl_secs,
        )
    }
}

#[async_trait::async_trait]
impl FileStorage for S3FileStorage {
    async fn presigned_view_url(
        &self,
        key: &str,
        content_type: &str,
    ) -> Result<String, StorageError> {
        let mut queries = HashMap::new();
        queries.insert(
            "response-content-disposition".to_string(),
            "inline".to_string(),
        );
        queries.insert(
            "response-content-type".to_string(),
            content_type.to_string(),
        );
        self.bucket
            .presign_get(key, self.ttl_secs, Some(queries))
            .await
            .map_err(|e| StorageError::Presign(e.to_string()))
    }

    async fn presigned_download_url(
        &self,
        key: &str,
        content_type: &str,
        file_name: &str,
    ) -> Result<String, StorageError> {
        let mut queries = HashMap::new();
        queries.insert(
            "response-content-disposition".to_string(),
            attachment_disposition(file_name),
        );
        queries.insert(
            "response-content-type".to_string(),
            content_type.to_string(),
        );
        self.bucket
            .presign_get(key, self.ttl_secs, Some(queries))
            .await
            .map_err(|e| StorageError::Presign(e.to_string()))
    }

    async fn presigned_upload_url(
        &self,
        key: &str,
        content_type: &str,
        size_bytes: u64,
    ) -> Result<String, StorageError> {
        let mut headers = http::HeaderMap::new();
        let content_type = http::HeaderValue::from_str(content_type)
            .map_err(|e| StorageError::Presign(e.to_string()))?;
        headers.insert(http::header::CONTENT_TYPE, content_type);
        headers.insert(
            http::header::CONTENT_LENGTH,
            http::HeaderValue::from(size_bytes),
        );
        self.bucket
            .presign_put(key, self.ttl_secs, Some(headers), None)
            .await
            .map_err(|e| StorageError::Presign(e.to_string()))
    }

    async fn object_size(&self, key: &str) -> Result<Option<u64>, StorageError> {
        // The errors carry no client text: the S3 client quotes the request URL, which holds the
        // key and so the name of the uploaded file (MAIR-290).
        match self.bucket.head_object(key).await {
            Ok((head, 200)) => head
                .content_length
                .and_then(|length| u64::try_from(length).ok())
                .map(Some)
                .ok_or_else(|| StorageError::Unavailable("HEAD gave no usable size".to_string())),
            Ok((_, 404)) | Err(S3Error::HttpFailWithBody(404, _)) => Ok(None),
            Ok((_, status)) => Err(StorageError::Unavailable(format!("HEAD answered {status}"))),
            Err(S3Error::HttpFailWithBody(status, _)) => {
                Err(StorageError::Unavailable(format!("HEAD answered {status}")))
            }
            Err(_) => Err(StorageError::Unavailable("HEAD request failed".to_string())),
        }
    }

    fn presign_ttl_secs(&self) -> u32 {
        self.ttl_secs
    }
}

/// `Content-Disposition` of a download named `file_name`: an ASCII `filename` every browser
/// reads (anything outside printable ASCII, quotes and backslashes become `_`) and the exact
/// name as an RFC 5987 `filename*` (UTF-8, percent-encoded), which browsers prefer.
pub fn attachment_disposition(file_name: &str) -> String {
    let fallback: String = file_name
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() && c != '"' && c != '\\' || c == ' ' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let mut encoded = String::with_capacity(file_name.len() * 3);
    for byte in file_name.bytes() {
        if byte.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    format!("attachment; filename=\"{fallback}\"; filename*=UTF-8''{encoded}")
}

#[cfg(test)]
mod tests {
    use super::attachment_disposition;

    #[test]
    fn mair_1321_a_french_name_is_downloaded_under_its_own_name() {
        assert_eq!(
            attachment_disposition("Compte rendu été.pdf"),
            "attachment; filename=\"Compte rendu _t_.pdf\"; filename*=UTF-8''Compte%20rendu%20%C3%A9t%C3%A9.pdf"
        );
    }

    #[test]
    fn mair_1321_quotes_and_backslashes_cannot_break_the_header() {
        let header = attachment_disposition("a\"b\\c;.txt");
        assert!(header
            .starts_with("attachment; filename=\"a_b_c;.txt\"; filename*=UTF-8''a%22b%5Cc%3B.txt"));
    }
}
