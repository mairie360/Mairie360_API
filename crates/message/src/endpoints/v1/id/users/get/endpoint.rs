use actix_web::http::StatusCode;
use actix_web::{get, web, HttpResponse, Responder, ResponseError};
use mairie360_api_lib::security::AuthenticatedUser;
use mairie360_api_lib::state::AppState;

use crate::endpoints::v1::id::access::{require_chat_access, AccessDenied};

use crate::database::chats::get_chat_users::view::{ChatUserRow, GetChatUsersQueryView};
use crate::database::ids::id_from_sql;
use crate::endpoints::error::unexpected;
use crate::endpoints::pagination::{split_page, PageQuery};
use crate::endpoints::v1::id::users::get::view::{GetUsersView, User};
use crate::endpoints::v1::id::ChatPathParams;
use crate::endpoints::validation::ValidatedQuery;

#[derive(Debug, Clone, PartialEq)]
pub enum GetChatUsersError {
    BadRequest,
    DatabaseError,
    NotFound,
}

impl std::fmt::Display for GetChatUsersError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GetChatUsersError::NotFound => write!(f, "Unknown chat."),
            GetChatUsersError::DatabaseError => {
                write!(f, "An error occurred while accessing the database.")
            }
            GetChatUsersError::BadRequest => {
                write!(f, "Bad request.")
            }
        }
    }
}

impl ResponseError for GetChatUsersError {
    fn status_code(&self) -> StatusCode {
        match self {
            GetChatUsersError::NotFound => StatusCode::NOT_FOUND,
            GetChatUsersError::DatabaseError => StatusCode::INTERNAL_SERVER_ERROR,
            GetChatUsersError::BadRequest => StatusCode::BAD_REQUEST,
        }
    }

    fn error_response(&self) -> HttpResponse {
        HttpResponse::build(self.status_code()).body(self.to_string())
    }
}

async fn trigger_get_chat_users(
    state: web::Data<AppState>,
    chat_id: u64,
    page: PageQuery,
) -> Result<GetUsersView, GetChatUsersError> {
    let view = GetChatUsersQueryView::page(chat_id, page.limit(), page.offset());
    let result: Vec<ChatUserRow> = state.get_smart_db().fetch_all(&view).await.map_err(|e| {
        unexpected("get chat members", e);
        GetChatUsersError::DatabaseError
    })?;

    let (result, has_more) = split_page(result, page.limit());
    Ok(GetUsersView::new(
        result
            .into_iter()
            .map(|user| {
                User::new(id_from_sql(user.id), &user.first_name, &user.last_name)
                    .administering(user.is_admin)
            })
            .collect(),
        has_more,
    ))
}

#[utoipa::path(
    get,
    params(
        ChatPathParams,
        PageQuery,
    ),
    path = "",
    summary = "List the members of a chat",
    description = "Returns one page of the members of a chat, by increasing id: their Core API id, first name and \
                   last name, read in the same query, and `is_admin` (MAIR-1155: the creator of a group chat, who manages its \
                   members while still a member). This is what to call when a chat is opened; the chat list \
                   (`GET /api/v1/chats/`) only carries a member count. The rest of a profile comes from \
                   `GET /api/v1/chats/user/?ids=1,2,3` of Core API.\n\n\
                   **Paginated** (`limit` 1 to 100, default 50, and `offset`): `has_more` tells whether another \
                   page follows; ask for it with `offset` increased by `limit`.\n\n\
                   Only the members of the chat may call this route; administrators bypass the check. A caller who \
                   is not a member gets the same `404` as for an unknown chat.",
    responses(
        (
            status = 200,
            description = "One page of the members of the chat.",
            body = GetUsersView,
            example = json!({
                "users": [
                    { "id": 42, "first_name": "Xavier", "last_name": "Bertrand", "is_admin": true },
                    { "id": 51, "first_name": "Camille", "last_name": "Durand", "is_admin": false }
                ],
                "has_more": false
            })
        ),
        (
            status = 400,
            description = "`chat_id` is not an integer, `limit` not between 1 and 100, or `offset` not between 0 and 2147483647.",
            body = String,
            content_type = "text/plain",
            example = json!("Invalid path: ids are integers.")
        ),
        (
            status = 401,
            description = "Missing `Authorization` header, invalid or expired JWT, or revoked session.",
            body = String,
            content_type = "text/plain",
            example = json!("Jeton expiré")
        ),
        (
            status = 404,
            description = "No chat matches `chat_id`, or the caller is neither one of its members nor an administrator (never for a direct chat the administrator is not in) (both cases are deliberately indistinguishable).",
            body = String,
            content_type = "text/plain",
            example = json!("Unknown chat.")
        ),
        (
            status = 500,
            description = "Database error (logged with its cause).",
            body = String,
            content_type = "text/plain",
            example = json!("An error occurred while accessing the database.")
        ),
    ),
    security(
        ("jwt" = [])
    ),
    tag = "Users",
)]
#[get("/")]
pub async fn get_chat_users(
    state: web::Data<AppState>,
    auth_user: AuthenticatedUser,
    params: web::Path<ChatPathParams>,
    page: ValidatedQuery<PageQuery>,
) -> Result<impl Responder, GetChatUsersError> {
    let chat_id = params.chat_id;
    require_chat_access(&state, chat_id, auth_user.id).await?;
    let result = trigger_get_chat_users(state, chat_id, page.into_inner()).await?;
    Ok(HttpResponse::Ok().json(result))
}

impl From<AccessDenied> for GetChatUsersError {
    fn from(denied: AccessDenied) -> Self {
        match denied {
            AccessDenied::NotFound => GetChatUsersError::NotFound,
            AccessDenied::DatabaseError => GetChatUsersError::DatabaseError,
        }
    }
}
