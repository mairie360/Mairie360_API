use crate::endpoints::validation::{check_text, Validate, ValidationError};

/// Maximum length of a written review.
pub const MAX_COMMENT_CHARS: usize = 5000;

/// Written review the caller gives a formation they completed.
#[derive(Debug, serde::Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PublishReviewView {
    /// From 1 (poor) to 5 (excellent).
    #[schema(example = 4, minimum = 1, maximum = 5)]
    rating: u8,
    /// The review, 1 to 5000 characters once trimmed.
    #[schema(
        example = "Formation claire et utile.",
        min_length = 1,
        max_length = 5000
    )]
    comment: String,
}

impl PublishReviewView {
    pub fn new(rating: u8, comment: String) -> Self {
        Self { rating, comment }
    }

    pub fn rating(&self) -> u8 {
        self.rating
    }

    pub fn comment(&self) -> &str {
        &self.comment
    }
}

impl Validate for PublishReviewView {
    fn validate(&self) -> Result<(), ValidationError> {
        if !(1..=5).contains(&self.rating) {
            return Err(ValidationError::new("rating", "must be between 1 and 5"));
        }
        check_text("comment", &self.comment, MAX_COMMENT_CHARS)?;
        if self.comment.trim().is_empty() {
            return Err(ValidationError::new("comment", "must not be empty"));
        }
        Ok(())
    }
}

/// A written review of a formation.
#[derive(Debug, serde::Serialize, utoipa::ToSchema)]
pub struct ReviewView {
    /// Id of the review: the id of the account that wrote it, which is the only review it can have.
    #[schema(example = 2)]
    pub id: u64,
    /// First and last name of the author.
    #[schema(example = "Claire Martin")]
    pub author: String,
    /// The rating given with the review, from 1 to 5.
    #[schema(example = 4)]
    pub rating: u8,
    /// The review.
    #[schema(example = "Formation claire et utile.")]
    pub comment: String,
    /// Last write, UTC.
    #[schema(example = "2026-12-11T10:00:00Z")]
    pub updated_at: String,
}

/// The written reviews of a formation, most recent first (at most 100).
#[derive(Debug, serde::Serialize, utoipa::ToSchema)]
pub struct ReviewListView {
    pub reviews: Vec<ReviewView>,
}
