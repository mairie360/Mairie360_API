use crate::common::sessions::CreateSessionQueryView;
use core_api::database::sessions::revoke_session_by_token::RevokeSessionByTokenQueryView;
use mairie360_api_lib::{database::query_views::IsSessionTokenValidQueryView, error::ApiLibError};

use crate::common::get_pool;

#[tokio::test]
async fn test_revoke_session_with_token() {
    let pool = get_pool().await;

    // Create a session
    let _ = CreateSessionQueryView::new(
        1,
        "test_revoke_session_with_token",
        "any_device",
        std::net::IpAddr::from([0, 0, 0, 1]),
    )
    .open()
    .await;

    let is_valid: bool = pool
        .fetch_scalar(&IsSessionTokenValidQueryView::new(
            1,
            "test_revoke_session_with_token".to_string(),
            std::net::IpAddr::from([0, 0, 0, 1]),
        ))
        .await
        .unwrap();

    assert!(is_valid);

    let view = RevokeSessionByTokenQueryView::new(1, "test_revoke_session_with_token");
    println!("{view}");
    assert_eq!(view.get_user_id(), 1);
    assert_eq!(view.get_token_hash(), "test_revoke_session_with_token");
    let _ = view.get_revoked_at();
    let result: Result<(), ApiLibError> = pool.execute(view).await;

    assert!(result.is_ok());

    let is_valid: bool = pool
        .fetch_scalar(&IsSessionTokenValidQueryView::new(
            1,
            "test_revoke_session_with_token".to_string(),
            std::net::IpAddr::from([0, 0, 0, 1]),
        ))
        .await
        .unwrap();

    assert!(!is_valid);
}

/// MAIR-125: a refresh token stays valid when the address of the client changed since the
/// sign-in.
#[tokio::test]
async fn test_session_token_valid_after_ip_change() {
    let pool = get_pool().await;
    let token = format!("session_token_ip_change_{}", uuid::Uuid::new_v4());

    CreateSessionQueryView::new(
        1,
        &token,
        "any_device",
        std::net::IpAddr::from([192, 168, 1, 10]),
    )
    .open()
    .await
    .unwrap();

    let is_valid: bool = pool
        .fetch_scalar(&IsSessionTokenValidQueryView::new(
            1,
            token,
            std::net::IpAddr::from([10, 0, 0, 42]),
        ))
        .await
        .unwrap();

    assert!(is_valid);
}
