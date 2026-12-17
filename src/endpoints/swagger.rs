use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value};

use crate::endpoints::health::HealthDoc;
use crate::endpoints::v1::search::GlobalSearchDoc;
use utoipa::openapi::schema::{ObjectBuilder, Type};
use utoipa::openapi::security::{HttpAuthScheme, HttpBuilder, SecurityRequirement, SecurityScheme};
use utoipa::openapi::{ContentBuilder, ResponseBuilder};
use utoipa::{Modify, OpenApi};

/// Name of the JWT security scheme declared in the spec.
pub const BEARER_AUTH: &str = "jwt";

/// Path prefix of the routes wrapped by `JwtMiddleware` in `main.rs`.
const PROTECTED_PREFIX: &str = "/api/";

/// Environment variable that serves Swagger UI (`/swagger-ui/`) and the OpenAPI document
/// (`/api-docs/openapi.json`) when set to `true`. Dev and test stacks set it (ZAP, k6 and newman
/// read the spec from the running API); production leaves it unset, consumers get the contract from
/// the published `@mairie360/<name>-api-openapi` package.
pub const API_DOCS_ENABLED: &str = "API_DOCS_ENABLED";

/// Whether the value of [`API_DOCS_ENABLED`] enables the docs: only `true` (case-insensitive) does,
/// an absent or any other value keeps them off.
#[must_use]
pub fn api_docs_enabled(value: Option<&str>) -> bool {
    value.is_some_and(|v| v.trim().eq_ignore_ascii_case("true"))
}

/// What the server documents itself: the probes and the global search. The modules bring the rest.
#[derive(OpenApi)]
#[openapi(
    info(
        title = "Mairie 360 API",
        description = "The single business API of the **Mairie 360** platform. Every route under \
            `/api` requires the session JWT (`Authorization: Bearer <jwt>`); error responses \
            (`4xx`, `5xx`) carry a `text/plain` body holding the message."
    ),
    tags(
        (name = "probes", description = "Unauthenticated liveness (`/health`) and readiness (`/ready`) probes, used by Docker and Kubernetes.")
    ),
    nest(
        (path = "/", api = HealthDoc),
        (path = "/api/v1/search", api = GlobalSearchDoc),
    )
)]
struct ServerDoc;

/// Tags a module documents for its own standalone document, which the server already has.
const SERVER_TAGS: [&str; 1] = ["probes"];

const SCHEMA_REF_PREFIX: &str = "#/components/schemas/";

/// Keys of a path item that are operations.
const HTTP_METHODS: [&str; 8] = [
    "get", "put", "post", "delete", "options", "head", "patch", "trace",
];

/// The OpenAPI document of the whole API: the server's probes plus the `/api/**` operations,
/// schemas and tags of every module. This is what `/api-docs/openapi.json` serves and what
/// `cargo open_api` prints for the contract package.
///
/// The documents are merged as JSON: a schema two modules define differently is renamed after
/// its module, which means rewriting every reference to it.
pub struct ApiDoc;

impl ApiDoc {
    /// The merged document.
    ///
    /// # Panics
    ///
    /// When two modules document the same path, see [`merge_module`].
    #[must_use]
    pub fn openapi() -> Value {
        let mut server = ServerDoc::openapi();
        SecurityAddon.modify(&mut server);
        RateLimitAddon.modify(&mut server);
        let mut document = to_json(&server);
        for (_, module) in disambiguated(modules()) {
            merge_module(&mut document, module);
        }
        document
    }
}

fn to_json(document: &utoipa::openapi::OpenApi) -> Value {
    serde_json::to_value(document).expect("an OpenAPI document serializes")
}

/// A module's document as JSON, with the `429` of the per-route rate limiter on the operations
/// that do not document one themselves.
fn module_json(mut document: utoipa::openapi::OpenApi) -> Value {
    RateLimitAddon.modify(&mut document);
    to_json(&document)
}

/// The document of every module with the name that prefixes its schemas when they clash, in the
/// order the modules are mounted.
fn modules() -> Vec<(&'static str, Value)> {
    vec![
        (
            "Calendar",
            module_json(calendar_api::endpoints::swagger::ApiDoc::openapi()),
        ),
        (
            "Core",
            module_json(core_api::endpoints::swagger::ApiDoc::openapi()),
        ),
        (
            "Elearning",
            module_json(elearning_api::endpoints::swagger::ApiDoc::openapi()),
        ),
        (
            "Message",
            module_json(message_api::endpoints::swagger::ApiDoc::openapi()),
        ),
        (
            "Notification",
            module_json(notification::endpoints::swagger::ApiDoc::openapi()),
        ),
        (
            "Project",
            module_json(project_api::endpoints::swagger::ApiDoc::openapi()),
        ),
    ]
}

