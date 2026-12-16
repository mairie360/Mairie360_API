use crate::endpoints::v1::admin::uploads::post::endpoint::__path_create_upload;
use crate::endpoints::v1::admin::uploads::post::view::{UploadBody, UploadView};
use utoipa::OpenApi;

#[derive(OpenApi)]
#[openapi(paths(create_upload), components(schemas(UploadBody, UploadView)))]
pub struct UploadsDoc;
