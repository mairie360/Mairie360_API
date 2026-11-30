//! Groups a caller may link to a project (`POST` / `PATCH /api/v1/projects/…` `group_id`).
pub mod doc;
pub mod endpoint;

/// The `/project-groups` scope, mounted under `/api/v1`.
pub fn scope() -> actix_web::Scope {
    actix_web::web::scope("/project-groups")
        .service(endpoint::get_projects_without_group)
        .service(endpoint::get_project_groups)
}
