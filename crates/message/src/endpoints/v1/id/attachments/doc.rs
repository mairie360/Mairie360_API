use crate::endpoints::v1::id::attachments::endpoint::{
    __path_download_attachment, __path_sign_attachment,
};
use crate::endpoints::v1::id::attachments::view::{
    AttachmentDownloadView, AttachmentPathParams, AttachmentUploadView, SignAttachmentView,
};
use utoipa::OpenApi;

#[derive(OpenApi)]
#[openapi(
    paths(sign_attachment, download_attachment),
    components(schemas(
        SignAttachmentView,
        AttachmentUploadView,
        AttachmentDownloadView,
        AttachmentPathParams
    ))
)]
struct Doc;

#[derive(OpenApi)]
#[openapi(nest(
    (path = "/", api = Doc),
))]
pub struct AttachmentsDoc;
