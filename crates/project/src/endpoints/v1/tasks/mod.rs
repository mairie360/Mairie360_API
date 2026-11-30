pub mod doc;
pub mod get;

/// The `/tasks` scope, mounted under `/api/v1`.
pub fn scope() -> actix_web::Scope {
    actix_web::web::scope("/tasks").service(get::endpoint::get_tasks)
}
