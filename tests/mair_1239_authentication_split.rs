//! Authentication lives in a service of its own, the authentication API: this API serves no
//! sign-in route, signs no session token, connects to Postgres as its single role and asks the
//! authentication API whether a password is the current one. These checks read the contract and
//! the committed stacks, runners and docs, so a change that brings a removed route back, drops the
//! authentication API from a stack or sends a sign-in to this API fails `cargo test` before the
//! stacks run.
use std::fs;
use std::path::{Path, PathBuf};

use mairie360_api::endpoints::swagger::ApiDoc;

const STACKS: [&str; 6] = [
    "docker-compose.yml",
    "docker-compose-integration.yml",
    "docker-compose-security.yml",
    "docker-compose-performance.yml",
    "docker-compose-gdpr-marker.yml",
    "docker-compose-gdpr-simulation.yml",
];

/// Paths the authentication API serves, under the same names as before the split.
const AUTHENTICATION_PATHS: [&str; 2] = ["/api/v1/auth/", "/api/v1/sessions/refresh"];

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
fn mair_1239_the_contract_serves_no_authentication_route() {
    let document = ApiDoc::openapi();
    let paths = document["paths"].as_object().expect("paths");
    assert!(!paths.is_empty(), "the contract documents no operation");
    let served: Vec<&String> = paths
        .keys()
        .filter(|path| {
            AUTHENTICATION_PATHS
                .iter()
                .any(|prefix| path.starts_with(prefix))
        })
        .collect();
    assert!(
        served.is_empty(),
        "these routes belong to the authentication API: {served:?}"
    );
    // What stays here: the sessions of a signed-in agent and the account security routes.
    for kept in [
        "/api/v1/sessions/",
        "/api/v1/sessions/logout",
        "/api/v1/sessions/revoke",
        "/api/v1/user/me/password",
        "/api/v1/user/me/2fa/disable/",
        "/api/v1/user/me/",
    ] {
        assert!(paths.contains_key(kept), "{kept} left the contract");
    }
}

#[test]
fn mair_1239_every_stack_runs_the_authentication_api_next_to_the_api() {
    let tag = ["$", "{", "UPSTREAM_TAG:-dev", "}"].concat();
    let pull = ["pull_policy: $", "{", "UPSTREAM_PULL_POLICY:-always", "}"].concat();
    for name in STACKS {
        let compose = read(name);

        // The authentication API, as published, on the Postgres and the Redis of the API.
        let auth = service(&compose, "auth");
        assert!(
            has_line(auth, &format!("image: ghcr.io/mairie360/auth-api:{tag}")),
            "{name}: `auth` must run the published image of the stage under test"
        );
        assert!(
            has_line(auth, &pull),
            "{name}: `auth` follows the upstream pull policy"
        );
        for expected in [
            "DB_USER: auth_api",
            "DB_HOST: postgres",
            "DB_NAME: mairie_360_database",
            "REDIS_URL: redis://redis:6379",
        ] {
            assert!(
                has_line(auth, expected),
                "{name}: `auth` needs `{expected}`"
            );
        }
        for variable in [
            "JWT_PRIVATE_KEY",
            "JWT_PUBLIC_KEY",
            "TOTP_ENCRYPTION_KEY",
            "INTERNAL_API_TOKEN",
        ] {
            let from_shell = format!("{variable}: ${{{variable}:?");
            assert!(
                code_lines(auth).any(|line| line.trim().starts_with(&from_shell)),
                "{name}: `auth` takes {variable} from the shell (test_secrets.sh)"
            );
        }
        // Distroless image: a sidecar polls its readiness, and the API waits for it.
        let ready = service(&compose, "auth-ready");
        assert!(
            ready.contains("http://auth:3000/ready"),
            "{name}: auth-ready polls /ready"
        );
        let api = service(&compose, "mairie360");
        let depends = api
            .split_once("depends_on:")
            .unwrap_or_else(|| panic!("{name}: `mairie360` depends on nothing"))
            .1;
        assert!(
            depends.contains("auth-ready:\n        condition: service_completed_successfully"),
            "{name}: `mairie360` must wait for the authentication API"
        );

        // The API: one Postgres role, the URL and the secret of the authentication API, and no
        // private key.
        let shared = common_env(&compose);
        for expected in ["DB_USER: mairie360_api", "AUTH_API_URL: http://auth:3000"] {
            assert!(
                has_line(shared, expected) || has_line(api, expected),
                "{name}: the API needs `{expected}`"
            );
        }
        assert!(
            code_lines(shared).any(|line| line
                .trim()
                .starts_with("INTERNAL_API_TOKEN: ${INTERNAL_API_TOKEN:?")),
            "{name}: the API takes INTERNAL_API_TOKEN from the shell"
        );
        for block in [shared, api] {
            assert!(
                !code_lines(block).any(|line| line.trim().starts_with("JWT_PRIVATE_KEY")),
                "{name}: the API signs no token, the private key goes to `auth` alone"
            );
        }
        assert!(
            code_lines(api).any(|line| line
                .trim()
                .starts_with("JWT_PUBLIC_KEY: ${JWT_PUBLIC_KEY:?")),
            "{name}: the API checks the tokens with the public key"
        );

        // Both services must read the keys the other writes: no key prefix on either side.
        assert!(
            !code_lines(&compose).any(|line| line.contains("REDIS_KEY_PREFIX")),
            "{name}: a Redis key prefix would hide the tokens of one service from the other"
        );

        // Liquibase gives each role its password.
        let liquibase = service(&compose, "liquibase");
        for flag in [
            "-Dmairie360_api_password=mairie360-api-password",
            "-Dauth_api_password=auth-api-password",
        ] {
            assert!(
                has_line(liquibase, flag),
                "{name}: liquibase needs `{flag}`"
            );
        }
        assert!(has_line(auth, "DB_PASSWORD: auth-api-password"), "{name}");
        assert!(
            has_line(shared, "DB_PASSWORD: mairie360-api-password"),
            "{name}"
        );
    }

    let secrets = read("test_secrets.sh");
    assert!(
        secrets.contains("INTERNAL_API_TOKEN=\"$(openssl rand -hex 32)\"")
            && secrets.contains("export INTERNAL_API_TOKEN"),
        "test_secrets.sh generates and exports INTERNAL_API_TOKEN"
    );
}

