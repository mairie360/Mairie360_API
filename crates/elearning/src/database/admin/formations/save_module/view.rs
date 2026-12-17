use mairie360_api_lib::database::db_interface::{
    id_from_sql, id_to_sql, ApiRequestDto, QueryParam,
};

/// The fields of a module an administrator sets, bound as a JSON object.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ModuleFields {
    pub name: String,
    pub description: Option<String>,
    pub sort_order: i32,
}

/// A module of a batch: `id` is set for a module of the course to update, `None` for a new one.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
struct ModuleRow<'a> {
    id: Option<i32>,
    #[serde(flatten)]
    fields: &'a ModuleFields,
}

/// Inserts and updates every module of a course in one statement (MAIR-1432): a module with an
/// id is updated, the others are inserted, and `fetch_one::<Vec<i32>>` reads the ids of the
/// modules in the order of the batch. An update of a module that is not in the course writes
/// nothing and leaves no id (the caller checked the ids first, under the lock of the course row),
/// so the answer is shorter than the batch.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SaveModulesQueryView {
    params: Vec<QueryParam>,
}

impl SaveModulesQueryView {
    pub fn new(formation_id: u64, modules: &[(Option<u64>, ModuleFields)]) -> Self {
        let rows: Vec<ModuleRow> = modules
            .iter()
            .map(|(id, fields)| ModuleRow {
                id: id.map(id_to_sql),
                fields,
            })
            .collect();
        Self {
            params: vec![
                QueryParam::I32(id_to_sql(formation_id)),
                QueryParam::Text(serde_json::to_string(&rows).unwrap_or_default()),
            ],
        }
    }

    pub fn formation_id(&self) -> u64 {
        id_from_sql(self.params[0].as_i32())
    }
}

impl ApiRequestDto for SaveModulesQueryView {
    fn query_sql(&self) -> &'static str {
        // New rows get their ids in the order of `ORDER BY idx` (one sequence, drawn row by row),
        // so ranking the new ids and the new positions pairs them again.
        "WITH input AS ( \
            SELECT t.ord::int AS idx, (t.j->>'id')::int AS id, t.j->>'name' AS name, \
                t.j->>'description' AS description, (t.j->>'sort_order')::int AS sort_order \
            FROM jsonb_array_elements($2::jsonb) WITH ORDINALITY AS t(j, ord) \
         ), updated AS ( \
            UPDATE course_modules m SET title = i.name, content = i.description, \
                sort_order = i.sort_order \
            FROM input i \
            WHERE m.id = i.id AND m.course_id = $1 \
            RETURNING m.id, i.idx \
         ), inserted AS ( \
            INSERT INTO course_modules (course_id, title, content, sort_order) \
            SELECT $1, name, description, sort_order FROM input WHERE id IS NULL ORDER BY idx \
            RETURNING id \
         ), new_ids AS ( \
            SELECT id, row_number() OVER (ORDER BY id) AS rn FROM inserted \
         ), new_positions AS ( \
            SELECT idx, row_number() OVER (ORDER BY idx) AS rn FROM input WHERE id IS NULL \
         ) \
         SELECT COALESCE(jsonb_agg(r.id ORDER BY r.idx), '[]'::jsonb) FROM ( \
            SELECT id, idx FROM updated \
            UNION ALL \
            SELECT n.id, p.idx FROM new_ids n JOIN new_positions p USING (rn) \
         ) r"
    }

    fn query_params(&self) -> &[QueryParam] {
        &self.params
    }
}
