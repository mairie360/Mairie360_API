//! MAIR-1233: the former APIs are modules of one server, mounted under `/api/v1`, and the OpenAPI
//! document of the server is the merge of the modules' documents. MAIR-1239: the whole server
//! connects to Postgres as one role, `mairie360_api`.

#[allow(dead_code)]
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

use common::API_DB_ROLE;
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

/// Role of the authentication API: it has no grant on a business table.
const AUTHENTICATION_DB_ROLE: &str = "auth_api";

/// Every module on one state connected as `role`, like `ModuleStates::from_state` builds them.
async fn modules_as(role: &str) -> ModuleStates {
    let state = state_as(role).await;
    ModuleStates {
        calendar: state.clone(),
        elearning: elearning_api::ElearningModule::new(
            state.clone(),
            std::sync::Arc::new(NoStorage),
        ),
        message: message_api::MessageModule::idle(state.clone()),
        project: state,
    }
}

/// `GET uri` as the seeded Admin, on a server connected as `role`.
async fn get(uri: &str, role: &str, modules: Option<ModuleStates>) -> StatusCode {
    set_jwt_env();
    let server_state =
        AppState::new(UNREACHABLE_REDIS.to_owned(), get_shared_db_as(role).await).await;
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

/// One role serves every module: a list of each one answers on the single pool.
#[actix_web::test]
async fn mair_1239_every_module_answers_as_the_single_role_of_the_api() {
    for uri in [PROJECTS, CALENDAR, CHATS, GROUPS, FORMATIONS] {
        let modules = modules_as(API_DB_ROLE).await;
        assert_eq!(
            get(uri, API_DB_ROLE, Some(modules)).await,
            StatusCode::OK,
            "{uri}"
        );
    }
}

/// The modules that take no state of their own read the state of the server, on the same role.
#[actix_web::test]
async fn mair_1239_a_module_without_a_state_of_its_own_runs_on_the_server_state() {
    assert_eq!(get(PROJECTS, API_DB_ROLE, None).await, StatusCode::OK);
    assert_eq!(get(CALENDAR, API_DB_ROLE, None).await, StatusCode::OK);
}

/// The Message module also needs its realtime state: without the module's states its handlers find
/// none in the application and answer `500`.
#[actix_web::test]
async fn mair_1233_the_message_module_needs_its_own_states() {
    assert_eq!(
        get(CHATS, API_DB_ROLE, None).await,
        StatusCode::INTERNAL_SERVER_ERROR
    );
}

/// The business tables are closed to the role of the authentication API: a server connected with
/// it still checks the token (the account check is granted to every role) and Postgres then
/// refuses the query of every module.
#[actix_web::test]
async fn mair_1239_the_role_of_the_authentication_api_is_refused_the_business_modules() {
    for uri in [PROJECTS, CALENDAR, CHATS, GROUPS, FORMATIONS] {
        let modules = modules_as(AUTHENTICATION_DB_ROLE).await;
        assert_eq!(
            get(uri, AUTHENTICATION_DB_ROLE, Some(modules)).await,
            StatusCode::INTERNAL_SERVER_ERROR,
            "{uri}"
        );
    }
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
                assert_eq!(statuses(served), statuses(operation), "{method} {path}");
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
    assert!(!paths.contains_key("/api/v1/search"));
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