#[test]
fn mair_1239_the_runners_sign_in_through_the_authentication_api() {
    // newman: the journeys send their sign-ins to `authBaseUrl`, never to the API under test, and
    // those answers stay out of the contract check of this API.
    let compose = read("docker-compose-integration.yml");
    assert!(service(&compose, "newman").contains("--env-var authBaseUrl=http://auth:3000"));
    assert!(read("tests/postman/environment.json").contains("\"key\": \"authBaseUrl\""));
    let collection = read("tests/postman/collection.json");
    for path in AUTHENTICATION_PATHS {
        assert!(
            !collection.contains(&format!("{{{{baseUrl}}}}{path}")),
            "the collection still sends {path} to the API under test"
        );
    }
    assert!(collection.contains("{{authBaseUrl}}/api/v1/auth/login"));
    assert!(collection.contains("{{authBaseUrl}}/api/v1/sessions/refresh"));
    assert!(
        collection.contains("const sentToAuth = pm.request.url.toString().startsWith(pm.environment.get('authBaseUrl'));")
            && collection.contains("&& !sentToAuth &&"),
        "the contract check must leave out the answers of the authentication API"
    );
    assert!(
        !collection.contains("\\\"POST /api/v1/auth/")
            && !collection.contains("\\\"GET /api/v1/auth/"),
        "a coverage exception names an operation of the authentication API"
    );

    // k6: the fixtures sign in on `AUTH_URL`.
    let compose = read("docker-compose-performance.yml");
    assert!(service(&compose, "k6-perf-test").contains("- AUTH_URL=http://auth:3000"));
    let core = read("k6/core.js");
    assert!(core.contains("__ENV.AUTH_URL"));
    assert!(core.contains("`${isAuthPath(path) ? AUTH_URL : BASE_URL}${path}`"));
    assert!(
        !core.contains("`${BASE_URL}/api/v1/auth/"),
        "k6 calls a sign-in route on the API under test"
    );

    // GDPR journeys: a sign-in step names the authentication API as its target.
    for name in [
        "gdpr-marker.yaml",
        "gdpr-journey.yaml",
        "gdpr-simulation.yaml",
    ] {
        let journey = read(name);
        let lines: Vec<&str> = journey.lines().collect();
        let mut sign_ins = 0;
        for (index, line) in lines.iter().enumerate() {
            if !AUTHENTICATION_PATHS
                .iter()
                .any(|path| line.contains(&format!("path: {path}")))
            {
                continue;
            }
            sign_ins += 1;
            assert_eq!(
                lines[index - 1].trim(),
                "target: auth",
                "{name}: `{}` must be sent to the authentication API",
                line.trim()
            );
        }
        if sign_ins > 0 {
            assert!(
                journey.contains("\ntargets:\n  auth: http://auth:3000\n"),
                "{name} must declare the `auth` target"
            );
        }
    }
}

