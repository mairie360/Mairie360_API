use mairie360_api_lib::database::db_interface::{id_to_sql, ApiRequestDto, QueryParam};

/// Publishes the written review of a formation (MAIR-1433): the rating (1 to 5) and its comment, one
/// per `(user_id, course_id)` of `course_ratings`, replacing the one given before. Same rules as
/// [`RateFormationQueryView`](super::rate_formation::view::RateFormationQueryView): only a user
/// enrolled in the formation who completed it writes, in one statement (MAIR-420) that locks the
/// enrolment `FOR SHARE`. Read it with `fetch_one` into a [`PublishReviewRow`]; nothing is written
/// unless [`PublishReviewRow::completed`].
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PublishReviewQueryView {
    params: Vec<QueryParam>,
}

impl PublishReviewQueryView {
    pub fn new(user_id: u64, formation_id: u64, rating: u8, comment: &str) -> Self {
        Self {
            params: vec![
                QueryParam::I32(id_to_sql(user_id)),
                QueryParam::I32(id_to_sql(formation_id)),
                QueryParam::I32(i32::from(rating)),
                QueryParam::Text(comment.trim().to_string()),
            ],
        }
    }
}

impl ApiRequestDto for PublishReviewQueryView {
    fn query_sql(&self) -> &'static str {
        "WITH enrolment AS ( \
            SELECT status FROM user_courses WHERE user_id = $1 AND course_id = $2 FOR SHARE \
         ), decision AS ( \
            SELECT EXISTS(SELECT 1 FROM enrolment) AS enrolled, \
                EXISTS(SELECT 1 FROM enrolment WHERE status = 'completed') AS completed \
         ), upserted AS ( \
            INSERT INTO course_ratings (user_id, course_id, rating, comment) \
            SELECT $1, $2, $3::smallint, $4 FROM decision WHERE completed \
            ON CONFLICT (user_id, course_id) \
            DO UPDATE SET rating = EXCLUDED.rating, comment = EXCLUDED.comment, updated_at = now() \
            RETURNING user_id, rating, comment, updated_at \
         ) \
         SELECT to_jsonb(t) FROM ( \
            SELECT d.enrolled, d.completed, \
                (SELECT user_id FROM upserted) AS user_id, \
                (SELECT u.first_name || ' ' || u.last_name FROM users u WHERE u.id = $1) AS author, \
                (SELECT rating FROM upserted) AS rating, \
                (SELECT comment FROM upserted) AS comment, \
                (SELECT to_char(updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') \
                    FROM upserted) AS updated_at \
            FROM decision d \
         ) t"
    }

    fn query_params(&self) -> &[QueryParam] {
        &self.params
    }
}

/// Outcome of a [`PublishReviewQueryView`]; the review fields are `None` when nothing was written.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PublishReviewRow {
    enrolled: bool,
    completed: bool,
    user_id: Option<i32>,
    author: Option<String>,
    rating: Option<i16>,
    comment: Option<String>,
    updated_at: Option<String>,
}

impl PublishReviewRow {
    pub fn enrolled(&self) -> bool {
        self.enrolled
    }

    pub fn completed(&self) -> bool {
        self.completed
    }

    /// The review as recorded, `None` when nothing was written.
    pub fn into_review(self) -> Option<ReviewRow> {
        Some(ReviewRow {
            user_id: self.user_id?,
            author: self.author?,
            rating: self.rating?,
            comment: self.comment?,
            updated_at: self.updated_at?,
        })
    }
}

/// One written review of a formation.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ReviewRow {
    user_id: i32,
    author: String,
    rating: i16,
    comment: String,
    updated_at: String,
}

impl ReviewRow {
    pub fn user_id(&self) -> i32 {
        self.user_id
    }

    pub fn author(&self) -> &str {
        &self.author
    }

    pub fn rating(&self) -> i16 {
        self.rating
    }

    pub fn comment(&self) -> &str {
        &self.comment
    }

    pub fn updated_at(&self) -> &str {
        &self.updated_at
    }
}
