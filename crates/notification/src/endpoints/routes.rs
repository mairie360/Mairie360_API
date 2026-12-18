//! The handlers of `/api/v1/notifications`.

use actix_web::http::StatusCode;
use actix_web::{delete, get, web, HttpRequest, HttpResponse, ResponseError};
use mairie360_api_lib::security::AuthenticatedUser;
use mairie360_api_lib::state::AppState;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use crate::database::{
    ConsumeNotificationsQueryView, ListNotificationsQueryView, UnreadCountQueryView,
};
use crate::endpoints::INVALID_REQUEST_MESSAGE;
use crate::hub::{NotificationHub, NotificationSignal};
use crate::model::Notification;

/// Default and largest page of the list.
pub const DEFAULT_LIMIT: u32 = 50;
pub const MAX_LIMIT: u32 = 100;

/// Body of the `404` answered for a notification the caller does not have.
pub const UNKNOWN_NOTIFICATION_MESSAGE: &str = "Unknown notification.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotificationError {
    /// A parameter outside its range.
    InvalidRequest,
    /// No notification of the caller has this id (another agent's included).
    UnknownNotification,
    DatabaseError,
}

impl std::fmt::Display for NotificationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NotificationError::InvalidRequest => f.write_str(INVALID_REQUEST_MESSAGE),
            NotificationError::UnknownNotification => f.write_str(UNKNOWN_NOTIFICATION_MESSAGE),
            NotificationError::DatabaseError => {
                f.write_str("An error occurred while accessing the database.")
            }
        }
    }
}

impl ResponseError for NotificationError {
    fn status_code(&self) -> StatusCode {
        match self {
            NotificationError::InvalidRequest => StatusCode::BAD_REQUEST,
            NotificationError::UnknownNotification => StatusCode::NOT_FOUND,
            NotificationError::DatabaseError => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    fn error_response(&self) -> HttpResponse {
        HttpResponse::build(self.status_code())
            .content_type("text/plain; charset=utf-8")
            .body(self.to_string())
    }
}

fn database_error(
    context: &'static str,
    error: &mairie360_api_lib::error::ApiLibError,
) -> NotificationError {
    tracing::error!(context, "Notifications: {error}");
    NotificationError::DatabaseError
}

/// Paging of the list.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListParams {
    /// Notifications per page, 1 to 100 (50 by default).
    #[param(minimum = 1, maximum = 100, example = 20)]
    pub limit: Option<u32>,
    /// `next_before` of the previous page: the notifications older than this one.
    #[param(minimum = 1, maximum = 9_223_372_036_854_775_807_i64, example = 128)]
    pub before: Option<u64>,
}

impl ListParams {
    fn checked(&self) -> Result<(u32, Option<u64>), NotificationError> {
        let limit = self.limit.unwrap_or(DEFAULT_LIMIT);
        let before_ok = self
            .before
            .is_none_or(|before| before >= 1 && i64::try_from(before).is_ok());
        if !(1..=MAX_LIMIT).contains(&limit) || !before_ok {
            return Err(NotificationError::InvalidRequest);
        }
        Ok((limit, self.before))
    }
}

/// One page of the notifications of the caller, newest first.
#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct NotificationPage {
    pub items: Vec<Notification>,
    /// `before` of the next page; `null` on the last one.
    #[schema(example = 97)]
    pub next_before: Option<u64>,
}

/// The badge of the bell.
#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct UnreadCount {
    /// Notifications the caller has not consumed yet.
    #[schema(example = 3)]
    pub unread_count: i64,
}

/// Path of a notification.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Path)]
pub struct NotificationPath {
    /// Id of a notification of the caller.
    #[param(minimum = 1, maximum = 9_223_372_036_854_775_807_i64, example = 128)]
    pub notification_id: u64,
}

