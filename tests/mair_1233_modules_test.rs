//! MAIR-1233: the former APIs are modules of one server. Each module is mounted under `/api/v1`
//! with a state of its own (the Postgres role its API had), and the OpenAPI document of the server
//! is the merge of the modules' documents.

mod common;
#[allow(dead_code)]
mod session_tokens;

use actix_web::{http::StatusCode, test, web, App};
use mairie360_api::endpoints::swagger::ApiDoc;
use mairie360_api::endpoints::{config, config_with};
use mairie360_api::modules::ModuleStates;
use mairie360_api_lib::security::JwtMiddleware;
use mairie360_api_lib::state::AppState;
use mairie360_api_lib::test_setup::queries_setup::{get_shared_db, get_shared_db_as, ADMIN_ID};
use utoipa::OpenApi;

use common::api_db_url;
use session_tokens::{core_token, set_jwt_env};

/// Nothing listens on port 1: the tokens carry no session id and the lists read here declare no
/// cache the test relies on, so Redis is never needed.
const UNREACHABLE_REDIS: &str = "redis://127.0.0.1:1";

async fn state_as(role: &str) -> web::Data<AppState> {
    web::Data::new(AppState::new(UNREACHABLE_REDIS.to_owned(), get_shared_db_as(role).await).await)
}

async fn admin_token() -> String {
    get_shared_db().await;
    core_token(*ADMIN_ID.get().expect("seeded admin"))
}

/// A list of each module, read as the seeded Admin.
const PROJECTS: &str = "/api/v1/projects/";
/// Core runs on the state of the server.
const GROUPS: &str = "/api/v1/groups/";
const FORMATIONS: &str = "/api/v1/formations/";
const CHATS: &str = "/api/v1/chats/";
const CALENDAR: &str = "/api/v1/calendar?start=2026-01-01T00:00:00Z&end=2026-01-31T00:00:00Z";

/// A file storage that signs nothing: the lists read here never ask for an attachment.
struct NoStorage;

#[async_trait::async_trait]
impl elearning_api::storage::FileStorage for NoStorage {
    async fn presigned_view_url(
        &self,
        _key: &str,
        _content_type: &str,
    ) -> Result<String, elearning_api::storage::StorageError> {
        unreachable!("no test of this file reads an attachment")
    }
}

async fn elearning_as(role: &str) -> elearning_api::ElearningModule {
    elearning_api::ElearningModule::new(state_as(role).await, std::sync::Arc::new(NoStorage))
}

/// Every module on the role of its former API.
async fn own_roles() -> ModuleStates {
    ModuleStates {
        calendar: state_as("calendar_api").await,
        elearning: elearning_as("elearning_api").await,
        message: message_api::MessageModule::idle(state_as("message_api").await),
        project: state_as("project_api").await,
    }
}

/// `GET uri` as the seeded Admin, on a server whose own state is Core's role.
async fn get(uri: &str, modules: Option<ModuleStates>) -> StatusCode {
    set_jwt_env();
    let server_state = AppState::new(UNREACHABLE_REDIS.to_owned(), api_db_url().await).await;
    let token = admin_token().await;
    let scope = web::scope("/api").wrap(JwtMiddleware);
    let scope = match modules {
        Some(modules) => scope.configure(config_with(modules)),
        None => scope.configure(config),
    };
    let app = test::init_service(
        App::new()
            .app_data(web::Data::new(server_state))
            .service(scope),
    )
    .await;
    let request = test::TestRequest::get()
        .uri(uri)
        .insert_header(("Authorization", format!("Bearer {token}")))
        .to_request();
    match test::try_call_service(&app, request).await {
        Ok(response) => response.status(),
        Err(error) => error.error_response().status(),
    }
}

