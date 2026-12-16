//! Tests unitaires du module `src/storage/` — aucun accès réseau : la signature
//! d'une URL presignée S3 est purement locale.

use std::sync::Mutex;

use elearning_api::storage::file_storage::{mime_for, FileStorage, S3FileStorage, StorageError};

// ---------------------------------------------------------------------------
// mime_for
// ---------------------------------------------------------------------------

#[test]
fn mime_for_maps_known_types() {
    assert_eq!(mime_for("pdf"), "application/pdf");
    assert_eq!(mime_for("video"), "video/mp4");
    assert_eq!(mime_for("something-else"), "application/octet-stream");
}

#[test]
fn storage_error_displays_context() {
    assert_eq!(
        StorageError::Config("boom".into()).to_string(),
        "file storage misconfigured: boom"
    );
    assert_eq!(
        StorageError::Presign("boom".into()).to_string(),
        "could not presign object URL: boom"
    );
}

#[tokio::test]
#[serial_test::serial]
async fn from_env_reads_s3_variables() {
    // SAFETY: `#[serial]` keeps env-mutating tests from overlapping.
    for (k, v) in [
        ("S3_BUCKET", "mairie360-elearning"),
        ("S3_REGION", "fr-par"),
        ("S3_ENDPOINT", "https://s3.fr-par.scw.cloud"),
        ("S3_ACCESS_KEY", "SCWXXXXXXXXXXXXXXXXX"),
        ("S3_SECRET_KEY", "00000000-0000-0000-0000-000000000000"),
        ("S3_PRESIGN_TTL_SECS", "120"),
    ] {
        std::env::set_var(k, v);
    }

    let storage = S3FileStorage::from_env().expect("builds from env");
    let url = storage
        .presigned_view_url("courses/1/guide.pdf", "application/pdf")
        .await
        .expect("presign");
    assert!(url.contains("X-Amz-Expires=120"));

    for k in [
        "S3_BUCKET",
        "S3_REGION",
        "S3_ENDPOINT",
        "S3_ACCESS_KEY",
        "S3_SECRET_KEY",
        "S3_PRESIGN_TTL_SECS",
    ] {
        std::env::remove_var(k);
    }
}

// ---------------------------------------------------------------------------
// MockFileStorage — double de test réutilisable
// ---------------------------------------------------------------------------

/// Records every `(key, content_type)` it is asked to sign and hands back a
/// canned URL, so callers can be tested without an S3 bucket.
struct MockFileStorage {
    calls: Mutex<Vec<(String, String)>>,
    url: String,
}

impl MockFileStorage {
    fn new(url: &str) -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            url: url.to_string(),
        }
    }
}

#[async_trait::async_trait]
impl FileStorage for MockFileStorage {
    async fn presigned_view_url(
        &self,
        key: &str,
        content_type: &str,
    ) -> Result<String, StorageError> {
        self.calls
            .lock()
            .unwrap()
            .push((key.to_string(), content_type.to_string()));
        Ok(self.url.clone())
    }
}

#[tokio::test]
async fn mock_records_call_and_returns_url() {
    let storage = MockFileStorage::new("https://example.test/canned");

    let url = storage
        .presigned_view_url("courses/1/guide.pdf", "application/pdf")
        .await
        .expect("mock never fails");

    assert_eq!(url, "https://example.test/canned");
    assert_eq!(
        *storage.calls.lock().unwrap(),
        vec![(
            "courses/1/guide.pdf".to_string(),
            "application/pdf".to_string()
        )]
    );
}

// ---------------------------------------------------------------------------
// S3FileStorage — signature réelle, hors-ligne
// ---------------------------------------------------------------------------

#[tokio::test]
async fn s3_presign_is_offline_and_inline() {
    let storage = S3FileStorage::new(
        "mairie360-elearning",
        "fr-par",
        "https://s3.fr-par.scw.cloud",
        "SCWXXXXXXXXXXXXXXXXX",
        "00000000-0000-0000-0000-000000000000",
        900,
    )
    .expect("client builds from static credentials");

    let url = storage
        .presigned_view_url("courses/1/modules/2/guide.pdf", "application/pdf")
        .await
        .expect("presigning is a local computation");

    assert!(url.starts_with("https://s3.fr-par.scw.cloud/mairie360-elearning/"));
    assert!(url.contains("courses/1/modules/2/guide.pdf"));
    assert!(url.contains("X-Amz-Signature="));
    assert!(url.contains("X-Amz-Expires=900"));
    assert!(url.contains("response-content-disposition=inline"));
    assert!(!url.contains("attachment"));
    assert!(url.contains("response-content-type=application%2Fpdf"));
}

// ---------------------------------------------------------------------------
// object_size (MAIR-1322): HEAD against a fake bucket
// ---------------------------------------------------------------------------

/// Key whose file name stands for personal data: it must never reach an error (MAIR-290).
const MARKED_KEY: &str = "formations/pdf/0b7c/Jane_Doe_contract.pdf";

/// Answers every connection with `response`, as a bucket would answer a HEAD.
async fn fake_bucket(response: &'static str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut request = [0_u8; 4096];
            let _ = socket.read(&mut request).await;
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.shutdown().await;
        }
    });
    format!("http://{address}")
}

fn storage_on(endpoint: &str) -> S3FileStorage {
    S3FileStorage::new(
        "mairie360-elearning",
        "fr-par",
        endpoint,
        "SCWXXXXXXXXXXXXXXXXX",
        "00000000-0000-0000-0000-000000000000",
        900,
    )
    .expect("client builds from static credentials")
}

#[tokio::test]
async fn mair_1322_object_size_reads_the_size_of_the_head() {
    let endpoint =
        fake_bucket("HTTP/1.1 200 OK\r\nContent-Length: 1024\r\nConnection: close\r\n\r\n").await;
    let size = storage_on(&endpoint).object_size(MARKED_KEY).await;
    assert_eq!(size, Ok(Some(1024)));
}

#[tokio::test]
async fn mair_1322_a_head_without_a_size_is_an_error_not_an_empty_file() {
    let endpoint = fake_bucket("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n").await;
    let error = storage_on(&endpoint)
        .object_size(MARKED_KEY)
        .await
        .expect_err("an unknown size is not a size of 0");
    assert!(matches!(error, StorageError::Unavailable(_)), "{error}");
}

#[tokio::test]
async fn mair_1322_a_storage_error_never_names_the_file() {
    // A port nobody listens on: the S3 client fails before any answer, quoting its URL.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    let unreachable = storage_on(&endpoint)
        .object_size(MARKED_KEY)
        .await
        .unwrap_err();
    let failing =
        fake_bucket("HTTP/1.1 500 Internal Server Error\r\nConnection: close\r\n\r\n").await;
    let refused = storage_on(&failing)
        .object_size(MARKED_KEY)
        .await
        .unwrap_err();
    for error in [unreachable, refused] {
        let text = format!("{error} {error:?}");
        assert!(!text.contains("Jane_Doe"), "{text}");
        assert!(!text.contains("formations/pdf"), "{text}");
    }
}
