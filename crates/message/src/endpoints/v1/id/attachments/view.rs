use std::collections::BTreeMap;

use utoipa::ToSchema;

use crate::endpoints::v1::id::attachments::rules::{
    is_allowed_content_type, ALLOWED_CONTENT_TYPES, MAX_FILE_NAME_LENGTH, MAX_SIZE_BYTES,
};
use crate::endpoints::validation::{check_description, Validate, ValidationError};

/// The file a member is about to attach.
#[derive(Debug, Clone, serde::Deserialize, ToSchema)]
pub struct SignAttachmentView {
    /// Name of the file, shown to the members and used for its download (1 to 255 characters,
    /// at least one visible character, no control character).
    #[schema(example = "Compte rendu.pdf", min_length = 1, max_length = 255)]
    pub file_name: String,
    /// MIME type of the file: an office document, a PDF, an image, text or a zip archive. The
    /// upload URL only accepts it.
    #[schema(example = "application/pdf")]
    pub content_type: String,
    /// Size of the file in bytes (1 to 26214400, 25 MiB). The upload URL only accepts it.
    #[schema(example = 245_760, minimum = 1, maximum = 26_214_400)]
    pub size_bytes: u64,
}

impl Validate for SignAttachmentView {
    fn validate(&self) -> Result<(), ValidationError> {
        if self.file_name.trim().is_empty() {
            return Err(ValidationError::new("file_name", "must not be empty"));
        }
        check_description("file_name", &self.file_name, MAX_FILE_NAME_LENGTH)?;
        if self.file_name.contains(['\n', '\r', '\t']) {
            return Err(ValidationError::new(
                "file_name",
                "must not contain line breaks nor tabs",
            ));
        }
        if !is_allowed_content_type(&self.content_type) {
            return Err(ValidationError::new(
                "content_type",
                &format!("must be one of {}", ALLOWED_CONTENT_TYPES.join(", ")),
            ));
        }
        if self.size_bytes == 0 || self.size_bytes > MAX_SIZE_BYTES {
            return Err(ValidationError::new(
                "size_bytes",
                &format!("must be between 1 and {MAX_SIZE_BYTES}"),
            ));
        }
        Ok(())
    }
}

/// Where and how to send the file, and the id the message then names.
#[derive(Debug, serde::Serialize, ToSchema)]
pub struct AttachmentUploadView {
    /// Id of the attachment: give it in `attachment_ids` of `POST /api/v1/chats/{chat_id}/messages/`
    /// once the file is sent.
    #[schema(example = 31)]
    pub id: u64,
    /// Presigned URL the browser sends the file to, with `method` and exactly `headers`.
    #[schema(
        example = "https://s3.fr-par.scw.cloud/bucket/messages/5/3f0c6c1e-8a7d-4b9e-9a51-2c4f7d2b9e10?X-Amz-Signature=…"
    )]
    pub upload_url: String,
    /// HTTP method of the upload: always `PUT`.
    #[schema(example = "PUT")]
    pub method: String,
    /// Headers the upload must carry (they are signed): `Content-Type`.
    #[schema(example = json!({ "Content-Type": "application/pdf" }))]
    pub headers: BTreeMap<String, String>,
    /// Seconds the URL stays valid.
    #[schema(example = 900)]
    pub expires_in_seconds: u32,
}

/// Where to download a file.
#[derive(Debug, serde::Serialize, ToSchema)]
pub struct AttachmentDownloadView {
    /// Id of the attachment.
    #[schema(example = 31)]
    pub id: u64,
    /// Presigned URL that downloads the file under its name (`Content-Disposition: attachment`).
    #[schema(
        example = "https://s3.fr-par.scw.cloud/bucket/messages/5/3f0c6c1e-8a7d-4b9e-9a51-2c4f7d2b9e10?response-content-disposition=attachment…"
    )]
    pub url: String,
    /// Name of the file.
    #[schema(example = "Compte rendu.pdf")]
    pub file_name: String,
    /// MIME type of the file.
    #[schema(example = "application/pdf")]
    pub content_type: String,
    /// Size of the file in bytes.
    #[schema(example = 245_760)]
    pub size_bytes: u64,
    /// Seconds the URL stays valid.
    #[schema(example = 900)]
    pub expires_in_seconds: u32,
}

/// Path parameters of an attachment.
#[derive(serde::Deserialize, utoipa::IntoParams, ToSchema)]
#[into_params(parameter_in = Path)]
pub struct AttachmentPathParams {
    /// Id of the conversation.
    #[param(example = 5)]
    pub chat_id: u64,
    /// Id of the attachment.
    #[param(example = 31)]
    pub attachment_id: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(file_name: &str, content_type: &str, size_bytes: u64) -> SignAttachmentView {
        SignAttachmentView {
            file_name: file_name.to_string(),
            content_type: content_type.to_string(),
            size_bytes,
        }
    }

    #[test]
    fn mair_1321_a_document_of_25_mib_is_accepted() {
        assert!(
            body("Compte rendu été.pdf", "application/pdf", MAX_SIZE_BYTES)
                .validate()
                .is_ok()
        );
    }

    #[test]
    fn mair_1321_an_upload_out_of_bounds_is_refused_on_its_field() {
        for (view, field) in [
            (body("  ", "application/pdf", 10), "file_name"),
            (body("a\nb.pdf", "application/pdf", 10), "file_name"),
            (body(&"a".repeat(256), "application/pdf", 10), "file_name"),
            (body("page.html", "text/html", 10), "content_type"),
            (body("a.pdf", "application/pdf", 0), "size_bytes"),
            (
                body("a.pdf", "application/pdf", MAX_SIZE_BYTES + 1),
                "size_bytes",
            ),
        ] {
            let error = view.validate().unwrap_err().to_string();
            assert!(error.contains(&format!("`{field}`")), "{error}");
        }
    }
}
