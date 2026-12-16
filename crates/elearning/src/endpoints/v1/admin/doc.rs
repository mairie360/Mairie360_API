use crate::endpoints::v1::admin::formations::doc::FormationsDoc;
use crate::endpoints::v1::admin::stats::doc::StatsDoc;
use crate::endpoints::v1::admin::uploads::doc::UploadsDoc;
use crate::endpoints::v1::admin::users::doc::UsersDoc;
use utoipa::OpenApi;

#[derive(OpenApi)]
#[openapi(nest(
    (path = "/users", api = UsersDoc),
    (path = "/formations", api = FormationsDoc),
    (path = "/stats/", api = StatsDoc),
    (path = "/uploads/", api = UploadsDoc)
))]
pub struct AdminDoc;
