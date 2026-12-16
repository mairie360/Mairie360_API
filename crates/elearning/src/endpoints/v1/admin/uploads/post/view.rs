use std::collections::BTreeMap;

use utoipa::ToSchema;

use crate::endpoints::v1::admin::uploads::key::{rule_for, safe_file_name};
use crate::endpoints::v1::formations::catalog::view::ContentKind;
use crate::endpoints::validation::{Validate, ValidationError};

/// The file an administrator is about to upload.
#[derive(Debug, Clone, serde::Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct UploadBody {
    /// Type of the content the file is for: `pdf` (`application/pdf`, 50 MiB at most) or `video`
    /// (`video/mp4`, 500 MiB at most).
    #[schema(example = "pdf")]
    pub file_type: ContentKind,
    /// Name of the file on the administrator's computer (1 to 255 characters). The agents see it
    /// reduced to letters, digits, `.`, `-` and `_` (other characters become `_`, 100 at most).
    #[schema(example = "gdpr-guide.pdf", min_length = 1, max_length = 255)]
    pub file_name: String,
    /// MIME type of the file: must be the one of `file_type`. The upload URL only accepts it.
    #[schema(example = "application/pdf")]
    pub content_type: String,
    /// Size of the file in bytes (1 to the limit of `file_type`). The upload URL only accepts it.
    #[schema(example = 482_133, minimum = 1)]
    pub size_bytes: u64,
}

impl Validate for UploadBody {
    fn validate(&self) -> Result<(), ValidationError> {
        let Some(rule) = rule_for(self.file_type) else {
            return Err(ValidationError::new(
                "file_type",
                "only a pdf or a video can be uploaded",
            ));
        };
        if self.file_name.chars().count() > 255 || safe_file_name(&self.file_name).is_none() {
            return Err(ValidationError::new(
                "file_name",
                "must hold 1 to 255 characters, at least one letter or digit",
            ));
        }
        if self.content_type != rule.content_type {
            return Err(ValidationError::new(
                "content_type",
                &format!(
                    "must be {} for a {}",
                    rule.content_type,
                    self.file_type.as_db()
                ),
            ));
        }
        if self.size_bytes == 0 || self.size_bytes > rule.max_size_bytes {
            return Err(ValidationError::new(
                "size_bytes",
                &format!(
                    "must be between 1 and {} for a {}",
                    rule.max_size_bytes,
                    self.file_type.as_db()
                ),
            ));
        }
        Ok(())
    }
}

/// Where and how to send the file.
#[derive(Debug, serde::Serialize, ToSchema)]
pub struct UploadView {
    /// Key of the file in the storage: give it as `upload_key` to the content of the formation
    /// (`POST` / `PATCH /api/v1/admin/elearning/formations/…`) once the file is sent.
    #[schema(example = "formations/pdf/3f0c6c1e-8a7d-4b9e-9a51-2c4f7d2b9e10/gdpr-guide.pdf")]
    pub upload_key: String,
    /// Presigned URL the browser sends the file to, with `method` and exactly `headers`.
    #[schema(
        example = "https://s3.fr-par.scw.cloud/bucket/formations/pdf/3f0c6c1e-8a7d-4b9e-9a51-2c4f7d2b9e10/gdpr-guide.pdf?X-Amz-Signature=…"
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
    /// The file name the agents will see.
    #[schema(example = "gdpr-guide.pdf")]
    pub file_name: String,
}
