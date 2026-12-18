//! MAIR-1275: the document engine serves its cache while the bucket fails, keeps a good template
//! over a broken one, refuses data outside the schema, and reads the bucket only when the bundle
//! changed.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use documents::{
    Bundle, Contract, DocumentEngine, Fetched, Origin, Refresh, RefreshError, RenderError,
    SourceError, TemplateSource,
};
use serde_json::{json, Value};

/// A bucket held in memory: its current bundle, whether it answers, how often it was read.
#[derive(Default)]
struct FakeBucket {
    state: Mutex<FakeState>,
}

#[derive(Default)]
struct FakeState {
    object: Option<(String, Vec<u8>)>,
    down: bool,
    fetches: usize,
}

impl FakeBucket {
    fn publish(&self, etag: &str, bundle: &Bundle) {
        self.state.lock().unwrap().object = Some((etag.to_string(), bundle.to_tar_gz()));
    }
    fn publish_bytes(&self, etag: &str, bytes: &[u8]) {
        self.state.lock().unwrap().object = Some((etag.to_string(), bytes.to_vec()));
    }
    fn set_down(&self, down: bool) {
        self.state.lock().unwrap().down = down;
    }
    fn fetches(&self) -> usize {
        self.state.lock().unwrap().fetches
    }
}

#[async_trait]
impl TemplateSource for FakeBucket {
    async fn etag(&self) -> Result<Option<String>, SourceError> {
        let state = self.state.lock().unwrap();
        if state.down {
            return Err(SourceError::Unavailable("connection refused".to_string()));
        }
        Ok(state.object.as_ref().map(|(etag, _)| etag.clone()))
    }

    async fn fetch(&self) -> Result<Option<Fetched>, SourceError> {
        let mut state = self.state.lock().unwrap();
        if state.down {
            return Err(SourceError::Unavailable("connection refused".to_string()));
        }
        state.fetches += 1;
        Ok(state.object.as_ref().map(|(etag, bytes)| Fetched {
            etag: Some(etag.clone()),
            bytes: bytes.clone(),
        }))
    }
}

/// What the API sends for one attestation (the contract of the server checks the real builder).
fn sample() -> Value {
    json!({
        "attestations": [{
            "first_name": "Anna",
            "last_name": "Иванова",
            "course_title": "Охрана труда",
            "category": "Sécurité",
            "completed_on": "01/02/2026",
            "duration": "2 h"
        }]
    })
}

const CONTRACTS: &[Contract] = &[Contract {
    document: "attestation",
    sample,
}];

/// The embedded bundle with a marker line added to the attestation.
fn bundle_saying(version: &str, marker: &str) -> Bundle {
    let mut bundle = Bundle::embedded();
    bundle.set_version(version);
    let source = String::from_utf8(
        bundle
            .file("templates/attestation/template.typ")
            .unwrap()
            .as_slice()
            .to_vec(),
    )
    .unwrap();
    bundle.insert(
        "templates/attestation/template.typ",
        format!("{source}\n#place(top + left, dx: 40pt, dy: 40pt)[{marker}]\n"),
    );
    bundle
}

fn first_page(engine: &DocumentEngine, data: &Value) -> Vec<String> {
    engine
        .template("attestation")
        .unwrap()
        .page_lines(data)
        .unwrap()
        .remove(0)
}

#[test]
fn the_embedded_attestation_renders_one_page_per_entry() {
    let engine = DocumentEngine::embedded(CONTRACTS);
    let example = engine.template("attestation").unwrap().example().clone();
    let pdf = engine.render("attestation", &example).unwrap();
    assert!(pdf.starts_with(b"%PDF-"));
    // The file names the template that produced it.
    assert!(String::from_utf8_lossy(&pdf).contains("Mairie 360 - template attestation embedded"));
    let pages = engine
        .template("attestation")
        .unwrap()
        .page_lines(&example)
        .unwrap();
    assert_eq!(pages.len(), 2);
    for expected in [
        "Attestation de formation",
        "Mairie 360 - E-learning",
        "Hélène Dupré",
        "Accueil du public (niveau 1)",
        "Catégorie : Relation usager",
        "Durée de la formation : 1 h 30 min",
        "Formation terminée le 09/03/2026",
        "Document généré automatiquement par la plateforme Mairie 360.",
    ] {
        assert!(
            pages[0].iter().any(|l| l == expected),
            "{expected}: {:?}",
            pages[0]
        );
    }
    assert!(
        pages[1].iter().any(|l| l == "Łukasz Kowalski"),
        "{:?}",
        pages[1]
    );
    assert!(
        !pages[1].iter().any(|l| l.starts_with("Catégorie")),
        "no category line without a category: {:?}",
        pages[1]
    );
    assert_eq!(
        engine.documents(),
        vec![("attestation".to_string(), Origin::Embedded)]
    );
}

