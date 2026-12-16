//! Object storage of the API: the Scaleway S3 bucket that holds the course files of the
//! e-learning module (`formations/` prefix) and the attachments of the messages (`messages/`).
//!
//! The bucket is private and the API never relays a file: it signs short-lived URLs instead.
//! A presigned `PUT` lets the browser send a file straight to the bucket, bound to its content
//! type and size; [`FileStorage::object_size`] then checks the object really arrived before the
//! key is recorded. A presigned `GET` lets a reader open the file, either inline
//! ([`FileStorage::presigned_view_url`]) or as a download under its own name
//! ([`FileStorage::presigned_download_url`]).

//!
//! The code sits in modules (`lib.rs` is left out of the coverage gate, like in every crate).

mod disposition;
mod file_storage;

pub use disposition::attachment_disposition;
pub use file_storage::{FileStorage, S3FileStorage, StorageError};
