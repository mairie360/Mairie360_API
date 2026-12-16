//! The object storage of the API (crate `object_storage`), and how the e-learning module types the
//! files it serves.

pub use object_storage::{FileStorage, S3FileStorage, StorageError};

/// Maps the `attachment_type` enum text stored in Postgres to a MIME type.
pub fn mime_for(file_type: &str) -> &'static str {
    match file_type {
        "pdf" => "application/pdf",
        "video" => "video/mp4",
        _ => "application/octet-stream",
    }
}
