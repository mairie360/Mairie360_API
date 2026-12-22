use crate::database::ids::id_to_sql_i64;
use crate::endpoints::pagination::PageQuery;
use std::fmt::Display;

use mairie360_api_lib::database::db_interface::{ApiRequestDto, QueryParam};

/// Page `limit` / `offset` of every group of the platform, whoever its members are (MAIR-1508).
/// It checks no right: only the administration scope may run it.
#[derive(serde::Deserialize)]
pub struct GetAllGroupsQueryView {
    page: PageQuery,
    params: Vec<QueryParam>,
}

impl GetAllGroupsQueryView {
    #[must_use]
    pub fn new(page: PageQuery) -> Self {
        Self {
            page,
            params: vec![
                QueryParam::I64(id_to_sql_i64(page.limit())),
                QueryParam::I64(id_to_sql_i64(page.offset())),
            ],
        }
    }
}

impl ApiRequestDto for GetAllGroupsQueryView {
    fn query_sql(&self) -> &'static str {
        "SELECT row_to_json(t) FROM (\
            SELECT g.*, (SELECT count(pg.group_id) FROM project_groups pg WHERE pg.group_id = g.id)::int AS project_count FROM groups g \
            ORDER BY g.name, g.id LIMIT $1 OFFSET $2\
        ) t"
    }

    fn query_params(&self) -> &[QueryParam] {
        &self.params
    }
}

impl Display for GetAllGroupsQueryView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "GetAllGroups: limit = {}, offset = {}",
            self.page.limit(),
            self.page.offset()
        )
    }
}
