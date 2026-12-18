//! MAIR-1275, technical integration: the engine reads the templates of a real S3 bucket (Adobe
//! S3Mock, the fake bucket of the integration stack), renders with them, and keeps rendering with
//! them once the bucket is gone.

use std::time::Duration;

use documents::{
    Bundle, DocumentEngine, Origin, RefreshError, S3TemplateSource, SourceError, TemplatesConfig,
};
use mairie360_api_lib::test_setup::testcontainers::core::{ContainerPort, WaitFor};
use mairie360_api_lib::test_setup::testcontainers::runners::AsyncRunner;
use mairie360_api_lib::test_setup::testcontainers::{GenericImage, ImageExt};
use s3::creds::Credentials;
use s3::{Bucket, Region};

const BUCKET: &str = "mairie360-templates";

fn config(port: u16) -> TemplatesConfig {
    TemplatesConfig {
        bucket: BUCKET.to_string(),
        region: "us-east-1".to_string(),
        endpoint: format!("http://127.0.0.1:{port}"),
        access_key: "read-only".to_string(),
        secret_key: "read-only".to_string(),
        object: documents::source::DEFAULT_OBJECT.to_string(),
        refresh_secs: 3600,
    }
}

async fn publish(port: u16, bundle: &Bundle) {
    let credentials = Credentials::new(Some("ci"), Some("ci"), None, None, None).unwrap();
    let region = Region::Custom {
        region: "us-east-1".to_string(),
        endpoint: format!("http://127.0.0.1:{port}"),
    };
    let bucket = Bucket::new(BUCKET, region, credentials)
        .unwrap()
        .with_path_style();
    // S3Mock answers before its buckets exist: retry until the upload lands.
    for _ in 0..60 {
        if let Ok(response) = bucket
            .put_object(documents::source::DEFAULT_OBJECT, &bundle.to_tar_gz())
            .await
        {
            if response.status_code() == 200 {
                return;
            }
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    panic!("the fake bucket never took the bundle");
}

#[tokio::test]
async fn the_api_renders_with_the_bucket_and_keeps_its_templates_when_the_bucket_is_down() {
    let s3 = GenericImage::new("adobe/s3mock", "5.2.3")
        .with_exposed_port(ContainerPort::Tcp(9090))
        .with_wait_for(WaitFor::message_on_stdout("Started S3MockApplication"))
        .with_env_var("COM_ADOBE_TESTING_S3MOCK_STORE_INITIAL_BUCKETS", BUCKET)
        .with_env_var("initialBuckets", BUCKET)
        .start()
        .await
        .expect("S3Mock starts");
    let port = s3.get_host_port_ipv4(9090).await.unwrap();

    let mut bundle = Bundle::embedded();
    bundle.set_version("bucket-1");
    publish(port, &bundle).await;

    let contracts = mairie360_api::documents::contracts();
    let engine = DocumentEngine::start(&contracts, Some(config(port))).await;
    assert_eq!(
        engine.documents(),
        vec![(
            "attestation".to_string(),
            Origin::Bucket("bucket-1".to_string())
        )]
    );
    let sample = (contracts[0].sample)();
    let pdf = engine.render("attestation", &sample).unwrap();
    assert!(String::from_utf8_lossy(&pdf).contains("Mairie 360 - template attestation bucket-1"));

    // The bucket goes away: a refresh fails, the templates of the bucket keep serving.
    s3.stop_with_timeout(Some(0)).await.unwrap();
    let source = S3TemplateSource::new(&config(port)).unwrap();
    assert!(matches!(
        engine.refresh(&source).await,
        Err(RefreshError::Source(SourceError::Unavailable(_)))
    ));
    let pdf = engine.render("attestation", &sample).unwrap();
    assert!(String::from_utf8_lossy(&pdf).contains("Mairie 360 - template attestation bucket-1"));
}

#[tokio::test]
async fn an_unreachable_bucket_at_startup_leaves_the_embedded_templates() {
    // Nothing listens on this port: the startup read fails at once.
    let engine =
        DocumentEngine::start(&mairie360_api::documents::contracts(), Some(config(9))).await;
    assert_eq!(
        engine.documents(),
        vec![("attestation".to_string(), Origin::Embedded)]
    );
    assert!(engine
        .render(
            "attestation",
            &(mairie360_api::documents::contracts()[0].sample)()
        )
        .is_ok());
}
