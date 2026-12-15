use crate::endpoints::v1::formations::formation_id::module_id::attachment_id::doc::AttachmentIdDoc;
use crate::endpoints::v1::formations::formation_id::module_id::complete::endpoint::{
    __path_complete_module, CompleteModuleBody,
};
use crate::endpoints::v1::formations::formation_id::module_id::get::endpoint::__path_get_module;
use crate::endpoints::v1::formations::formation_id::module_id::get::view::GetModuleResponseView;

use utoipa::OpenApi;

#[derive(OpenApi)]
#[openapi(nest(
    (path = "/", api = Doc),
    (path = "/{attachment_id}", api = AttachmentIdDoc),
))]
pub struct ModuleIdDoc;

#[derive(OpenApi)]
#[openapi(
    paths(get_module, complete_module),
    components(schemas(GetModuleResponseView, CompleteModuleBody))
)]
struct Doc;
