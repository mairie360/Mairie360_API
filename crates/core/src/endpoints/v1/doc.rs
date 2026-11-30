use super::admin::doc::AdminDoc;
use super::auth::doc::AuthDoc;
use super::groups::doc::GroupsDoc;
use super::ressources::doc::RessourcesDoc;
use super::roles::doc::RolesDoc;
use super::search::doc::SearchDoc;
use super::sessions::doc::SessionsDoc;
use super::user::doc::UserDoc;
use utoipa::OpenApi;

#[derive(OpenApi)]
#[openapi(nest(
    (path = "/admin", api = AdminDoc),
    (path = "/auth", api = AuthDoc),
    (path = "/groups", api = GroupsDoc),
    (path = "/ressources", api = RessourcesDoc),
    (path = "/roles", api = RolesDoc),
    (path = "/sessions", api = SessionsDoc),
    (path = "/user/search", api = SearchDoc),
    (path = "/user", api = UserDoc),
))]
pub struct V1Doc;