#[utoipa::path(
    get,
    path = "/",
    operation_id = "list_notifications",
    summary = "List my notifications",
    description = "The notifications of the signed-in agent that are not consumed yet, newest first: somebody \
                   mentioned them (`mention`), assigned them a task (`task_assigned`), invited them to an event \
                   (`event_invited`), a mandatory course waits for them (`training_reminder`), or an unusual \
                   sign-in happened on their account (`login_alert`). `target` says what each one points to. \
                   A notification lives until it is consumed (`DELETE`), 90 days at most.\n\n \
                   Pages of `limit` (1 to 100, 50 by default); pass `next_before` as `before` for the next \
                   one. Read this list again after every (re)connection of the WebSocket.",
    params(ListParams),
    responses(
        (status = 200, description = "One page of the caller's notifications.", body = NotificationPage,
         example = json!({ "items": [{ "id": 128, "type": "task_assigned", "actor": { "id": 7, "first_name": "Marie", "last_name": "Dupont" }, "target": { "kind": "task", "id": 9, "project_id": 3, "title": "Prepare the council meeting" }, "created_at": "2026-12-17T09:30:00.123456+00:00" }], "next_before": null })),
        (status = 400, description = "`limit` outside 1..=100 or `before` not a positive integer.", body = String,
         content_type = "text/plain", example = json!(INVALID_REQUEST_MESSAGE)),
        (status = 401, description = "Missing `Authorization` header, invalid or expired JWT, or revoked session.",
         body = String, content_type = "text/plain", example = json!("Jeton expiré")),
        (status = 500, description = "Database error.", body = String, content_type = "text/plain",
         example = json!("An error occurred while accessing the database.")),
    ),
    security(("jwt" = [])),
    tag = "Notifications",
)]
#[get("/")]
pub async fn list(
    state: web::Data<AppState>,
    user: AuthenticatedUser,
    params: web::Query<ListParams>,
) -> Result<HttpResponse, NotificationError> {
    let (limit, before) = params.checked()?;
    let mut items: Vec<Notification> = state
        .get_smart_db()
        .fetch_all(&ListNotificationsQueryView::new(user.id, before, limit))
        .await
        .map_err(|e| database_error("list notifications", &e))?;
    let limit = usize::try_from(limit).unwrap_or(usize::MAX);
    let next_before = if items.len() > limit {
        items.truncate(limit);
        items.last().map(|last| last.id)
    } else {
        None
    };
    Ok(HttpResponse::Ok().json(NotificationPage { items, next_before }))
}

#[utoipa::path(
    get,
    path = "/unread-count/",
    operation_id = "count_unread_notifications",
    summary = "Count my unread notifications",
    description = "How many notifications the signed-in agent has not consumed yet: the badge of the bell.",
    responses(
        (status = 200, description = "The badge of the bell.", body = UnreadCount, example = json!({ "unread_count": 3 })),
        (status = 401, description = "Missing `Authorization` header, invalid or expired JWT, or revoked session.",
         body = String, content_type = "text/plain", example = json!("Jeton expiré")),
        (status = 500, description = "Database error.", body = String, content_type = "text/plain",
         example = json!("An error occurred while accessing the database.")),
    ),
    security(("jwt" = [])),
    tag = "Notifications",
)]
#[get("/unread-count/")]
pub async fn unread_count(
    state: web::Data<AppState>,
    user: AuthenticatedUser,
) -> Result<HttpResponse, NotificationError> {
    let unread_count = state
        .get_smart_db()
        .fetch_scalar::<i64, _>(&UnreadCountQueryView::new(user.id))
        .await
        .map_err(|e| database_error("count notifications", &e))?;
    Ok(HttpResponse::Ok().json(UnreadCount { unread_count }))
}

async fn consume_where(
    state: &AppState,
    hub: Option<&NotificationHub>,
    user_id: u64,
    query: ConsumeNotificationsQueryView,
    announce_empty: bool,
) -> Result<i64, NotificationError> {
    let consumed = state
        .get_smart_db()
        .fetch_scalar::<i64, _>(&query)
        .await
        .map_err(|e| database_error("consume notifications", &e))?;
    // A bulk clear that found nothing (the purge removed the last unread ones meanwhile) still tells the
    // other tabs the current count; an unknown single id stays silent (it answers 404).
    if consumed > 0 || announce_empty {
        if let Some(hub) = hub {
            hub.consumed(user_id).await;
        }
    }
    Ok(consumed)
}

#[utoipa::path(
    delete,
    path = "/{notification_id}/",
    operation_id = "consume_notification",
    summary = "Consume a notification",
    description = "The agent opened (or dismissed) the notification: it is deleted, and every connection of the \
                   agent receives `UNREAD_COUNT` with the new badge. A notification of another agent answers \
                   the same `404` as an unknown one.",
    params(NotificationPath),
    responses(
        (status = 204, description = "Consumed (deleted)."),
        (status = 400, description = "`notification_id` is not a positive integer.", body = String,
         content_type = "text/plain", example = json!(INVALID_REQUEST_MESSAGE)),
        (status = 401, description = "Missing `Authorization` header, invalid or expired JWT, or revoked session.",
         body = String, content_type = "text/plain", example = json!("Jeton expiré")),
        (status = 404, description = "The caller has no notification with this id (consumed already, past 90 days, or another agent's).",
         body = String, content_type = "text/plain", example = json!(UNKNOWN_NOTIFICATION_MESSAGE)),
        (status = 500, description = "Database error.", body = String, content_type = "text/plain",
         example = json!("An error occurred while accessing the database.")),
    ),
    security(("jwt" = [])),
    tag = "Notifications",
)]
#[delete("/{notification_id}/")]
pub async fn consume(
    state: web::Data<AppState>,
    hub: Option<web::Data<NotificationHub>>,
    user: AuthenticatedUser,
    path: web::Path<NotificationPath>,
) -> Result<HttpResponse, NotificationError> {
    let id = path.notification_id;
    if id == 0 || i64::try_from(id).is_err() {
        return Err(NotificationError::InvalidRequest);
    }
    let query = ConsumeNotificationsQueryView::one(user.id, id);
    match consume_where(
        &state,
        hub.as_ref().map(|hub| hub.get_ref()),
        user.id,
        query,
        false,
    )
    .await?
    {
        0 => Err(NotificationError::UnknownNotification),
        _ => Ok(HttpResponse::NoContent().finish()),
    }
}

