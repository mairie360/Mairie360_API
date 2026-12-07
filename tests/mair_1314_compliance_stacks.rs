//! The erasure of an account is run by the compliance service of the instance: this API checks the
//! request and asks the service. These checks read the committed stacks, so a stack without the
//! service (where every erasure would answer 502) fails `cargo test` before the stacks run.
use std::fs;
use std::path::{Path, PathBuf};

const STACKS: [&str; 6] = [
    "docker-compose.yml",
    "docker-compose-integration.yml",
    "docker-compose-security.yml",
    "docker-compose-performance.yml",
    "docker-compose-gdpr-marker.yml",
    "docker-compose-gdpr-simulation.yml",
];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
}

fn read(name: &str) -> String {
    let path = root().join(name);
    fs::read_to_string(&path).unwrap_or_else(|err| panic!("{}: {err}", path.display()))
}

/// The block of service `name` in a compose file (its lines up to the next service).
fn service<'a>(compose: &'a str, name: &str) -> &'a str {
    let header = format!("\n  {name}:\n");
    let start = compose
        .find(&header)
        .unwrap_or_else(|| panic!("service {name} is missing"));
    let body = &compose[start + header.len()..];
    let end = body
        .match_indices("\n  ")
        .find(|(index, _)| {
            body[index + 3..]
                .chars()
                .next()
                .is_some_and(|c| c != ' ' && c != '#')
        })
        .map_or(body.len(), |(index, _)| index);
    &body[..end]
}

/// The environment every stack shares between the API and Liquibase (`x-common-env`), up to the
/// next top-level key.
fn common_env(compose: &str) -> &str {
    let start = compose
        .find("\nx-common-env:")
        .expect("the stack declares x-common-env");
    let body = &compose[start + 1..];
    let end = body
        .match_indices('\n')
        .find(|(index, _)| {
            body[index + 1..]
                .chars()
                .next()
                .is_some_and(|c| c != ' ' && c != '#' && c != '\n')
        })
        .map_or(body.len(), |(index, _)| index);
    &body[..end]
}

/// Lines of `text` that are not comments.
fn code_lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .filter(|line| !line.trim_start().starts_with('#'))
}

fn has_line(text: &str, expected: &str) -> bool {
    code_lines(text).any(|line| line.trim() == expected)
}

#[test]
fn mair_1314_every_stack_runs_the_compliance_service_and_the_api_waits_for_it() {
    for name in STACKS {
        let compose = read(name);
        let compliance = service(&compose, "compliance");
        assert!(
            compliance.contains("image: ghcr.io/mairie360/compliance-api:${UPSTREAM_TAG:-dev}"),
            "{name}: `compliance` runs the published image of the stage"
        );
        for expected in [
            "DB_USER: compliance_api",
            "DB_PASSWORD: compliance-api-password",
            "PORT: 3004",
            "SCAN_INTERVAL_SECONDS: \"0\"",
        ] {
            assert!(
                has_line(compliance, expected),
                "{name}: `compliance` needs `{expected}`"
            );
        }
        for variable in ["COMPLIANCE_API_TOKEN", "JWT_PUBLIC_KEY"] {
            let from_shell = format!("{variable}: ${{{variable}:?");
            assert!(
                code_lines(compliance).any(|line| line.trim().starts_with(&from_shell)),
                "{name}: `compliance` takes {variable} from the shell (test_secrets.sh)"
            );
        }
        assert!(
            service(&compose, "compliance-ready").contains("http://compliance:3004/ready"),
            "{name}: compliance-ready polls /ready"
        );

        let api = service(&compose, "mairie360");
        let depends = api.split_once("depends_on:").map_or("", |(_, d)| d);
        assert!(
            depends
                .contains("compliance-ready:\n        condition: service_completed_successfully"),
            "{name}: `mairie360` must wait for the compliance service"
        );
        let shared = common_env(&compose);
        assert!(
            has_line(shared, "COMPLIANCE_API_URL: http://compliance:3004"),
            "{name}: the API needs the URL of the compliance service"
        );
        assert!(
            code_lines(shared).any(|line| line
                .trim()
                .starts_with("COMPLIANCE_API_TOKEN: ${COMPLIANCE_API_TOKEN:?")),
            "{name}: the API takes COMPLIANCE_API_TOKEN from the shell"
        );
        assert!(
            has_line(
                service(&compose, "liquibase"),
                "-Dcompliance_api_password=compliance-api-password"
            ),
            "{name}: liquibase gives `compliance_api` its password"
        );
    }

    let secrets = read("test_secrets.sh");
    assert!(
        secrets.contains("COMPLIANCE_API_TOKEN=\"$(openssl rand -hex 32)\"")
            && secrets.contains("export COMPLIANCE_API_TOKEN"),
        "test_secrets.sh generates and exports COMPLIANCE_API_TOKEN"
    );
}