/// Files of the repository root a stack, a script or a reader relies on (the sources and the
/// tests of the crates are left out).
fn stack_and_doc_files() -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in fs::read_dir(root()).expect("repository root") {
        let path = entry.expect("entry").path();
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
            .to_owned();
        let extension = path
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or_default();
        if path.is_file()
            && (name.contains("Dockerfile")
                || matches!(
                    extension,
                    "yml" | "yaml" | "sh" | "md" | "js" | "sql" | "conf"
                ))
        {
            files.push(path);
        }
    }
    for folder in [
        "k6",
        "docs",
        ".zap",
        ".github/workflows",
        "tests/postman",
        "tests/websocket",
    ] {
        let mut pending = vec![root().join(folder)];
        while let Some(dir) = pending.pop() {
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries {
                let path = entry.expect("entry").path();
                if path.is_dir() {
                    pending.push(path);
                } else {
                    files.push(path);
                }
            }
        }
    }
    files
}

/// `<MODULE>_DB_USER`-style names in `text` (`CORE_DB_USER`, `PROJECT_DB_PASSWORD`): the pools of
/// their own the modules had before the API got a single role.
fn per_module_pool_variables(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    for suffix in ["_DB_USER", "_DB_PASSWORD"] {
        for (index, _) in text.match_indices(suffix) {
            let prefix: String = text[..index]
                .chars()
                .rev()
                .take_while(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            if !prefix.is_empty() {
                found.push(format!("{prefix}{suffix}"));
            }
        }
    }
    found
}

#[test]
fn mair_1239_no_stack_script_or_doc_names_what_the_split_removed() {
    // Assembled so that this file never holds the names it looks for.
    let binaries = [
        ["invite", "passwordless"].join("_"),
        ["invite", "passwordless"].join("-"),
    ];
    let files = stack_and_doc_files();
    assert!(
        files.len() > 20,
        "the scan found too few files: {}",
        files.len()
    );
    for path in files {
        let Ok(text) = fs::read_to_string(&path) else {
            continue; // not a text file
        };
        let variables = per_module_pool_variables(&text);
        assert!(
            variables.is_empty(),
            "{}: the API has one pool (DB_USER / DB_PASSWORD), not {variables:?}",
            path.display()
        );
        for binary in &binaries {
            assert!(
                !text.contains(binary.as_str()),
                "{}: `{binary}` is no longer built nor shipped",
                path.display()
            );
        }
    }
}

#[test]
fn mair_1239_per_module_pool_variables_are_recognised() {
    assert_eq!(
        per_module_pool_variables("CORE_DB_USER: core_api\nPROJECT_DB_PASSWORD: x"),
        ["CORE_DB_USER", "PROJECT_DB_PASSWORD"]
    );
    // The single pool and the superuser of the stack are not per-module variables.
    assert!(
        per_module_pool_variables("DB_USER: mairie360_api\n${DB_PASSWORD:-password}").is_empty()
    );
}

#[test]
fn mair_1239_the_image_ships_the_server_alone() {
    let dockerfile = read("Dockerfile");
    let builds: Vec<&str> = dockerfile
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with('#'))
        .flat_map(|line| line.split("&&"))
        .filter(|command| command.contains("cargo build"))
        .collect();
    assert!(!builds.is_empty(), "the Dockerfile must build the API");
    for build in builds {
        assert!(
            !build.contains("--bin") && !build.contains(" -p "),
            "`{}` builds something else than the server",
            build.trim()
        );
    }
    let copied: Vec<&str> = dockerfile
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("COPY --from=builder"))
        .collect();
    assert_eq!(
        copied,
        ["COPY --from=builder /usr/src/app/target/release/mairie360_api /app/mairie360-api"],
        "the runtime image holds one binary"
    );
}