#[utoipa::path(
    delete,
    path = "/",
    operation_id = "consume_all_notifications",
    summary = "Consume all my notifications",
    description = "Deletes every notification of the signed-in agent (« Tout marquer comme lu »); every \
                   connection of the agent receives `UNREAD_COUNT` with `0`. Nothing to consume is not an error.",
    responses(
        (status = 204, description = "Every notification of the caller is consumed."),
        (status = 401, description = "Missing `Authorization` header, invalid or expired JWT, or revoked session.",
         body = String, content_type = "text/plain", example = json!("Jeton expiré")),
        (status = 500, description = "Database error.", body = String, content_type = "text/plain",
         example = json!("An error occurred while accessing the database.")),
    ),
    security(("jwt" = [])),
    tag = "Notifications",
)]
#[delete("/")]
pub async fn consume_all(
    state: web::Data<AppState>,
    hub: Option<web::Data<NotificationHub>>,
    user: AuthenticatedUser,
) -> Result<HttpResponse, NotificationError> {
    consume_where(
        &state,
        hub.as_ref().map(|hub| hub.get_ref()),
        user.id,
        ConsumeNotificationsQueryView::all(user.id),
        true,
    )
    .await?;
    Ok(HttpResponse::NoContent().finish())
}

#[utoipa::path(
    get,
    path = "/ws",
    operation_id = "notification_stream",
    summary = "Open the WebSocket of my notifications",
    description = "Upgrades the connection to a **WebSocket** that pushes the notifications of the signed-in agent as \
                   they are written, on every screen (MAIR-1395). Send a regular `GET` with `Upgrade: websocket` and \
                   `Authorization: Bearer <JWT>`; the token is checked **before** the upgrade.\n\n\
                   **Server → client**: one UTF-8 text frame per `NotificationSignal` (JSON): `NOTIFICATION` with the \
                   new `notification` (as the list returns it) and the new `unread_count`, or `UNREAD_COUNT` when \
                   notifications were consumed (on any tab or device). Frames are pushed once the action is \
                   committed, to the connections of every replica of the API (Redis pub/sub). A frame may be lost: \
                   read `GET /api/v1/notifications/` again after every (re)connection.\n\n\
                   **Client → server**: no data frame (`1003`; larger than 4 KiB: `1009`). The keep-alive, the token \
                   checks and the close codes are those of the messaging WebSocket (`GET /api/v1/chats/ws`): ping \
                   every 15 s and `1001` after 45 s without pong, `4001` when the session ends, `4008` beyond 5 \
                   connections of the same agent on a replica, `1013` when the 10 frames buffered were full.",
    responses(
        (status = 101, description = "Switched to the WebSocket protocol. The body documented is the payload of **one** text frame.",
         body = NotificationSignal,
         example = json!({ "type": "NOTIFICATION", "notification": { "id": 128, "type": "mention", "actor": { "id": 7, "first_name": "Marie", "last_name": "Dupont" }, "target": { "kind": "message", "id": 118, "chat_id": 5 }, "created_at": "2026-12-17T09:30:00.123456+00:00" }, "unread_count": 3 })),
        (status = 400, description = "Not a WebSocket handshake.", body = String, content_type = "text/plain", example = json!("")),
        (status = 401, description = "Missing `Authorization` header, invalid or expired JWT, revoked session or unknown account. The connection is not upgraded.",
         body = String, content_type = "text/plain", example = json!("Jeton expiré")),
        (status = 404, description = "The token is valid but its account is unknown or archived. The connection is not upgraded.",
         body = String, content_type = "text/plain", example = json!("Utilisateur inconnu")),
    ),
    security(("jwt" = [])),
    tag = "Notifications",
)]
#[get("/ws")]
pub async fn stream(
    req: HttpRequest,
    body: web::Payload,
    hub: web::Data<NotificationHub>,
    api_state: web::Data<AppState>,
    user: AuthenticatedUser,
) -> Result<HttpResponse, actix_web::Error> {
    realtime_delivery::socket::open(
        &req,
        body,
        hub.into_inner(),
        api_state.into_inner(),
        user.id,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_paging_rules() {
        let params = |limit, before| ListParams { limit, before };
        assert_eq!(params(None, None).checked(), Ok((DEFAULT_LIMIT, None)));
        assert_eq!(params(Some(100), Some(5)).checked(), Ok((100, Some(5))));
        for wrong in [
            params(Some(0), None),
            params(Some(101), None),
            params(None, Some(0)),
            params(None, Some(u64::MAX)),
        ] {
            assert_eq!(wrong.checked(), Err(NotificationError::InvalidRequest));
        }
    }
}
