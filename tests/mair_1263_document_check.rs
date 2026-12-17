//! MAIR-1263: `mairie360-api document-check`, a subcommand of the API binary, checks a bundle of document templates
//! like the API before serving it: the CI of mairie360/Templates refuses a broken template, one
//! whose example leaves its schema, one that refuses the data of the API, and a bundle without a
//! document the API renders.

use std::path::{Path, PathBuf};
use std::process::Command;

use documents::Bundle;

fn scratch(name: &str) -> PathBuf {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("document-check-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn check(args: &[&Path]) -> (i32, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_mairie360_api"))
        .arg("document-check")
        .args(args)
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    (output.status.code().unwrap_or(-1), text)
}

fn archive(dir: &Path, bundle: &Bundle) -> PathBuf {
    let path = dir.join("bundle.tar.gz");
    std::fs::write(&path, bundle.to_tar_gz()).unwrap();
    path
}

/// The embedded bundle written out like a checkout of the templates repository.
fn checkout(dir: &Path) {
    for (path, content) in Bundle::embedded().files() {
        if path == "manifest.json" {
            continue;
        }
        let target = dir.join(path);
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(target, content.as_slice()).unwrap();
    }
}

#[test]
fn the_embedded_templates_pass_and_previews_are_written() {
    let dir = scratch("ok");
    let mut bundle = Bundle::embedded();
    bundle.set_version("1.4.0");
    let out = dir.join("out");
    let (code, text) = check(&[&archive(&dir, &bundle), Path::new("--out"), &out]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("bundle 1.4.0"), "{text}");
    assert!(text.contains("ok       attestation"), "{text}");
    for file in ["attestation.example.pdf", "attestation.api.pdf"] {
        assert!(
            std::fs::read(out.join(file)).unwrap().starts_with(b"%PDF-"),
            "{file}"
        );
    }
}

#[test]
fn a_checkout_of_the_repository_is_checked_like_its_archive() {
    let dir = scratch("dir");
    checkout(&dir);
    std::fs::write(dir.join("README.md"), "ignored").unwrap();
    let (code, text) = check(&[&dir]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("bundle local"), "{text}");
}

#[test]
fn a_broken_template_fails_the_check() {
    let dir = scratch("broken");
    let mut bundle = Bundle::embedded();
    bundle.insert("templates/attestation/template.typ", "#let x = (");
    let (code, text) = check(&[&archive(&dir, &bundle)]);
    assert_eq!(code, 1, "{text}");
    assert!(
        text.contains("REFUSED  attestation: does not compile"),
        "{text}"
    );
}

#[test]
fn an_example_outside_its_schema_fails_the_check() {
    let dir = scratch("example");
    let mut bundle = Bundle::embedded();
    bundle.insert(
        "templates/attestation/example.json",
        r#"{"attestations": [{"first_name": "A"}]}"#,
    );
    let (code, text) = check(&[&archive(&dir, &bundle)]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("does not follow schema.json"), "{text}");
}

#[test]
fn a_schema_the_api_data_does_not_follow_fails_the_check() {
    let dir = scratch("contract");
    let mut bundle = Bundle::embedded();
    // A schema renaming a field the API sends: the example follows it, the API's data does not.
    let schema = String::from_utf8(
        bundle
            .file("templates/attestation/schema.json")
            .unwrap()
            .as_slice()
            .to_vec(),
    )
    .unwrap()
    .replace("\"completed_on\"", "\"completed_date\"");
    let example = String::from_utf8(
        bundle
            .file("templates/attestation/example.json")
            .unwrap()
            .as_slice()
            .to_vec(),
    )
    .unwrap()
    .replace("\"completed_on\"", "\"completed_date\"");
    let template = String::from_utf8(
        bundle
            .file("templates/attestation/template.typ")
            .unwrap()
            .as_slice()
            .to_vec(),
    )
    .unwrap()
    .replace("entry.completed_on", "entry.completed_date");
    bundle.insert("templates/attestation/schema.json", schema);
    bundle.insert("templates/attestation/example.json", example);
    bundle.insert("templates/attestation/template.typ", template);
    let (code, text) = check(&[&archive(&dir, &bundle)]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("REFUSED  attestation"), "{text}");
    assert!(text.contains("/attestations/0"), "{text}");
}

#[test]
fn a_bundle_without_a_document_of_the_api_fails_the_check() {
    let dir = scratch("missing");
    let mut bundle = Bundle::embedded();
    for file in ["template.typ", "schema.json", "example.json"] {
        bundle.remove(&format!("templates/attestation/{file}"));
    }
    let (code, text) = check(&[&archive(&dir, &bundle)]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("MISSING  attestation"), "{text}");
}

#[test]
fn unreadable_input_and_bad_usage_exit_2() {
    let dir = scratch("usage");
    let garbage = dir.join("garbage.tar.gz");
    std::fs::write(&garbage, b"not a gzip").unwrap();
    assert_eq!(check(&[&garbage]).0, 2);
    assert_eq!(check(&[]).0, 2);
    assert_eq!(check(&[&garbage, Path::new("--bogus")]).0, 2);
}

/// The embedded copy is the one of the templates repository: a test there compares them, here
/// the API at least checks the contract of every document against it.
#[test]
fn every_document_of_the_api_has_an_embedded_template() {
    let documents = Bundle::embedded().documents();
    for contract in mairie360_api::documents::contracts() {
        assert!(
            documents.iter().any(|d| d == contract.document),
            "{} has no embedded template",
            contract.document
        );
    }
}
