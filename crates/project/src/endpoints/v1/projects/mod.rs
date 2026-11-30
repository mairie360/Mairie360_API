pub mod access;
pub mod bulk_delete;
pub mod doc;
pub mod get;
pub mod post;
pub mod project_id;

use crate::endpoints::v1::search;

/// The `/projects` scope, mounted under `/api/v1`.
pub fn scope() -> actix_web::Scope {
    actix_web::web::scope("/projects")
        .service(get::endpoint::get_projects)
        .service(post::endpoint::create_project)
        // Before `/{project_id}`, which would take `bulk-delete` for an id.
        .configure(bulk_delete::config)
        // Before `/{project_id}`, which would read `search` as an id.
        .service(actix_web::web::scope("/search").configure(search::config))
        .configure(project_id::config)
}
