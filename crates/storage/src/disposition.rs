//! The `Content-Disposition` of the presigned downloads.

/// `Content-Disposition` of a download named `file_name`: an ASCII `filename` every browser
/// reads (anything outside printable ASCII, quotes and backslashes become `_`) and the exact
/// name as an RFC 5987 `filename*` (UTF-8, percent-encoded), which browsers prefer.
pub fn attachment_disposition(file_name: &str) -> String {
    let fallback: String = file_name
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() && c != '"' && c != '\\' || c == ' ' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let mut encoded = String::with_capacity(file_name.len() * 3);
    for byte in file_name.bytes() {
        if byte.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    format!("attachment; filename=\"{fallback}\"; filename*=UTF-8''{encoded}")
}

#[cfg(test)]
mod tests {
    use super::attachment_disposition;

    #[test]
    fn mair_1321_a_french_name_is_downloaded_under_its_own_name() {
        assert_eq!(
            attachment_disposition("Compte rendu été.pdf"),
            "attachment; filename=\"Compte rendu _t_.pdf\"; filename*=UTF-8''Compte%20rendu%20%C3%A9t%C3%A9.pdf"
        );
    }

    #[test]
    fn mair_1321_quotes_and_backslashes_cannot_break_the_header() {
        let header = attachment_disposition("a\"b\\c;.txt");
        assert!(header
            .starts_with("attachment; filename=\"a_b_c;.txt\"; filename*=UTF-8''a%22b%5Cc%3B.txt"));
    }
}
