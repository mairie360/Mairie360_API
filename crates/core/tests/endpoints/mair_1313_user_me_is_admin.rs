//! MAIR-1313: `GET /api/v1/user/me/` tells whether the caller is an administrator by the rule of the
//! administration routes (`is_admin()`), so a client never decides on the name of a role: a custom
//! role named "Administrateur" opens nothing.

use crate::common::{core_db_url_for, get_pool_for, get_raw_pool, users::create_user};
use actix_web::{http::StatusCode, test, web, App};
use core_api::endpoints::config;
use core_api::endpoints::session_guard::session_guard;
use mairie360_api_lib::jwt_manager::generate_jwt;
use mairie360_api_lib::test_setup::isolated::isolated_db;
use mairie360_api_lib::test_setup::queries_setup::ADMIN_ID;
use mairie360_api_lib::{security::JwtMiddleware, state::AppState};

static INIT: std::sync::LazyLock<()> = std::sync::LazyLock::new(|| {
    mairie360_api_lib::test_setup::http_setup::init_test_jwt_env();
    std::env::set_var("JWT_TIMEOUT", "3600");
});

#[tokio::test]
async fn mair_1313_user_me_says_whether_the_caller_is_an_administrator() {
    std::sync::LazyLock::force(&INIT);
    // Its own database: it creates a role named like the administrator role.
    let db = isolated_db().await;
    let state = web::Data::new(AppState::new(String::new(), core_db_url_for(&db)).await);
    let app = test::init_service(
        App::new().app_data(state.clone()).service(
            web::scope("/api")
                .wrap(actix_web::middleware::from_fn(session_guard))
                .wrap(JwtMiddleware)
                .configure(config),
        ),
    )
    .await;
    let pool = get_pool_for(&db).await;
    let raw = get_raw_pool(db.url()).await;

    let impostor = create_user(&pool, "Impostor", "mair1313").await;
    sqlx::query("DELETE FROM user_roles WHERE user_id = $1")
        .bind(impostor)
        .execute(&raw)
        .await
        .unwrap();
    sqlx::query(
        "WITH role AS (INSERT INTO roles (name, description) VALUES ('Administrateur', 'Custom') RETURNING id) \
         INSERT INTO user_roles (user_id, role_id) SELECT $1, id FROM role",
    )
    .bind(impostor)
    .execute(&raw)
    .await
    .unwrap();

    let me = |id: i32, role: &str| {
        let token = generate_jwt(&id.to_string(), role).unwrap();
        test::TestRequest::get()
            .uri("/api/v1/user/me/")
            .insert_header(("Authorization", format!("Bearer {token}")))
            .to_request()
    };

    let answer = test::call_service(&app, me(impostor, "Administrateur")).await;
    assert_eq!(answer.status(), StatusCode::OK);
    let body: serde_json::Value = test::read_body_json(answer).await;
    assert_eq!(body["role"], "Administrateur");
    assert_eq!(body["is_admin"], false, "a role name grants nothing");

    let admin = *ADMIN_ID.get().unwrap();
    let answer = test::call_service(&app, me(admin, "Admin")).await;
    assert_eq!(answer.status(), StatusCode::OK);
    let body: serde_json::Value = test::read_body_json(answer).await;
    assert_eq!(body["is_admin"], true);
}