fn rename_refs(value: &mut Value, clashing: &BTreeSet<String>, prefix: &str) {
    match value {
        Value::String(text) => {
            if let Some(name) = text.strip_prefix(SCHEMA_REF_PREFIX) {
                if clashing.contains(name) {
                    *text = format!("{SCHEMA_REF_PREFIX}{prefix}{name}");
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                rename_refs(item, clashing, prefix);
            }
        }
        Value::Object(fields) => {
            for field in fields.values_mut() {
                rename_refs(field, clashing, prefix);
            }
        }
        _ => {}
    }
}

/// Gives a name of its own to every schema two modules define differently under the same name:
/// `User` of the Message and Project modules become `MessageUser` and `ProjectUser`, in each
/// module that has one, whatever the order of the modules. Schemas that are identical everywhere,
/// or defined by one module only, keep their name.
fn disambiguated(mut documents: Vec<(&'static str, Value)>) -> Vec<(&'static str, Value)> {
    let mut definitions: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (_, document) in &documents {
        if let Some(schemas) = document["components"]["schemas"].as_object() {
            for (name, schema) in schemas {
                definitions
                    .entry(name.clone())
                    .or_default()
                    .insert(schema.to_string());
            }
        }
    }
    let clashing: BTreeSet<String> = definitions
        .into_iter()
        .filter_map(|(name, shapes)| (shapes.len() > 1).then_some(name))
        .collect();

    for (prefix, document) in &mut documents {
        if let Some(schemas) = document["components"]["schemas"].as_object_mut() {
            let renamed: Vec<String> = schemas
                .keys()
                .filter(|name| clashing.contains(*name))
                .cloned()
                .collect();
            for name in renamed {
                if let Some(schema) = schemas.remove(&name) {
                    schemas.insert(format!("{prefix}{name}"), schema);
                }
            }
        }
        rename_refs(document, &clashing, prefix);
    }
    documents
}

/// The object at `document[key]`, created when missing.
fn object_at<'a>(document: &'a mut Value, key: &str) -> &'a mut Map<String, Value> {
    let fields = document
        .as_object_mut()
        .expect("an OpenAPI document is an object");
    let value = fields
        .entry(key.to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    if !value.is_object() {
        *value = Value::Object(Map::new());
    }
    value.as_object_mut().expect("just made an object")
}

/// Adds what a module documents under `/api/` to `document`: its operations, its schemas and its
/// tags. Its probes, servers, title and security scheme belong to the API it used to be: the
/// server has one of each.
///
/// # Panics
///
/// When the module documents a path `document` already has, or a schema of another shape under a
/// name `document` already has: one of the two would be lost and the contract would describe the
/// wrong route or body.
fn merge_module(document: &mut Value, module: Value) {
    let Value::Object(mut module) = module else {
        panic!("an OpenAPI document is an object");
    };

    // What an operation without a `security` of its own means in the module: its top-level
    // requirement, or none at all (public). Written on each such operation, because in the
    // merged document it would otherwise inherit the requirement of the server (the JWT) and
    // the sign-in routes of the Core module would be documented as protected.
    let inherited = module
        .remove("security")
        .unwrap_or_else(|| Value::Array(Vec::new()));
    if let Some(Value::Object(paths)) = module.remove("paths") {
        let known = object_at(document, "paths");
        for (path, mut item) in paths {
            if !path.starts_with(PROTECTED_PREFIX) {
                continue;
            }
            assert!(!known.contains_key(&path), "two modules document `{path}`");
            if let Some(operations) = item.as_object_mut() {
                for (method, operation) in operations.iter_mut() {
                    if !HTTP_METHODS.contains(&method.as_str()) {
                        continue;
                    }
                    if let Some(operation) = operation.as_object_mut() {
                        operation
                            .entry("security".to_owned())
                            .or_insert_with(|| inherited.clone());
                    }
                }
            }
            known.insert(path, item);
        }
    }

    if let Some(Value::Object(mut components)) = module.remove("components") {
        if let Some(Value::Object(schemas)) = components.remove("schemas") {
            let known = object_at(object_at_value(document, "components"), "schemas");
            for (name, schema) in schemas {
                match known.get(&name) {
                    Some(existing) => assert!(
                        existing == &schema,
                        "two modules define a different schema named `{name}`"
                    ),
                    None => {
                        known.insert(name, schema);
                    }
                }
            }
        }
    }

    if let Some(Value::Array(tags)) = module.remove("tags") {
        let fields = document
            .as_object_mut()
            .expect("an OpenAPI document is an object");
        let known = fields
            .entry("tags".to_owned())
            .or_insert_with(|| Value::Array(Vec::new()));
        if let Value::Array(known) = known {
            for tag in tags {
                let name = tag["name"].as_str().unwrap_or_default().to_owned();
                let documented = known.iter().any(|existing| existing["name"] == name);
                if !documented && !SERVER_TAGS.contains(&name.as_str()) {
                    known.push(tag);
                }
            }
        }
    }
}

/// `document[key]` as a JSON value holding an object, created when missing.
fn object_at_value<'a>(document: &'a mut Value, key: &str) -> &'a mut Value {
    object_at(document, key);
    &mut document[key]
}

