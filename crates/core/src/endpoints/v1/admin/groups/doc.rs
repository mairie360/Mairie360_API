use utoipa::OpenApi;

use crate::endpoints::v1::admin::groups::get::endpoint::__path_admin_get_groups;

#[derive(OpenApi)]
#[openapi(
    paths(admin_get_groups),
    components(schemas(super::get::view::AdminGetGroupsResultView))
)]
pub struct GroupsDoc;
