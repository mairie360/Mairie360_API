//! The uploaded files a formation names must exist in the storage before the formation is written.

use std::collections::HashMap;

use futures_util::future::join_all;

use crate::endpoints::v1::admin::formations::post::view::CourseBody;
use crate::endpoints::validation::ValidationError;
use crate::storage::FileStorage;

/// Why the uploads of a body were refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UploadCheckError {
    /// No file was sent with this key: the text of the `400`, naming the field.
    Missing(String),
    /// The storage could not be read.
    Storage,
}

/// The size in bytes of every new uploaded file of `body`, by key. The storage is asked for all of
/// them at once.
///
/// # Errors
///
/// [`UploadCheckError::Missing`] for the first key without a file, [`UploadCheckError::Storage`]
/// when the storage could not answer.
pub async fn uploaded_sizes(
    storage: &dyn FileStorage,
    body: &CourseBody,
) -> Result<HashMap<String, u64>, UploadCheckError> {
    let uploads = body.new_uploads();
    let sizes = join_all(uploads.iter().map(|(_, key)| storage.object_size(key))).await;
    let mut found = HashMap::with_capacity(uploads.len());
    for ((field, key), size) in uploads.into_iter().zip(sizes) {
        match size {
            Ok(Some(size)) => {
                found.insert(key, size);
            }
            Ok(None) => {
                return Err(UploadCheckError::Missing(
                    ValidationError::new(&field, "no file was uploaded with this key").to_string(),
                ))
            }
            Err(error) => {
                // `object_size` builds its errors without the key, so this line names no file.
                tracing::error!(context = "uploaded_sizes", "{error}");
                return Err(UploadCheckError::Storage);
            }
        }
    }
    Ok(found)
}