/// Declares the authentication of every operation, mirroring the `main.rs` wiring: the
/// `jwt` bearer scheme is required at the top level (every `/api/**` route sits behind
/// `JwtMiddleware`), and each operation outside `/api/` is marked public with `security: []`.
///
/// The ZAP OpenAPI coverage gate (mairie360/CICD `tests/zap/zap_hooks.py`) reads this to tell
/// which operations must be reached with a non-401/403 answer, and consumers see which routes
/// need a token.
struct SecurityAddon;

impl Modify for SecurityAddon {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        openapi
            .components
            .get_or_insert_with(Default::default)
            .add_security_scheme(
            BEARER_AUTH,
            SecurityScheme::Http(
                HttpBuilder::new()
                    .scheme(HttpAuthScheme::Bearer)
                    .bearer_format("JWT")
                    .description(Some(
                        "Session JWT issued by Core_API: EdDSA (Ed25519) signed with Core's key, \
                             checked against `JWT_PUBLIC_KEY` (header `kid`; claims `sub`, `role`, \
                             `exp`, `iss` `mairie360-core`, `aud` `mairie360`). HS256 tokens are \
                             always refused (MAIR-680).",
                    ))
                    .build(),
            ),
        );
        openapi.security = Some(vec![SecurityRequirement::new(
            BEARER_AUTH,
            Vec::<String>::new(),
        )]);

        for (path, item) in openapi.paths.paths.iter_mut() {
            if path.starts_with(PROTECTED_PREFIX) {
                continue;
            }
            let operations = [
                &mut item.get,
                &mut item.put,
                &mut item.post,
                &mut item.delete,
                &mut item.options,
                &mut item.head,
                &mut item.patch,
                &mut item.trace,
            ];
            for operation in operations.into_iter().flatten() {
                operation.security = Some(Vec::new());
            }
        }
    }
}

/// Adds the `429` of the per-route rate limiter (see [`crate::rate_limit`]) to every operation that
/// requires a JWT and documents none: the limiter answers before any handler runs.
struct RateLimitAddon;

