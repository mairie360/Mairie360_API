pub mod directory_access;
pub mod doc;
mod get;
pub mod id;
pub mod me;

use actix_web::web;

pub fn config(cfg: &mut web::ServiceConfig) {
    cfg.service(
        web::scope("/user")
            .configure(me::config)
            // Before `/{id}`, which would read `search` as an id.
            .service(web::scope("/search").configure(crate::endpoints::v1::search::config))
            .configure(id::config)
            .service(get::endpoint::list_directory_users),
    );
}
