//! MAIR-1478: deleting a group that an event, a recurrence rule or a course still references
//! answered `500`. It answers `409` and keeps the group; once the reference is handed over the
//! deletion goes through.

use crate::common::{
    core_db_url, get_pool, get_raw_pool, users::create_user, users::unique_marker,
};
use actix_web::{http::StatusCode, test, web, App};
use core_api::endpoints::config;
use core_api::endpoints::session_guard::session_guard;
use mairie360_api_lib::jwt_manager::generate_jwt;
use mairie360_api_lib::{security::JwtMiddleware, state::AppState};

static INIT: std::sync::LazyLock<()> = std::sync::LazyLock::new(|| {
    // Same values as `sessions_refresh`: both modules run in the same test binary.
    mairie360_api_lib::test_setup::http_setup::init_test_jwt_env();
    std::env::set_var("JWT_TIMEOUT", "3600");
});

/// Creates a group, references it with `reference` (`$1` = group, `$2` = its owner), then checks
/// the refused deletion, and the accepted one once `release` removed the reference.
async fn referenced_group_is_kept(reference: &'static str, release: &'static str) {
    std::sync::LazyLock::force(&INIT);
    let host = crate::common::own_db_url().await;
    let state = web::Data::new(AppState::new(String::new(), core_db_url().await).await);
    let pool = get_pool().await;
    let raw = get_raw_pool(host.clone()).await;
    let app = test::init_service(
        App::new().app_data(state.clone()).service(
            web::scope("/api")
                .wrap(actix_web::middleware::from_fn(session_guard))
                .wrap(JwtMiddleware)
                .configure(config),
        ),
    )
    .await;

    let owner = create_user(&pool, "Owner", &unique_marker("mair1478")).await;
    let group: i32 = sqlx::query_scalar(
        "INSERT INTO groups (owner_id, name, description) VALUES ($1, $2, 'mair1478') RETURNING id",
    )
    .bind(owner)
    .bind(format!("mair1478-{}", uuid::Uuid::new_v4()))
    .fetch_one(&raw)
    .await
    .unwrap();
    sqlx::query(reference)
        .bind(group)
        .execute(&raw)
        .await
        .unwrap();

    let delete = || {
        let token = generate_jwt(&owner.to_string(), "user").unwrap();
        test::TestRequest::delete()
            .uri(&format!("/api/v1/groups/{group}/"))
            .insert_header(("Authorization", format!("Bearer {token}")))
            .to_request()
    };
    let refused = test::call_service(&app, delete()).await;
    assert_eq!(refused.status(), StatusCode::CONFLICT);
    assert_eq!(
        test::read_body(refused).await,
        "The group is still referenced by events, recurrences or courses."
    );
    let kept: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM groups WHERE id = $1)")
        .bind(group)
        .fetch_one(&raw)
        .await
        .unwrap();
    assert!(kept, "the refused deletion keeps the group");

    sqlx::query(release)
        .bind(group)
        .execute(&raw)
        .await
        .unwrap();
    assert_eq!(
        test::call_service(&app, delete()).await.status(),
        StatusCode::NO_CONTENT
    );
}

#[tokio::test]
async fn mair_1478_a_group_owning_an_event_is_not_deleted() {
    referenced_group_is_kept(
        "INSERT INTO events (name, start_date, end_date, owner_group_id) \
         VALUES ('Conseil municipal', now(), now() + interval '1 hour', $1)",
        "DELETE FROM events WHERE owner_group_id = $1",
    )
    .await;
}

#[tokio::test]
async fn mair_1478_a_group_owning_a_recurrence_is_not_deleted() {
    referenced_group_is_kept(
        "INSERT INTO recurrence_rules (type_recurrence, start_date, start_time, duration, owner_group_id) \
         VALUES ('weekly', now(), '09:00', interval '1 hour', $1)",
        "DELETE FROM recurrence_rules WHERE owner_group_id = $1",
    )
    .await;
}

#[tokio::test]
async fn mair_1478_a_group_instructing_a_course_is_not_deleted() {
    referenced_group_is_kept(
        "INSERT INTO courses (title, instructor_group_id) VALUES ('Accueil du public', $1)",
        "DELETE FROM courses WHERE instructor_group_id = $1",
    )
    .await;
}
