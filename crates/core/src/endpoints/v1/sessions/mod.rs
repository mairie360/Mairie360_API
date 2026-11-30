pub mod doc;
mod get;
mod history;
mod logout;
mod report;
mod revoke;
mod revoke_by_id;
mod revoke_others;
pub mod view;

use actix_web::web;

pub fn config(cfg: &mut web::ServiceConfig) {
    cfg.service(
        web::scope("/sessions")
            .service(get::endpoint::get_active_sessions)
            .service(history::endpoint::history)
            .service(logout::endpoint::logout)
            .service(revoke::endpoint::revoke)
            .service(revoke_others::endpoint::revoke_other_sessions)
            .service(report::endpoint::report_session_use)
            .service(revoke_by_id::endpoint::revoke_session_by_id),
    );
}
