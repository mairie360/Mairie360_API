//! The OpenAPI document of the module, merged into the document of the single API.

use crate::endpoints::routes;
use crate::hub::NotificationSignal;
use crate::model::{Notification, NotificationActor, NotificationType};
use utoipa::openapi::security::{Http, HttpAuthScheme, SecurityScheme};
use utoipa::{Modify, OpenApi};

#[derive(OpenApi)]
#[openapi(
    paths(
        routes::list,
        routes::unread_count,
        routes::consume,
        routes::consume_all,
        routes::stream,
    ),
    components(schemas(
        Notification,
        NotificationActor,
        NotificationType,
        NotificationSignal,
        routes::NotificationPage,
        routes::UnreadCount,
    )),
    tags((name = "Notifications", description = "The notifications of the signed-in agent: list, badge, consumption and WebSocket (MAIR-1392).")),
    modifiers(&SecurityAddon),
)]
struct NotificationsDoc;

/// The document of the module, its paths under `/api/v1/notifications`.
#[derive(OpenApi)]
#[openapi(
    info(title = "Notifications — Mairie 360", version = "1.0.0"),
    nest((path = "/api/v1/notifications", api = NotificationsDoc)),
    modifiers(&SecurityAddon),
)]
pub struct ApiDoc;

/// Declares the `jwt` bearer scheme the operations name.
struct SecurityAddon;

impl Modify for SecurityAddon {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        let components = openapi.components.get_or_insert_with(Default::default);
        components.add_security_scheme(
            "jwt",
            SecurityScheme::Http(
                Http::builder()
                    .scheme(HttpAuthScheme::Bearer)
                    .bearer_format("JWT")
                    .build(),
            ),
        );
    }
}