/// Each module answers on its own pool: the role of the server (`core_api`) has no grant on
/// `projects` nor on the events, the roles of the modules have.
#[actix_web::test]
async fn mair_1233_a_module_runs_its_queries_as_its_own_role() {
    assert_eq!(get(PROJECTS, Some(own_roles().await)).await, StatusCode::OK);
    assert_eq!(get(CALENDAR, Some(own_roles().await)).await, StatusCode::OK);
    assert_eq!(get(CHATS, Some(own_roles().await)).await, StatusCode::OK);
    assert_eq!(get(GROUPS, Some(own_roles().await)).await, StatusCode::OK);
    assert_eq!(
        get(FORMATIONS, Some(own_roles().await)).await,
        StatusCode::OK
    );
}

/// Without a state of its own a module would run as the server's role, which Postgres refuses:
/// the grants of a module do not leak to the others through a shared pool.
#[actix_web::test]
async fn mair_1233_a_module_on_the_role_of_the_server_is_refused_by_postgres() {
    assert_eq!(get(PROJECTS, None).await, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(get(CALENDAR, None).await, StatusCode::INTERNAL_SERVER_ERROR);
}

/// The Message module also needs its realtime state: without the module's states its handlers find
/// none in the application and answer `500`, they never fall back on another module's.
#[actix_web::test]
async fn mair_1233_the_message_module_needs_its_own_states() {
    assert_eq!(get(CHATS, None).await, StatusCode::INTERNAL_SERVER_ERROR);
}

/// A module given the role of another module is refused the same way.
#[actix_web::test]
async fn mair_1233_a_module_on_the_role_of_another_is_refused_by_postgres() {
    let swapped = ModuleStates {
        calendar: state_as("project_api").await,
        elearning: elearning_as("calendar_api").await,
        message: message_api::MessageModule::idle(state_as("elearning_api").await),
        project: state_as("message_api").await,
    };
    assert_eq!(
        get(PROJECTS, Some(swapped.clone())).await,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(
        get(FORMATIONS, Some(swapped.clone())).await,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(
        get(CHATS, Some(swapped.clone())).await,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(
        get(CALENDAR, Some(swapped)).await,
        StatusCode::INTERNAL_SERVER_ERROR
    );
}

fn spec() -> serde_json::Value {
    ApiDoc::openapi()
}

/// Every operation a module documents under `/api/` is in the contract of the server, unchanged.
#[core::prelude::v1::test]
fn mair_1233_the_contract_holds_every_operation_of_the_modules() {
    let spec = spec();
    let modules = [
        (
            "calendar",
            serde_json::to_value(calendar_api::endpoints::swagger::ApiDoc::openapi()),
        ),
        (
            "core",
            serde_json::to_value(core_api::endpoints::swagger::ApiDoc::openapi()),
        ),
        (
            "elearning",
            serde_json::to_value(elearning_api::endpoints::swagger::ApiDoc::openapi()),
        ),
        (
            "message",
            serde_json::to_value(message_api::endpoints::swagger::ApiDoc::openapi()),
        ),
        (
            "project",
            serde_json::to_value(project_api::endpoints::swagger::ApiDoc::openapi()),
        ),
    ];
    for (name, module) in modules {
        let module = module.expect("serializable module contract");
        let mut checked = 0;
        for (path, operations) in module["paths"].as_object().expect("paths") {
            if !path.starts_with("/api/") {
                continue;
            }
            for (method, operation) in operations.as_object().expect("operations") {
                // Schema names may differ (a clashing schema is named after its module): compare
                // what the operation answers, status by status.
                let served = &spec["paths"][path][method];
                assert_eq!(
                    served["operationId"], operation["operationId"],
                    "{method} {path}"
                );
                let statuses = |operation: &serde_json::Value| -> Vec<(String, String)> {
                    operation["responses"]
                        .as_object()
                        .expect("responses")
                        .iter()
                        .map(|(status, response)| {
                            (status.clone(), response["description"].to_string())
                        })
                        .collect()
                };
                // The server documents the `429` of its per-route limiter on the operations
                // that have none of their own.
                let module_statuses = statuses(operation);
                let has_own_429 = module_statuses.iter().any(|(status, _)| status == "429");
                let served_statuses: Vec<_> = statuses(served)
                    .into_iter()
                    .filter(|(status, _)| has_own_429 || status != "429")
                    .collect();
                assert_eq!(served_statuses, module_statuses, "{method} {path}");
                checked += 1;
            }
        }
        assert!(checked > 0, "the {name} module documents no operation");
    }
}

/// The probes and the document exist once, and the search of a module sits under its domain:
/// `/api/v1/search` is left to the global search.
#[core::prelude::v1::test]
fn mair_1233_module_searches_sit_under_their_domain() {
    let spec = spec();
    let paths = spec["paths"].as_object().expect("paths");
    assert!(paths.contains_key("/api/v1/projects/search"));
    assert!(paths.contains_key("/api/v1/calendar/search"));
    assert!(paths.contains_key("/api/v1/chats/search"));
    assert!(paths.contains_key("/api/v1/formations/search"));
    assert!(paths.contains_key("/api/v1/user/search"));
    // ELearning's administration left `/api/v1/admin/users` to Core.
    assert!(paths.contains_key("/api/v1/admin/elearning/users/"));
    let core = serde_json::to_value(core_api::endpoints::swagger::ApiDoc::openapi())
        .expect("serializable module contract");
    assert_eq!(
        spec["paths"]["/api/v1/admin/users/"]["get"]["operationId"],
        core["paths"]["/api/v1/admin/users/"]["get"]["operationId"]
    );
    // `/api/v1/search` is the global search of the server, not a module's.
    assert_eq!(
        spec["paths"]["/api/v1/search"]["get"]["operationId"],
        "search_everything"
    );
    assert!(paths.contains_key("/health") && paths.contains_key("/ready"));
    assert_eq!(spec["info"]["title"], "Mairie 360 API");
    let probe_tags = spec["tags"]
        .as_array()
        .expect("tags")
        .iter()
        .filter(|tag| tag["name"] == "probes")
        .count();
    assert!(probe_tags <= 1, "the probes tag is documented once");
}

/// The contract package names one client function per `operationId`: two modules documenting the
/// same one (every former API had a `global_search`) would shadow each other.
#[core::prelude::v1::test]
fn mair_1233_operation_ids_are_unique() {
    let spec = spec();
    let mut seen = std::collections::BTreeMap::new();
    let mut duplicates = Vec::new();
    for (path, operations) in spec["paths"].as_object().expect("paths") {
        for (method, operation) in operations.as_object().expect("operations") {
            let id = operation["operationId"]
                .as_str()
                .unwrap_or_else(|| panic!("{method} {path} has no operationId"))
                .to_owned();
            if let Some(first) = seen.insert(id.clone(), format!("{method} {path}")) {
                duplicates.push(format!("{id}: {first} and {method} {path}"));
            }
        }
    }
    assert!(
        duplicates.is_empty(),
        "duplicate operationIds: {duplicates:#?}"
    );
}

/// Number of items the global search answers for `term`, or the status when it is refused.
async fn global_search(
    query: &str,
    modules: ModuleStates,
    bearer: bool,
) -> (StatusCode, serde_json::Value) {
    set_jwt_env();
    let server_state = AppState::new(UNREACHABLE_REDIS.to_owned(), api_db_url().await).await;
    let token = admin_token().await;
    let app = test::init_service(
        App::new()
            .app_data(web::Data::new(server_state))
            .app_data(web::Data::new(modules.clone()))
            .service(
                web::scope("/api")
                    .wrap(JwtMiddleware)
                    .configure(config_with(modules)),
            ),
    )
    .await;
    let mut request = test::TestRequest::get().uri(&format!("/api/v1/search{query}"));
    if bearer {
        request = request.insert_header(("Authorization", format!("Bearer {token}")));
    }
    match test::try_call_service(&app, request.to_request()).await {
        Ok(response) => {
            let status = response.status();
            let body = test::read_body(response).await;
            (
                status,
                serde_json::from_slice(&body).unwrap_or(serde_json::Value::Null),
            )
        }
        Err(error) => (error.error_response().status(), serde_json::Value::Null),
    }
}

/// The global search asks every module, each on its own role, and answers one list of the shared
/// shape, bounded by `limit`.
#[actix_web::test]
async fn mair_1233_the_global_search_merges_every_module() {
    let (status, body) = global_search("?q=te&limit=20", own_roles().await, true).await;
    assert_eq!(status, StatusCode::OK);
    let items = body["items"].as_array().expect("items");
    assert!(items.len() <= 20);
    for item in items {
        for field in ["kind", "id", "title", "excerpt", "parent_id", "updated_at"] {
            assert!(item.get(field).is_some(), "{field} missing in {item}");
        }
    }

    let (status, body) = global_search("?q=te&limit=1", own_roles().await, true).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["items"].as_array().expect("items").len() <= 1);
}

/// Its own rules: a JWT, a term of two characters at least, a limit of twenty at most.
#[actix_web::test]
async fn mair_1233_the_global_search_refuses_a_bad_query_and_a_missing_token() {
    for query in ["", "?q=a", "?q=ecole&limit=21", "?q=ecole&limit=many"] {
        let (status, _) = global_search(query, own_roles().await, true).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}");
    }
    let (status, _) = global_search("?q=ecole", own_roles().await, false).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

/// When one module cannot search (here Project, on a role without its grants), the others still
/// answer and the failing module is named: the list is partial, and says so.
#[actix_web::test]
async fn mair_1233_the_global_search_names_a_module_that_cannot_search() {
    let (status, body) = global_search("?q=te&limit=20", own_roles().await, true).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["failed_modules"], serde_json::json!([]));

    let mut modules = own_roles().await;
    modules.project = state_as("calendar_api").await;
    let (status, body) = global_search("?q=te&limit=20", modules, true).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["failed_modules"], serde_json::json!(["project"]));
    let kinds: Vec<&str> = body["items"]
        .as_array()
        .expect("items")
        .iter()
        .filter_map(|item| item["kind"].as_str())
        .collect();
    assert!(!kinds.contains(&"project") && !kinds.contains(&"task"));
}

/// Every route given a budget of its own is an operation of the contract: a renamed or removed
/// route would otherwise keep a budget nobody uses, and silently fall back to the default one.
#[core::prelude::v1::test]
fn mair_1233_every_route_budget_names_an_operation_of_the_contract() {
    let spec = spec();
    let mut operations = std::collections::BTreeSet::new();
    for (path, methods) in spec["paths"].as_object().expect("paths") {
        let mut route_path = String::new();
        let mut in_parameter = false;
        for character in path.chars() {
            match character {
                '{' => {
                    in_parameter = true;
                    route_path.push_str("{}");
                }
                '}' => in_parameter = false,
                other if !in_parameter => route_path.push(other),
                _ => {}
            }
        }
        for method in methods.as_object().expect("operations").keys() {
            operations.insert(format!("{} {route_path}", method.to_uppercase()));
        }
    }
    let unknown: Vec<&str> = mairie360_api::rate_limit::ROUTE_BUDGETS
        .iter()
        .map(|budget| budget.route)
        .filter(|route| !operations.contains(*route))
        .collect();
    assert!(
        unknown.is_empty(),
        "budgets of routes the contract does not have: {unknown:?}"
    );
    let mut seen = std::collections::BTreeSet::new();
    for budget in mairie360_api::rate_limit::ROUTE_BUDGETS {
        assert!(
            seen.insert(budget.route),
            "{} has two budgets",
            budget.route
        );
    }
}
