use mairie360_api_lib::database::db_interface::{id_to_sql, ApiRequestDto, QueryParam};

/// The fields of a file (content) an administrator sets, bound as a JSON object. `url` is only
/// stored for a `link`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FileFields {
    pub title: String,
    pub description: Option<String>,
    pub file_type: String,
    pub duration_seconds: Option<u32>,
    pub is_required: bool,
    pub sort_order: i32,
    pub url: Option<String>,
    /// Object key of the uploaded file of a new stored content (`pdf`, `video`).
    pub file_key: Option<String>,
    /// File name of that upload, shown to the agents.
    pub file_name: Option<String>,
    /// Size of that upload in bytes, read from the storage.
    pub file_size_bytes: Option<u64>,
}

/// A file of a batch: `id` is set for a file to update (it moves to `module_id`), `None` for a
/// new one.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
struct FileRow<'a> {
    id: Option<i32>,
    module_id: i32,
    #[serde(flatten)]
    fields: &'a FileFields,
}

/// Inserts and updates the files of every module of a course in one statement (MAIR-1432): a
/// file with an id is updated and moved to its module, the others are inserted. Run it with
/// `execute`.
///
/// `file_url` holds the URL of a `link`, or the object key of a new uploaded file (with its name and
/// size). A kept stored file (video, PDF...) keeps its object key:
/// only its metadata change. A `link` turned into a `quiz` or `other` loses its URL. The name of
/// a content without a stored file follows its title.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SaveFilesQueryView {
    params: Vec<QueryParam>,
}

impl SaveFilesQueryView {
    /// `files` holds, in order, the module of each file, its id when it exists and its fields.
    pub fn new(files: &[(u64, Option<u64>, FileFields)]) -> Self {
        let rows: Vec<FileRow> = files
            .iter()
            .map(|(module_id, id, fields)| FileRow {
                id: id.map(id_to_sql),
                module_id: id_to_sql(*module_id),
                fields,
            })
            .collect();
        Self {
            params: vec![QueryParam::Text(
                serde_json::to_string(&rows).unwrap_or_default(),
            )],
        }
    }
}

impl ApiRequestDto for SaveFilesQueryView {
    fn query_sql(&self) -> &'static str {
        "WITH input AS ( \
            SELECT (t.j->>'id')::int AS id, (t.j->>'module_id')::int AS module_id, t.j AS j \
            FROM jsonb_array_elements($1::jsonb) AS t(j) \
         ), updated AS ( \
            UPDATE course_attachments ca SET module_id = i.module_id, \
                title = i.j->>'title', description = i.j->>'description', \
                file_type = (i.j->>'file_type')::attachment_type, \
                duration_seconds = (i.j->>'duration_seconds')::int, \
                is_required = (i.j->>'is_required')::boolean, \
                sort_order = (i.j->>'sort_order')::int, \
                file_url = CASE \
                    WHEN i.j->>'file_type' = 'link' THEN i.j->>'url' \
                    WHEN ca.file_type = 'link' THEN NULL \
                    ELSE ca.file_url \
                END, \
                file_name = CASE \
                    WHEN i.j->>'file_type' IN ('link', 'quiz', 'other') THEN i.j->>'title' \
                    ELSE ca.file_name \
                END \
            FROM input i \
            WHERE ca.id = i.id \
            RETURNING ca.id \
         ) \
         INSERT INTO course_attachments (module_id, file_name, title, description, file_type, \
            file_url, file_size_bytes, duration_seconds, is_required, sort_order) \
         SELECT module_id, COALESCE(j->>'file_name', j->>'title'), j->>'title', \
            j->>'description', (j->>'file_type')::attachment_type, \
            CASE WHEN j->>'file_type' = 'link' THEN j->>'url' ELSE j->>'file_key' END, \
            (j->>'file_size_bytes')::bigint, \
            (j->>'duration_seconds')::int, (j->>'is_required')::boolean, \
            (j->>'sort_order')::int \
         FROM input WHERE id IS NULL"
    }

    fn query_params(&self) -> &[QueryParam] {
        &self.params
    }
}
