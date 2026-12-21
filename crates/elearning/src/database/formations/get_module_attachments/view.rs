use mairie360_api_lib::database::db_interface::{
    id_from_sql, id_to_sql, ApiRequestDto, QueryParam,
};

/// Lists the contents attached to a module, scoped to the parent course so a
/// mismatched `(formation_id, module_id)` pair simply returns no rows. A content without a
/// file (`quiz`, `other`, `link`) has no `file_name` nor `file_url`: its `title` stands in.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct GetModuleAttachmentsQueryView {
    params: Vec<QueryParam>,
}

impl GetModuleAttachmentsQueryView {
    pub fn new(formation_id: u64, module_id: u64) -> Self {
        Self {
            params: vec![
                QueryParam::I32(id_to_sql(module_id)),
                QueryParam::I32(id_to_sql(formation_id)),
            ],
        }
    }

    pub fn module_id(&self) -> u64 {
        id_from_sql(self.params[0].as_i32())
    }

    pub fn formation_id(&self) -> u64 {
        id_from_sql(self.params[1].as_i32())
    }
}

impl ApiRequestDto for GetModuleAttachmentsQueryView {
    fn query_sql(&self) -> &'static str {
        "SELECT to_jsonb(t) FROM ( \
            SELECT ca.id, ca.file_name, ca.title, ca.file_type::text AS file_type, \
                ca.file_url, ca.file_size_bytes \
            FROM course_attachments ca \
            JOIN course_modules cm ON cm.id = ca.module_id \
            WHERE ca.module_id = $1 AND cm.course_id = $2 \
            ORDER BY ca.id \
         ) t"
    }

    fn query_params(&self) -> &[QueryParam] {
        &self.params
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ModuleAttachmentRow {
    id: i32,
    /// `NULL` for a content without a file.
    file_name: Option<String>,
    /// Always set (`NOT NULL`): the name shown for a content without a file.
    title: String,
    file_type: String,
    /// `NULL` for a content without a file.
    file_url: Option<String>,
    file_size_bytes: Option<i64>,
}

impl ModuleAttachmentRow {
    pub fn id(&self) -> i32 {
        self.id
    }

    /// The name of the file, or the title of the content when it has no file.
    pub fn display_name(&self) -> &str {
        self.file_name.as_deref().unwrap_or(&self.title)
    }

    pub fn file_type(&self) -> &str {
        &self.file_type
    }

    pub fn file_url(&self) -> Option<&str> {
        self.file_url.as_deref()
    }

    pub fn file_size_bytes(&self) -> Option<i64> {
        self.file_size_bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn mair_1496_a_content_without_file_deserializes_and_shows_its_title() {
        let row: ModuleAttachmentRow = serde_json::from_value(json!({
            "id": 7, "file_name": null, "title": "Final quiz", "file_type": "quiz",
            "file_url": null, "file_size_bytes": null
        }))
        .unwrap();
        assert_eq!(row.display_name(), "Final quiz");
        assert_eq!(row.file_type(), "quiz");
        assert_eq!(row.file_url(), None);
        assert_eq!(row.file_size_bytes(), None);
    }

    #[test]
    fn mair_1496_a_stored_file_keeps_its_file_name() {
        let row: ModuleAttachmentRow = serde_json::from_value(json!({
            "id": 8, "file_name": "guide.pdf", "title": "Guide", "file_type": "pdf",
            "file_url": "key/guide.pdf", "file_size_bytes": 25
        }))
        .unwrap();
        assert_eq!(row.display_name(), "guide.pdf");
        assert_eq!(row.file_url(), Some("key/guide.pdf"));
    }
}
