use mairie360_api_lib::database::db_interface::{id_to_sql, ApiRequestDto, QueryParam};

/// Most recent written reviews returned for a formation.
pub const MAX_REVIEWS: i64 = 100;

/// The written reviews of a formation (MAIR-1433): one row per review, most recent first, at most
/// [`MAX_REVIEWS`]. Read with `fetch_all`. It does not check who asks: the handler first checks the
/// enrolment with `IsEnrolledQueryView`. Archived accounts keep their review, under their name.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ListReviewsQueryView {
    params: Vec<QueryParam>,
}

impl ListReviewsQueryView {
    pub fn new(formation_id: u64) -> Self {
        Self {
            params: vec![
                QueryParam::I32(id_to_sql(formation_id)),
                QueryParam::I64(MAX_REVIEWS),
            ],
        }
    }
}

impl ApiRequestDto for ListReviewsQueryView {
    fn query_sql(&self) -> &'static str {
        "SELECT to_jsonb(t) FROM ( \
            SELECT cr.user_id, u.first_name || ' ' || u.last_name AS author, cr.rating, cr.comment, \
                to_char(cr.updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') AS updated_at \
            FROM course_ratings cr JOIN users u ON u.id = cr.user_id \
            WHERE cr.course_id = $1 AND cr.comment IS NOT NULL \
            ORDER BY cr.updated_at DESC, cr.user_id \
            LIMIT $2 \
         ) t"
    }

    fn query_params(&self) -> &[QueryParam] {
        &self.params
    }
}
