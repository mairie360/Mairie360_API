use crate::common::sessions::CreateSessionQueryView;
use core_api::database::sessions::revoke_session_by_id::RevokeSessionByIdQueryView;
use mairie360_api_lib::{database::query_views::IsSessionTokenValidQueryView, error::ApiLibError};

use crate::common::get_pool;

#[tokio::test]
async fn test_revoke_session_with_id() {
    let pool = get_pool().await;

    // Create a session
    let session_id = uuid::Uuid::new_v4();
    CreateSessionQueryView::with_id(
        session_id,
        1,
        "test_revoke_session_with_id",
        "any_device",
        std::net::IpAddr::from([0, 0, 0, 0]),
    )
    .open()
    .await
    .unwrap();

    let is_valid: bool = pool
        .fetch_scalar(&IsSessionTokenValidQueryView::new(
            1,
            "test_revoke_session_with_id".to_string(),
            std::net::IpAddr::from([0, 0, 0, 0]),
        ))
        .await
        .unwrap();

    assert!(is_valid);

    let view = RevokeSessionByIdQueryView::new(1, session_id);
    println!("{view}");
    assert_eq!(view.get_user_id(), 1);
    assert_eq!(*view.get_id(), session_id);
    let _ = view.get_revoked_at();
    let result: Result<(), ApiLibError> = pool.execute(view).await;

    assert!(result.is_ok());

    let is_valid: bool = pool
        .fetch_scalar(&IsSessionTokenValidQueryView::new(
            1,
            "test_revoke_session_with_id".to_string(),
            std::net::IpAddr::from([0, 0, 0, 0]),
        ))
        .await
        .unwrap();

    assert!(!is_valid);
}