impl Modify for RateLimitAddon {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        let too_many_requests = ResponseBuilder::new()
            .description(
                "The caller sent more requests on this route than its rate limit allows (a budget per \
                 user and per route, 20 per second with bursts of 50 unless the route has its own; \
                 the counters are kept per instance of the API). \
                 `Retry-After` and `X-RateLimit-After` give the delay in seconds (at least 1).",
            )
            .content(
                "text/plain",
                ContentBuilder::new()
                    .schema(Some(ObjectBuilder::new().schema_type(Type::String)))
                    .example(Some(serde_json::json!("Too many requests, retry in 1s.")))
                    .build(),
            )
            .build();
        for item in openapi.paths.paths.values_mut() {
            let operations = [
                &mut item.get,
                &mut item.put,
                &mut item.post,
                &mut item.delete,
                &mut item.options,
                &mut item.head,
                &mut item.patch,
                &mut item.trace,
            ];
            for operation in operations.into_iter().flatten() {
                // `None` inherits the global `jwt` requirement; only `security: []` is public.
                if operation.security.as_ref().is_none_or(|s| !s.is_empty()) {
                    // A module that documents its own `429` keeps it.
                    operation
                        .responses
                        .responses
                        .entry("429".to_string())
                        .or_insert_with(|| too_many_requests.clone().into());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> Value {
        ApiDoc::openapi()
    }

    fn project() -> Value {
        module_json(project_api::endpoints::swagger::ApiDoc::openapi())
    }

    #[test]
    fn api_docs_are_off_unless_explicitly_enabled() {
        assert!(api_docs_enabled(Some("true")));
        assert!(api_docs_enabled(Some(" TRUE ")));
        assert!(!api_docs_enabled(None));
        assert!(!api_docs_enabled(Some("")));
        assert!(!api_docs_enabled(Some("1")));
        assert!(!api_docs_enabled(Some("false")));
    }

    fn refs(value: &Value, found: &mut Vec<String>) {
        match value {
            Value::String(text) => {
                if let Some(name) = text.strip_prefix(SCHEMA_REF_PREFIX) {
                    found.push(name.to_owned());
                }
            }
            Value::Array(items) => items.iter().for_each(|item| refs(item, found)),
            Value::Object(fields) => fields.values().for_each(|field| refs(field, found)),
            _ => {}
        }
    }

    /// Project and Message both define a `User`, with different fields: each keeps its own under
    /// the name of its module, and no reference points at a schema that is gone.
    #[test]
    fn clashing_schemas_are_named_after_their_module() {
        let spec = spec();
        let schemas = spec["components"]["schemas"].as_object().unwrap();
        assert!(schemas.contains_key("MessageUser") && schemas.contains_key("ProjectUser"));
        assert!(!schemas.contains_key("User"));

        let mut found = Vec::new();
        refs(&spec, &mut found);
        assert!(!found.is_empty());
        for name in found {
            assert!(
                schemas.contains_key(&name),
                "dangling reference to `{name}`"
            );
        }
    }

    /// Two modules documenting the same path would silently lose one of the two operations.
    #[test]
    #[should_panic(expected = "two modules document `/api/v1/")]
    fn merging_a_module_twice_is_refused() {
        let mut document = to_json(&ServerDoc::openapi());
        merge_module(&mut document, project());
        merge_module(&mut document, project());
    }

    /// A schema that kept the name another module uses for another shape is refused.
    #[test]
    #[should_panic(expected = "two modules define a different schema named `Shared`")]
    fn merging_two_shapes_under_one_name_is_refused() {
        let module = |kind: &str, path: &str| {
            serde_json::json!({
                "paths": { path: {} },
                "components": { "schemas": { "Shared": { "type": kind } } }
            })
        };
        let mut document = serde_json::json!({});
        merge_module(&mut document, module("string", "/api/v1/a"));
        merge_module(&mut document, module("integer", "/api/v1/b"));
    }

    /// The probes of a module are the ones of the API it used to be: the server keeps its own.
    #[test]
    fn a_module_brings_only_its_api_operations() {
        let mut document = serde_json::json!({});
        merge_module(&mut document, project());
        let paths = document["paths"].as_object().unwrap();
        assert!(!paths.is_empty());
        assert!(paths.keys().all(|path| path.starts_with(PROTECTED_PREFIX)));
        assert!(document.get("servers").is_none());
        assert!(document["tags"]
            .as_array()
            .unwrap()
            .iter()
            .all(|tag| tag["name"] != "probes"));
    }

    /// A module that documents a public route (no `security` and no requirement of its own at the
    /// top level) keeps it public in the merged document, where the JWT is required by default;
    /// a protected route stays protected. No module serves a public route since the sign-in
    /// moved to the authentication API, so the public case is a module written for the test.
    #[test]
    fn public_routes_of_a_module_stay_public() {
        let mut document = serde_json::json!({});
        merge_module(
            &mut document,
            serde_json::json!({
                "paths": {
                    "/api/v1/open/": {
                        "post": {"responses": {}},
                        "get": {"responses": {}, "security": [{"bearerAuth": []}]}
                    }
                }
            }),
        );
        let open = &document["paths"]["/api/v1/open/"];
        assert_eq!(open["post"]["security"], serde_json::json!([]));
        assert_eq!(
            open["get"]["security"],
            serde_json::json!([{"bearerAuth": []}])
        );

        let spec = spec();
        for (path, method) in [
            ("/api/v1/projects/", "get"),
            ("/api/v1/user/me/", "get"),
            ("/api/v1/search", "get"),
        ] {
            assert_eq!(
                spec["paths"][path][method]["security"],
                serde_json::json!([{ BEARER_AUTH: [] }]),
                "{method} {path}"
            );
        }
    }

    #[test]
    fn declares_the_bearer_scheme_at_the_top_level() {
        let spec = spec();
        assert_eq!(
            spec["components"]["securitySchemes"][BEARER_AUTH]["scheme"],
            "bearer"
        );
        assert_eq!(spec["security"], serde_json::json!([{ BEARER_AUTH: [] }]));
    }

    #[test]
    fn marks_every_operation_outside_api_as_public() {
        let spec = spec();
        for (path, item) in spec["paths"].as_object().unwrap() {
            if path.starts_with(PROTECTED_PREFIX) {
                continue;
            }
            for (method, operation) in item.as_object().unwrap() {
                assert_eq!(
                    operation["security"],
                    serde_json::json!([]),
                    "{method} {path} should be public"
                );
            }
        }
    }
}
