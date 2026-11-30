//! Sessions of the tests.
//!
//! Opening a session is the authentication API's business: the role of this API has no `INSERT`
//! on `sessions`. The tests that need one (a JWT carries the id of its session) open it with the
//! superuser pool of the fixtures, which stands for the authentication API here.

use super::{get_raw_pool, own_db_url};

/// A session to open, with the arguments the authentication API gives its own statement.
pub struct CreateSessionQueryView {
    id: Option<uuid::Uuid>,
    user_id: u64,
    token_hash: String,
    device_info: String,
    ip_address: std::net::IpAddr,
}

impl CreateSessionQueryView {
    pub fn new(
        user_id: u64,
        token_hash: &str,
        device_info: &str,
        ip_address: std::net::IpAddr,
    ) -> Self {
        Self {
            id: None,
            user_id,
            token_hash: token_hash.to_string(),
            device_info: device_info.to_string(),
            ip_address,
        }
    }

    /// Same as [`Self::new`], with the session id chosen by the caller so a JWT can carry it.
    pub fn with_id(
        id: uuid::Uuid,
        user_id: u64,
        token_hash: &str,
        device_info: &str,
        ip_address: std::net::IpAddr,
    ) -> Self {
        let mut view = Self::new(user_id, token_hash, device_info, ip_address);
        view.id = Some(id);
        view
    }

    /// Inserts the session in the database of the calling test.
    pub async fn open(self) -> Result<(), sqlx::Error> {
        let pool = get_raw_pool(own_db_url().await).await;
        self.open_in(&pool).await
    }

    /// Inserts the session through `pool` (a superuser pool of the fixtures).
    pub async fn open_in(self, pool: &sqlx::PgPool) -> Result<(), sqlx::Error> {
        let user_id = i32::try_from(self.user_id).expect("user id fits a Postgres INT");
        sqlx::query(
            "INSERT INTO sessions (id, user_id, token_hash, device_info, ip_address) \
             VALUES (COALESCE($1, gen_random_uuid()), $2, $3, $4, $5::inet)",
        )
        .bind(self.id)
        .bind(user_id)
        .bind(self.token_hash)
        .bind(self.device_info)
        .bind(self.ip_address.to_string())
        .execute(pool)
        .await
        .map(drop)
    }
}
