//! MAIR-1233: this repo is the single Mairie 360 API, no longer the scaffold it was generated
//! from. These guards fail when a scaffold placeholder comes back (a file copied from
//! `API_template` or from a former API without being renamed) or when the workspace that holds
//! the module crates is dropped.

use std::fs;
use std::path::{Path, PathBuf};

/// Names the scaffold used for its crate, its image and its compose service.
const PLACEHOLDERS: [&str; 5] = [
    "api_template",
    "template-api",
    "template_api",
    "change api name",
    "change port",
];

/// Files that name the API: build, runtime, stacks and CI.
const NAMED_FILES: [&str; 22] = [
    "Cargo.toml",
    "Dockerfile",
    "development.Dockerfile",
    "entrypoint.sh",
    "nginx.conf",
    "docker-compose.yml",
    "docker-compose-integration.yml",
    "docker-compose-security.yml",
    "docker-compose-performance.yml",
    "docker-compose-gdpr-marker.yml",
    "docker-compose-gdpr-simulation.yml",
    "gdpr-marker.yaml",
    "integration_test.sh",
    "security_test.sh",
    "performance_test.sh",
    "gdpr_marker_test.sh",
    "gdpr_simulation_test.sh",
    "src/main.rs",
    "examples/generate_openapi.rs",
    "tests/postman/environment.json",
    ".github/workflows/cicd.yml",
    "README.md",
];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
}

fn read(name: &str) -> String {
    fs::read_to_string(root().join(name)).unwrap_or_else(|err| panic!("{name}: {err}"))
}

#[test]
fn mair_1233_no_scaffold_placeholder_is_left() {
    let mut left = Vec::new();
    for name in NAMED_FILES {
        let text = read(name);
        for placeholder in PLACEHOLDERS {
            if text.contains(placeholder) {
                left.push(format!("{name}: `{placeholder}`"));
            }
        }
    }
    assert!(left.is_empty(), "scaffold placeholders left: {left:#?}");
}

#[test]
fn mair_1233_the_crate_is_the_server_of_a_workspace() {
    let manifest = read("Cargo.toml");
    assert!(
        manifest.lines().any(|line| line.trim() == "[workspace]"),
        "Cargo.toml must declare the workspace the module crates join"
    );
    assert!(
        manifest
            .lines()
            .any(|line| line.trim() == "name = \"mairie360_api\""),
        "the server crate is `mairie360_api`"
    );
    assert_eq!(env!("CARGO_PKG_NAME"), "mairie360_api");
}

#[test]
fn mair_1233_ci_publishes_the_single_image_and_contract() {
    let workflow = read(".github/workflows/cicd.yml");
    assert!(
        workflow
            .lines()
            .any(|line| line.trim() == "package_name: mairie360-api"),
        "cicd.yml must publish `mairie360-api` (image and `@mairie360/mairie360-api-openapi`)"
    );
    let dockerfile = read("Dockerfile");
    assert!(
        dockerfile.contains("target/release/mairie360_api /app/mairie360-api"),
        "the image must ship the server binary as /app/mairie360-api"
    );
}

/// Every stack names the API service `mairie360` and keeps its services under `services:`: a
/// service left with the name of a former API, or written under another top-level key, makes
/// `docker compose` refuse the file, which nothing else checks before the stack runs.
#[test]
fn mair_1233_every_stack_declares_its_services_where_compose_reads_them() {
    for name in [
        "docker-compose.yml",
        "docker-compose-integration.yml",
        "docker-compose-security.yml",
        "docker-compose-performance.yml",
        "docker-compose-gdpr-marker.yml",
        "docker-compose-gdpr-simulation.yml",
    ] {
        let compose = read(name);
        let services = compose
            .find("\nservices:\n")
            .unwrap_or_else(|| panic!("{name} has no services"));
        let top_level_after: Vec<&str> = compose[services + 1..]
            .lines()
            .skip(1)
            .filter(|line| line.chars().next().is_some_and(char::is_alphabetic))
            .collect();
        assert!(
            top_level_after.is_empty(),
            "{name}: top-level keys after `services:` would swallow services: {top_level_after:?}"
        );
        let declared = |service: &str| compose[services..].contains(&format!("\n  {service}:\n"));
        assert!(declared("mairie360"), "{name} must declare `mairie360`");
        for former in ["project", "calendar", "message", "elearning", "core"] {
            assert!(!declared(former), "{name} still declares `{former}`");
        }
        let before = &compose[..services];
        for service in ["ws-journey", "fake-resend", "jwt-signer", "newman"] {
            assert!(
                !before.contains(&format!("\n  {service}:\n")),
                "{name}: `{service}` is written before `services:`"
            );
        }
    }
}