#[test]
fn values_are_printed_as_text_never_run_as_typst() {
    let engine = DocumentEngine::embedded(CONTRACTS);
    let mut data = sample();
    data["attestations"][0]["course_title"] = json!("#panic(\"boom\") *gras* $x$");
    let lines = first_page(&engine, &data);
    assert!(
        lines.iter().any(|l| l == "#panic(\"boom\") *gras* $x$"),
        "{lines:?}"
    );
}

#[test]
fn data_outside_the_schema_is_refused_without_quoting_it() {
    let engine = DocumentEngine::embedded(CONTRACTS);
    let mut data = sample();
    data["attestations"][0]["completed_on"] = json!("2026-02-01 secret-marker");
    data["attestations"][0]["extra"] = json!("other-marker");
    let error = engine.render("attestation", &data).unwrap_err();
    match &error {
        RenderError::InvalidData { paths, version, .. } => {
            assert_eq!(version, "embedded");
            assert!(
                paths.contains(&"/attestations/0/completed_on".to_string()),
                "{paths:?}"
            );
        }
        other => panic!("{other:?}"),
    }
    let text = error.to_string();
    assert!(
        !text.contains("secret-marker") && !text.contains("other-marker"),
        "{text}"
    );
    assert!(matches!(
        engine.render("attestation", &json!({"attestations": []})),
        Err(RenderError::InvalidData { .. })
    ));
}

#[test]
fn an_unknown_document_is_an_error() {
    let engine = DocumentEngine::embedded(CONTRACTS);
    assert_eq!(
        engine.render("convocation", &json!({})),
        Err(RenderError::UnknownDocument("convocation".to_string()))
    );
}

#[tokio::test]
async fn a_published_bundle_replaces_the_embedded_template() {
    let engine = DocumentEngine::embedded(CONTRACTS);
    let bucket = FakeBucket::default();
    assert_eq!(engine.refresh(&bucket).await, Ok(Refresh::NothingPublished));

    bucket.publish("\"v2\"", &bundle_saying("2.0.0", "MARQUEUR-V2"));
    let Ok(Refresh::Loaded(report)) = engine.refresh(&bucket).await else {
        panic!("the bundle is read");
    };
    assert_eq!(report.version, "2.0.0");
    assert_eq!(report.loaded, vec!["attestation".to_string()]);
    assert!(report.is_clean(), "{report:?}");
    assert!(first_page(&engine, &sample())
        .iter()
        .any(|l| l == "MARQUEUR-V2"));
    assert_eq!(
        engine.documents(),
        vec![(
            "attestation".to_string(),
            Origin::Bucket("2.0.0".to_string())
        )]
    );
}

#[tokio::test]
async fn an_unchanged_bundle_is_not_read_again() {
    let engine = DocumentEngine::embedded(CONTRACTS);
    let bucket = FakeBucket::default();
    bucket.publish("\"v2\"", &bundle_saying("2.0.0", "MARQUEUR-V2"));
    assert!(matches!(
        engine.refresh(&bucket).await,
        Ok(Refresh::Loaded(_))
    ));
    assert_eq!(engine.refresh(&bucket).await, Ok(Refresh::Unchanged));
    assert_eq!(engine.refresh(&bucket).await, Ok(Refresh::Unchanged));
    assert_eq!(bucket.fetches(), 1);
    bucket.publish("\"v3\"", &bundle_saying("3.0.0", "MARQUEUR-V3"));
    assert!(matches!(
        engine.refresh(&bucket).await,
        Ok(Refresh::Loaded(_))
    ));
    assert_eq!(bucket.fetches(), 2);
    assert!(first_page(&engine, &sample())
        .iter()
        .any(|l| l == "MARQUEUR-V3"));
}

#[tokio::test]
async fn the_cache_keeps_serving_while_the_bucket_is_down() {
    let engine = DocumentEngine::embedded(CONTRACTS);
    let bucket = FakeBucket::default();
    bucket.publish("\"v2\"", &bundle_saying("2.0.0", "MARQUEUR-V2"));
    engine.refresh(&bucket).await.unwrap();

    bucket.set_down(true);
    bucket.publish("\"v3\"", &bundle_saying("3.0.0", "MARQUEUR-V3"));
    assert!(matches!(
        engine.refresh(&bucket).await,
        Err(RefreshError::Source(SourceError::Unavailable(_)))
    ));
    assert!(engine
        .render("attestation", &sample())
        .unwrap()
        .starts_with(b"%PDF-"));
    assert!(first_page(&engine, &sample())
        .iter()
        .any(|l| l == "MARQUEUR-V2"));

    // Back up: the bundle published meanwhile is taken.
    bucket.set_down(false);
    assert!(matches!(
        engine.refresh(&bucket).await,
        Ok(Refresh::Loaded(_))
    ));
    assert!(first_page(&engine, &sample())
        .iter()
        .any(|l| l == "MARQUEUR-V3"));
}

