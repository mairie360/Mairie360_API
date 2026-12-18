//! `GET /api/v1/chats/ws` (MAIR-657): the messaging WebSocket, following the contract
//! of `docs/en/realtime-websocket.md` (MAIR-656). The connection loop, its close codes and its
//! limits are the shared ones of the `realtime_delivery` crate (MAIR-1395), also used by the stream of
//! the notifications.

use actix_web::{get, web, HttpRequest, HttpResponse};
use mairie360_api_lib::security::AuthenticatedUser;

use crate::realtime::state::{AppState, ChatSignal};

pub use realtime_delivery::socket::{
    serve, CloseCause, Credentials, Timings, EVICTED, MAX_FRAME_SIZE, PONG_TIMEOUT, SESSION_ENDED,
};

#[utoipa::path(
    get,
    path = "",
    summary = "Open the real-time notification WebSocket",
    description = "Upgrades the connection to a **WebSocket** the client keeps open to be told about the activity \
                   of its chats, without polling the API (MAIR-657). The \
                   full contract (frames, close codes, limits, client behaviour) is `docs/en/realtime-websocket.md`.\n\n\
                   Send a regular `GET` with `Upgrade: websocket` and `Authorization: Bearer <JWT>`; nothing goes \
                   in the URL. The token is checked **before** the upgrade: without a valid one the answer is a \
                   `401` and no frame is ever sent.\n\n\
                   **Server → client**: one UTF-8 text frame per `ChatSignal` (JSON) saying *that something \
                   happened* in a chat; the content itself is not in it. Signals are pushed once the change is \
                   committed, to the connections of every replica of the API (Redis pub/sub):\n\n\
                   | `type` | When | Fields | Delivered to |\n\
                   | --- | --- | --- | --- |\n\
                   | `NEW_MSG` | a message was posted | `chat_id`, `message_id` | the (not excluded) members but the author |\n\
                   | `MSG_EDITED` | a message was edited | `chat_id`, `message_id` | the members but the editor |\n\
                   | `MSG_DELETED` | a message was deleted (tombstone) | `chat_id`, `message_id` | the members but the deleting user |\n\
                   | `CHAT_READ` | the user acknowledged the chat (`POST /api/v1/chats/{chat_id}/read/`) | `chat_id`, `message_id` (`readUntilMessageId`), `unread_count` | every connection of that user only (other tabs and devices, the calling one included) |\n\
                   | `MSG_REACTED` | a reaction was added to or removed from a message (MAIR-1155) | `chat_id`, `message_id` | the members but the reacting user |\n\
                   | `MEMBERS_CHANGED` | members were added, removed, or left the chat (MAIR-1155; a system note comes with it as `NEW_MSG`) | `chat_id` | every member, the actor included, and the removed member |\n\
                   | `MENTIONED` | a message posted or edited mentions the user, by id, through `@everyone` or through a group (MAIR-1155; sent besides `NEW_MSG` / `MSG_EDITED`) | `chat_id`, `message_id` | each member mentioned but the author (an edit only signals the members it newly mentions) |\n\n\
                   On `NEW_MSG`, `MSG_EDITED`, `MSG_DELETED` or `MSG_REACTED`, read the change with \
                   `GET /api/v1/chats/{chat_id}/?since=<next_since>&since_id=<next_since_id>` (and refresh the list line \
                   with `GET /api/v1/chats/?since=`); on `CHAT_READ`, set the chat's unread badge to `unread_count`; on \
                   `MEMBERS_CHANGED`, read `GET /api/v1/chats/{chat_id}/users/` again (a removed member gets `404`). A \
                   signal may arrive twice or be lost, so read since the last cursor after every (re)connection. \
                   Ignore an unknown `type`: new ones may be added.\n\n\
                   **Client → server**: no data frame. A text or binary frame closes the connection with `1003`, \
                   a frame larger than 4 KiB with `1009`.\n\n\
                   **Liveness**: the server sends a ping every 15 seconds and closes with `1001` a connection that \
                   answered none for 45 seconds.\n\n\
                   **Server-side closure**: `4001` when the JWT expires, its session is revoked or its account \
                   removed (checked every 30 seconds and at `exp`): renew the session before reconnecting; `4008` \
                   when the same user opens more than 5 connections on this replica (the \
                   oldest is closed): do not reconnect automatically; `1013` when the server could not keep up \
                   (the 10 signals buffered for this connection were full): reconnect and read since the cursors.",
    responses(
        (
            status = 101,
            description = "Switched to the WebSocket protocol. The body documented is the payload of **one** text \
                           frame, a `ChatSignal`. Example of a `CHAT_READ`: \
                           `{\"type\":\"CHAT_READ\",\"chat_id\":5,\"message_id\":118,\"unread_count\":0}`.",
            body = ChatSignal,
            example = json!({ "type": "NEW_MSG", "chat_id": 5, "message_id": 118 })
        ),
        (
            status = 400,
            description = "Not a WebSocket handshake: `Upgrade: websocket`, `Connection: Upgrade`, \
                           `Sec-WebSocket-Version: 13` or a valid `Sec-WebSocket-Key` is missing.",
            body = String,
            content_type = "text/plain",
            example = json!("")
        ),
        (
            status = 401,
            description = "Missing `Authorization` header, invalid or expired JWT, revoked session or unknown \
                           account. The connection is not upgraded.",
            body = String,
            content_type = "text/plain",
            example = json!("Jeton expiré")
        ),
        (
            status = 404,
            description = "The token is valid but its account is unknown or archived, as on every route of this API. \
                           The connection is not upgraded.",
            body = String,
            content_type = "text/plain",
            example = json!("Utilisateur inconnu")
        ),
    ),
    security(
        ("jwt" = [])
    ),
    tag = "Stream",
)]
#[get("/ws")]
async fn websocket_route(
    req: HttpRequest,
    body: web::Payload,
    state: web::Data<AppState>,
    api_state: web::Data<mairie360_api_lib::state::AppState>,
    auth_user: AuthenticatedUser,
) -> Result<HttpResponse, actix_web::Error> {
    realtime_delivery::socket::open(
        &req,
        body,
        state.into_inner(),
        api_state.into_inner(),
        auth_user.id,
    )
}
