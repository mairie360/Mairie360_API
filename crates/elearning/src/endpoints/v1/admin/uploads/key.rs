//! Object keys of the uploaded course files: `formations/<type>/<uuid>/<file name>`.
//!
//! The type (`pdf` / `video`) is part of the key, so a key signed for a PDF cannot become the file
//! of a video content; the random uuid makes every key unique and unguessable; the last segment is
//! the file name the agents see, reduced to safe characters.

use crate::endpoints::v1::formations::catalog::view::ContentKind;

/// Prefix of every uploaded course file in the bucket.
pub const PREFIX: &str = "formations";
/// Longest file name kept in a key (and stored as the content's `file_name`).
pub const MAX_FILE_NAME_LENGTH: usize = 100;
/// Longest key accepted in a request.
pub const MAX_KEY_LENGTH: usize = 255;

/// What a type of content may be uploaded as: its MIME type and its largest size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UploadRule {
    pub content_type: &'static str,
    pub max_size_bytes: u64,
}

/// The upload rule of a type of content, `None` when it cannot be uploaded.
pub fn rule_for(kind: ContentKind) -> Option<UploadRule> {
    match kind {
        ContentKind::Pdf => Some(UploadRule {
            content_type: "application/pdf",
            max_size_bytes: 50 * 1024 * 1024,
        }),
        ContentKind::Video => Some(UploadRule {
            content_type: "video/mp4",
            max_size_bytes: 500 * 1024 * 1024,
        }),
        _ => None,
    }
}

/// The file name reduced to letters, digits, `.`, `-` and `_` (anything else becomes `_`), at
/// most [`MAX_FILE_NAME_LENGTH`] characters; `None` when nothing usable is left.
pub fn safe_file_name(name: &str) -> Option<String> {
    let safe: String = name
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let safe = safe.trim_start_matches('.');
    let safe: String = safe.chars().take(MAX_FILE_NAME_LENGTH).collect();
    (!safe.is_empty() && safe.chars().any(|c| c.is_ascii_alphanumeric())).then_some(safe)
}

/// A new key for a file of `kind` named `file_name` (already made safe).
pub fn new_key(kind: ContentKind, file_name: &str) -> String {
    format!(
        "{PREFIX}/{}/{}/{file_name}",
        kind.as_db(),
        uuid::Uuid::new_v4()
    )
}

/// The file name of `key` when it is a key [`new_key`] made for `kind`, `None` otherwise.
pub fn file_name_of(key: &str, kind: ContentKind) -> Option<&str> {
    if key.len() > MAX_KEY_LENGTH {
        return None;
    }
    let mut parts = key.split('/');
    let (Some(prefix), Some(kind_part), Some(id), Some(name), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return None;
    };
    let valid = prefix == PREFIX
        && kind_part == kind.as_db()
        && rule_for(kind).is_some()
        && uuid::Uuid::parse_str(id).is_ok_and(|uuid| uuid.hyphenated().to_string() == id)
        && safe_file_name(name).as_deref() == Some(name);
    valid.then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_are_reduced_to_safe_characters() {
        assert_eq!(
            safe_file_name("Guide RGPD é.pdf").as_deref(),
            Some("Guide_RGPD__.pdf")
        );
        assert_eq!(
            safe_file_name("../../etc/passwd").as_deref(),
            Some("_.._etc_passwd")
        );
        assert_eq!(safe_file_name("...").as_deref(), None);
        assert_eq!(safe_file_name("  ").as_deref(), None);
        assert_eq!(
            safe_file_name(&"a".repeat(300)).map(|n| n.len()),
            Some(MAX_FILE_NAME_LENGTH)
        );
    }

    #[test]
    fn a_key_is_only_accepted_for_its_own_type() {
        let key = new_key(ContentKind::Pdf, "guide.pdf");
        assert_eq!(file_name_of(&key, ContentKind::Pdf), Some("guide.pdf"));
        assert_eq!(file_name_of(&key, ContentKind::Video), None);
        assert_eq!(file_name_of(&key, ContentKind::Link), None);
    }

    #[test]
    fn foreign_or_forged_keys_are_refused() {
        let id = uuid::Uuid::new_v4();
        for key in [
            format!("messages/pdf/{id}/guide.pdf"),
            "formations/pdf/not-a-uuid/guide.pdf".to_string(),
            format!("formations/pdf/{id}/../guide.pdf"),
            format!("formations/pdf/{id}/sub/guide.pdf"),
            format!("formations/pdf/{id}/guide pdf"),
            format!("formations/pdf/{id}/"),
            format!("formations/document/{id}/guide.pdf"),
            "s3/secret-key".to_string(),
        ] {
            let kind = if key.contains("/document/") {
                ContentKind::Document
            } else {
                ContentKind::Pdf
            };
            assert_eq!(file_name_of(&key, kind), None, "{key}");
        }
    }
}
