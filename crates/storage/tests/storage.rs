//! Tests of the object storage: presigning is a local computation, and `object_size` is played
//! against a fake bucket on a local socket.

use std::sync::Mutex;

use object_storage::{FileStorage, S3FileStorage, StorageError};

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

// ---------------------------------------------------------------------------
// The other presigned URLs, the defaults of the trait and the other HEAD answers
// ---------------------------------------------------------------------------

fn offline_storage() -> S3FileStorage {
    S3FileStorage::new(
        "mairie360-elearning",
        "fr-par",
        "https://s3.fr-par.scw.cloud",
        "SCWXXXXXXXXXXXXXXXXX",
        "00000000-0000-0000-0000-000000000000",
        600,
    )
    .expect("client builds from static credentials")
}

#[tokio::test]
async fn mair_1321_the_download_url_names_the_file() {
    let storage = offline_storage();
    let url = storage
        .presigned_download_url("messages/7/0b7c", "application/pdf", "Compte rendu.pdf")
        .await
        .expect("presigning is a local computation");
    assert!(url.contains("messages/7/0b7c"));
    assert!(url.contains("response-content-disposition=attachment"));
    assert!(url.contains("X-Amz-Expires=600"));
    assert_eq!(storage.presign_ttl_secs(), 600);
}

#[tokio::test]
async fn mair_1322_the_upload_url_signs_the_type_and_the_size() {
    let storage = offline_storage();
    let url = storage
        .presigned_upload_url("formations/pdf/0b7c/guide.pdf", "application/pdf", 1024)
        .await
        .expect("presigning is a local computation");
    assert!(url.contains("formations/pdf/0b7c/guide.pdf"));
    assert!(url.contains("X-Amz-SignedHeaders="));
    assert!(url.to_lowercase().contains("content-length"));
    // A content type a header cannot carry is refused before anything is signed.
    let refused = storage
        .presigned_upload_url("formations/pdf/0b7c/guide.pdf", "bad\ntype", 1024)
        .await
        .unwrap_err();
    assert!(matches!(refused, StorageError::Presign(_)), "{refused}");
}

#[tokio::test]
async fn a_storage_without_uploads_refuses_them_by_default() {
    let storage = MockFileStorage::new("https://example.test/canned");
    assert!(matches!(
        storage
            .presigned_upload_url("k", "application/pdf", 1)
            .await,
        Err(StorageError::Config(_))
    ));
    assert!(matches!(
        storage
            .presigned_download_url("k", "application/pdf", "f.pdf")
            .await,
        Err(StorageError::Config(_))
    ));
    assert!(matches!(
        storage.object_size("k").await,
        Err(StorageError::Config(_))
    ));
    assert_eq!(storage.presign_ttl_secs(), 900);
    assert_eq!(
        StorageError::Unavailable("boom".into()).to_string(),
        "file storage unavailable: boom"
    );
}

#[tokio::test]
async fn mair_1322_a_missing_object_has_no_size() {
    let endpoint =
        fake_bucket("HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await;
    assert_eq!(
        storage_on(&endpoint).object_size(MARKED_KEY).await,
        Ok(None)
    );
}
