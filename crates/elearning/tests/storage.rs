//! Tests unitaires du module `src/storage/` — aucun accès réseau : la signature
//! d'une URL presignée S3 est purement locale.

use elearning_api::storage::file_storage::mime_for;

// ---------------------------------------------------------------------------
// mime_for
// ---------------------------------------------------------------------------

#[test]
fn mime_for_maps_known_types() {
    assert_eq!(mime_for("pdf"), "application/pdf");
    assert_eq!(mime_for("video"), "video/mp4");
    assert_eq!(mime_for("something-else"), "application/octet-stream");
}