#[tokio::test]
async fn a_template_that_does_not_compile_keeps_the_previous_one() {
    let engine = DocumentEngine::embedded(CONTRACTS);
    let bucket = FakeBucket::default();
    bucket.publish("\"v2\"", &bundle_saying("2.0.0", "MARQUEUR-V2"));
    engine.refresh(&bucket).await.unwrap();

    let mut broken = bundle_saying("3.0.0", "MARQUEUR-V3");
    broken.insert(
        "templates/attestation/template.typ",
        "#let x = (\n= unclosed",
    );
    bucket.publish("\"v3\"", &broken);
    let Ok(Refresh::Loaded(report)) = engine.refresh(&bucket).await else {
        panic!("the bundle is read");
    };
    assert!(report.loaded.is_empty());
    assert_eq!(report.refused.len(), 1);
    assert!(
        report.refused[0].1.contains("does not compile"),
        "{report:?}"
    );
    assert!(first_page(&engine, &sample())
        .iter()
        .any(|l| l == "MARQUEUR-V2"));
    // The broken bundle is not read again until a new one is published.
    assert_eq!(engine.refresh(&bucket).await, Ok(Refresh::Unchanged));
}

#[tokio::test]
async fn a_template_incompatible_with_the_data_of_the_api_is_refused() {
    let engine = DocumentEngine::embedded(CONTRACTS);
    let bucket = FakeBucket::default();
    let mut bundle = bundle_saying("2.0.0", "MARQUEUR-V2");
    // A schema asking for a field the API does not send: its example follows it, the sample of
    // the API does not.
    let schema = json!({
        "type": "object",
        "required": ["attestations", "signature"],
        "properties": { "signature": { "type": "string" } }
    });
    bundle.insert("templates/attestation/schema.json", schema.to_string());
    let mut example: Value = serde_json::from_slice(
        bundle
            .file("templates/attestation/example.json")
            .unwrap()
            .as_slice(),
    )
    .unwrap();
    example["signature"] = json!("Le maire");
    bundle.insert("templates/attestation/example.json", example.to_string());
    bucket.publish("\"v2\"", &bundle);
    let Ok(Refresh::Loaded(report)) = engine.refresh(&bucket).await else {
        panic!("the bundle is read");
    };
    assert_eq!(report.refused.len(), 1, "{report:?}");
    assert!(report.refused[0].1.contains("/"), "{report:?}");
    assert_eq!(
        engine.documents(),
        vec![("attestation".to_string(), Origin::Embedded)]
    );
}

#[tokio::test]
async fn an_example_outside_its_schema_is_refused() {
    let engine = DocumentEngine::embedded(CONTRACTS);
    let bucket = FakeBucket::default();
    let mut bundle = bundle_saying("2.0.0", "MARQUEUR-V2");
    bundle.insert(
        "templates/attestation/example.json",
        json!({"attestations": [{"first_name": "A"}]}).to_string(),
    );
    bucket.publish("\"v2\"", &bundle);
    let Ok(Refresh::Loaded(report)) = engine.refresh(&bucket).await else {
        panic!("the bundle is read");
    };
    assert!(report.refused[0].1.contains("schema"), "{report:?}");
    assert_eq!(engine.documents()[0].1, Origin::Embedded);
}

#[tokio::test]
async fn a_bundle_without_a_document_of_the_api_keeps_the_embedded_one() {
    let engine = DocumentEngine::embedded(CONTRACTS);
    let bucket = FakeBucket::default();
    let mut bundle = Bundle::embedded();
    bundle.set_version("2.0.0");
    for file in ["template.typ", "schema.json", "example.json"] {
        bundle.remove(&format!("templates/attestation/{file}"));
    }
    bucket.publish("\"v2\"", &bundle);
    let Ok(Refresh::Loaded(report)) = engine.refresh(&bucket).await else {
        panic!("the bundle is read");
    };
    assert_eq!(report.missing, vec!["attestation".to_string()]);
    assert!(engine.render("attestation", &sample()).is_ok());
}

