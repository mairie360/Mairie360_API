//! Every group of the platform, for the administration (MAIR-1508). A group is then read, edited and
//! deleted, and its members managed, through `/api/v1/groups/{group_id}/`, whose rights already let
//! an administrator in without being a member.
pub mod doc;
mod get;

use actix_web::web;

pub fn config(cfg: &mut web::ServiceConfig) {
    cfg.service(web::scope("/groups").service(get::endpoint::admin_get_groups));
}
