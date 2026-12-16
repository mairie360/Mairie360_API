//! What a member may attach to a message, and where the files are stored.

/// Prefix of the attachments in the bucket of the API (the course files are under `formations/`).
pub const PREFIX: &str = "messages";
/// Largest file a member may attach: 25 MiB.
pub const MAX_SIZE_BYTES: u64 = 25 * 1024 * 1024;
/// Most files one message may carry.
pub const MAX_ATTACHMENTS_PER_MESSAGE: usize = 10;
/// Longest file name kept (`message_attachments.file_name` is `VARCHAR(255)`).
pub const MAX_FILE_NAME_LENGTH: usize = 255;

/// The types a member may attach: office documents, PDFs, images, text and archives. Anything else
/// (executables, HTML, SVG, scripts) is refused, since the file is opened by other agents.
pub const ALLOWED_CONTENT_TYPES: [&str; 16] = [
    "application/pdf",
    "image/png",
    "image/jpeg",
    "image/gif",
    "image/webp",
    "text/plain",
    "text/csv",
    "application/msword",
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
    "application/vnd.ms-excel",
    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    "application/vnd.ms-powerpoint",
    "application/vnd.openxmlformats-officedocument.presentationml.presentation",
    "application/vnd.oasis.opendocument.text",
    "application/vnd.oasis.opendocument.spreadsheet",
    "application/zip",
];

pub fn is_allowed_content_type(content_type: &str) -> bool {
    ALLOWED_CONTENT_TYPES.contains(&content_type)
}

/// A new key for a file of chat `chat_id`: no file name nor user in it, the name is in Postgres.
pub fn new_key(chat_id: u64) -> String {
    format!("{PREFIX}/{chat_id}/{}", uuid::Uuid::new_v4())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mair_1321_keys_are_per_chat_and_unguessable() {
        let key = new_key(42);
        let mut parts = key.split('/');
        assert_eq!(parts.next(), Some("messages"));
        assert_eq!(parts.next(), Some("42"));
        assert!(parts
            .next()
            .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok()));
        assert_eq!(parts.next(), None);
        assert_ne!(new_key(42), key);
    }

    #[test]
    fn mair_1321_scripts_and_pages_cannot_be_attached() {
        assert!(is_allowed_content_type("application/pdf"));
        for refused in [
            "text/html",
            "image/svg+xml",
            "application/x-msdownload",
            "application/javascript",
            "",
        ] {
            assert!(!is_allowed_content_type(refused), "{refused}");
        }
    }
}