#[tokio::test]
async fn a_template_cannot_read_outside_its_bundle() {
    let engine = DocumentEngine::embedded(CONTRACTS);
    let bucket = FakeBucket::default();
    for (etag, line) in [
        ("\"a\"", "#read(\"/../../etc/passwd\")"),
        ("\"b\"", "#import \"@preview/example:0.1.0\": *"),
        ("\"c\"", "#datetime.today()"),
    ] {
        let mut bundle = bundle_saying("2.0.0", "MARQUEUR");
        bundle.insert(
            "templates/attestation/template.typ",
            format!("{line}\nBonjour"),
        );
        bucket.publish(etag, &bundle);
        let Ok(Refresh::Loaded(report)) = engine.refresh(&bucket).await else {
            panic!("the bundle is read");
        };
        assert_eq!(report.refused.len(), 1, "{line}: {report:?}");
    }
    assert_eq!(engine.documents()[0].1, Origin::Embedded);
}

#[tokio::test]
async fn a_template_reads_the_shared_assets_and_imports_of_its_bundle() {
    let engine = DocumentEngine::embedded(&[]);
    let bucket = FakeBucket::default();
    let mut bundle = bundle_saying("2.0.0", "x");
    bundle.insert(
        "assets/common.typ",
        "#let signature = [Le service formation]",
    );
    bundle.insert("assets/note.txt", "Texte partagé");
    bundle.insert(
        "templates/attestation/template.typ",
        "#import \"/assets/common.typ\": signature\n#signature\n\n#read(\"/assets/note.txt\")\n",
    );
    bucket.publish("\"v2\"", &bundle);
    let Ok(Refresh::Loaded(report)) = engine.refresh(&bucket).await else {
        panic!("the bundle is read");
    };
    assert!(report.is_clean(), "{report:?}");
    let lines = first_page(&engine, &sample());
    assert!(
        lines.contains(&"Le service formation".to_string()),
        "{lines:?}"
    );
    assert!(lines.contains(&"Texte partagé".to_string()), "{lines:?}");
}

#[tokio::test]
async fn a_broken_archive_keeps_the_templates_in_use_and_is_not_read_again() {
    let engine = DocumentEngine::embedded(CONTRACTS);
    let bucket = FakeBucket::default();
    bucket.publish_bytes("\"bad\"", b"not a gzip");
    assert!(matches!(
        engine.refresh(&bucket).await,
        Err(RefreshError::Bundle(_))
    ));
    assert_eq!(engine.refresh(&bucket).await, Ok(Refresh::Unchanged));
    assert!(engine.render("attestation", &sample()).is_ok());
}

#[tokio::test]
async fn the_background_task_picks_a_new_bundle_up_without_a_restart() {
    let engine = Arc::new(DocumentEngine::embedded(CONTRACTS));
    let bucket = Arc::new(FakeBucket::default());
    engine
        .clone()
        .spawn_refresh(bucket.clone(), std::time::Duration::from_millis(50));
    bucket.publish("\"v2\"", &bundle_saying("2.0.0", "MARQUEUR-V2"));
    for _ in 0..100 {
        if engine.documents()[0].1 == Origin::Bucket("2.0.0".to_string()) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("the refresh task never read the bundle");
}

#[test]
fn the_shared_embedded_engine_is_built_once() {
    assert!(Arc::ptr_eq(
        &DocumentEngine::shared_embedded(),
        &DocumentEngine::shared_embedded()
    ));
}

/// A checkout of mairie360/Templates reads like its archive: only `templates/`, `fonts/` and
/// `assets/`, never `.git` or the README. In the target directory of cargo, not the shared
/// temporary one.
#[test]
fn a_directory_reads_like_a_bundle() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("documents-bundle-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("templates/a")).unwrap();
    std::fs::create_dir_all(dir.join(".git")).unwrap();
    std::fs::write(dir.join("templates/a/template.typ"), "Hello").unwrap();
    std::fs::write(dir.join(".git/config"), "ignored").unwrap();
    std::fs::write(dir.join("README.md"), "ignored").unwrap();
    let bundle = Bundle::from_dir(&dir).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(bundle.version(), "local");
    assert_eq!(bundle.documents(), vec!["a".to_string()]);
    assert_eq!(bundle.files().len(), 2);
}

#[test]
fn a_directory_file_over_the_budget_is_refused_without_being_read() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("documents-bundle-large-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("assets")).unwrap();
    // A sparse file: refused on its size, before any of it is read.
    std::fs::File::create(dir.join("assets/huge.bin"))
        .unwrap()
        .set_len(documents::bundle::MAX_EXTRACTED_BYTES + 1)
        .unwrap();
    let result = Bundle::from_dir(&dir);
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(matches!(
        result,
        Err(documents::bundle::BundleError::TooLarge)
    ));
}
