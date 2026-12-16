//! Chat membership check shared by every `/api/v1/chats/{chat_id}/**` route.
//!
//! - Only the (not excluded) members of a chat may post in it and acknowledge its messages.
//! - Only the author of a message may edit it, nobody else (administrators included).
//! - Any member may leave a group chat; only its creator (`conversations.created_by`, while still
//!   a member) or an administrator may add members or remove someone else.
//! - A direct chat always keeps its two participants (MAIR-478): nobody is added to it nor removed
//!   from it. A participant only hides it, and any new message shows it again to both.
//! - A group chat is deleted by its creator (while still a member), an administrator or anyone
//!   `check_access` grants `delete` on the conversation, and with its last member. A direct chat
//!   is deleted by an administrator or `check_access`, and once both participants have hidden it.
//! - Administrators may read and moderate any **group** chat: read it, list its members, manage its
//!   members, delete any message (logged in `messaging_moderation_log`) and delete the chat. Each
//!   such access by an administrator who is not a member writes an `AUDIT` line.
//! - A **direct** chat stays private to its two participants: an administrator who is not one of
//!   them gets the answer of an unknown chat on every route but its deletion (moderation, logged in
//!   `messaging_moderation_log`, which reveals none of its content).
//!
//! A caller who may not see the chat gets the same answer as for an unknown chat, so the routes
//! never reveal that a chat exists.
//!
//! Write routes check access with [`require_chat_access_in`] inside the transaction of their write
//! (MAIR-420): the check locks the chat and the caller's membership, so a member removed or a chat
//! deleted concurrently cannot slip between the check and the write.

use actix_web::web;
use mairie360_api_lib::smart_db::SmartTransaction;
use mairie360_api_lib::state::AppState;

use crate::database::chats::access::view::{ChatAccess, ChatAccessQueryView};
use crate::database::chats::message_owner::view::MessageOwnerQueryView;
use crate::database::ids::id_from_sql;
use crate::endpoints::error::{classify, unexpected, DbFailure};

/// Body of the `403` answered to an administrator acting as a member of a chat they are not in.
pub const NOT_A_MEMBER_MESSAGE: &str =
    "Administrators may only read and moderate a chat they are not a member of.";
/// Body of the `403` answered to a member who may not manage the other members.
pub const NOT_A_MANAGER_MESSAGE: &str =
    "Only the creator of the chat or an administrator can manage its other members.";
/// Body of the `4xx` answered to a change of the participants of a direct chat.
pub const DIRECT_CHAT_MEMBERS_MESSAGE: &str =
    "A direct chat always keeps its two participants: create a group chat instead.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessDenied {
    /// The chat does not exist, or the caller is neither a member nor an administrator.
    NotFound,
    DatabaseError,
}

/// The caller is an administrator who is not a member of the chat: they may read and moderate it,
/// not take part in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotAMember;

/// What the caller is in a chat they may see (see [`require_chat_access`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChatRole {
    /// The chat is a direct chat (two participants, see [`super::super::direct`]).
    pub is_direct: bool,
    pub is_member: bool,
    pub is_creator: bool,
    pub is_admin: bool,
}

impl ChatRole {
    /// Posting and acknowledging reads are reserved to the members, administrators included.
    pub fn require_member(self) -> Result<(), NotAMember> {
        if self.is_member {
            Ok(())
        } else {
            Err(NotAMember)
        }
    }

    /// Adding members or removing someone else from a group chat: the creator while still a
    /// member, or an administrator. Never for a direct chat (see [`DIRECT_CHAT_MEMBERS_MESSAGE`]).
    pub fn can_manage_members(self) -> bool {
        !self.is_direct && (self.is_admin || (self.is_member && self.is_creator))
    }
}

/// Checks that `user_id` may see chat `chat_id` (member or administrator) and returns their role.
/// For the read-only routes; write routes use [`require_chat_access_in`].
pub async fn require_chat_access(
    state: &web::Data<AppState>,
    chat_id: u64,
    user_id: u64,
) -> Result<ChatRole, AccessDenied> {
    let access: ChatAccess = state
        .get_smart_db()
        .fetch_one(&ChatAccessQueryView::new(chat_id, user_id))
        .await
        .map_err(|e| {
            unexpected("chat access", e);
            AccessDenied::DatabaseError
        })?;
    role_of(access, chat_id, user_id)
}

/// Same as [`require_chat_access`] inside the transaction `tx` of a write: the chat and the
/// caller's membership stay locked until `tx` ends.
pub async fn require_chat_access_in(
    tx: &mut SmartTransaction,
    chat_id: u64,
    user_id: u64,
) -> Result<ChatRole, AccessDenied> {
    role_of(
        chat_access_in(tx, chat_id, user_id).await?,
        chat_id,
        user_id,
    )
}

/// What `user_id` is in chat `chat_id`, read inside the transaction `tx` of a write with the same
/// locks as [`require_chat_access_in`], for a route whose rule is not only membership (deleting a
/// chat). The caller must still answer an unknown chat and a chat the user may not see alike.
pub async fn chat_access_in(
    tx: &mut SmartTransaction,
    chat_id: u64,
    user_id: u64,
) -> Result<ChatAccess, AccessDenied> {
    tx.fetch_one(&ChatAccessQueryView::locking(chat_id, user_id))
        .await
        .map_err(|e| {
            unexpected("chat access", e);
            AccessDenied::DatabaseError
        })
}

/// Opens the transaction of a write route.
pub async fn begin(state: &web::Data<AppState>) -> Result<SmartTransaction, AccessDenied> {
    state.get_smart_db().begin().await.map_err(|e| {
        unexpected("begin transaction", e);
        AccessDenied::DatabaseError
    })
}

/// Commits the transaction of a write route.
pub async fn commit(tx: SmartTransaction) -> Result<(), AccessDenied> {
    tx.commit().await.map_err(|e| {
        unexpected("commit transaction", e);
        AccessDenied::DatabaseError
    })
}

/// Whether the caller may see the chat: a member, or an administrator when the chat is a group
/// chat. A direct chat is never opened to an administrator who is not one of its participants.
const fn may_see(access: &ChatAccess) -> bool {
    access.chat_exists && (access.is_member || (access.is_admin && !access.is_direct))
}

fn role_of(access: ChatAccess, chat_id: u64, user_id: u64) -> Result<ChatRole, AccessDenied> {
    if !may_see(&access) {
        return Err(AccessDenied::NotFound);
    }
    if !access.is_member {
        // An administrator reading or moderating a group chat they are not in: kept in the logs,
        // the request span naming the route.
        tracing::warn!(
            admin_id = user_id,
            chat_id,
            "AUDIT: group chat accessed by an administrator who is not a member"
        );
    }
    Ok(ChatRole {
        is_direct: access.is_direct,
        is_member: access.is_member,
        is_creator: access.is_creator,
        is_admin: access.is_admin,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageDenied {
    /// No message `message_id` in this chat.
    NotFound,
    /// The message belongs to someone else.
    Forbidden,
    DatabaseError,
}

/// Checks, inside the transaction `tx` of a write, that message `message_id` belongs to chat
/// `chat_id` and that `user_id` wrote it. With `may_moderate` (an administrator deleting a message)
/// the message of anyone is accepted.
pub async fn require_message_author_in(
    tx: &mut SmartTransaction,
    chat_id: u64,
    message_id: u64,
    user_id: u64,
    may_moderate: bool,
) -> Result<(), MessageDenied> {
    let owner_id: i32 = tx
        .fetch_scalar(&MessageOwnerQueryView::new(chat_id, message_id))
        .await
        .map_err(|e| match classify("message owner", e) {
            DbFailure::NotFound => MessageDenied::NotFound,
            _ => MessageDenied::DatabaseError,
        })?;
    if may_moderate || id_from_sql(owner_id) == user_id {
        Ok(())
    } else {
        Err(MessageDenied::Forbidden)
    }
}

#[cfg(test)]
mod tests {
    use super::{role_of, AccessDenied, ChatAccess};

    fn access(is_direct: bool, is_member: bool, is_admin: bool) -> ChatAccess {
        ChatAccess {
            chat_exists: true,
            is_direct,
            is_member,
            is_creator: false,
            is_admin,
        }
    }

    #[test]
    fn mair_1310_an_administrator_never_sees_a_direct_chat_they_are_not_in() {
        assert_eq!(
            role_of(access(true, false, true), 1, 1),
            Err(AccessDenied::NotFound)
        );
        assert!(role_of(access(true, true, true), 1, 1).is_ok());
        assert!(role_of(access(true, true, false), 1, 1).is_ok());
    }

    #[test]
    fn mair_1310_an_administrator_still_sees_a_group_chat() {
        let role = role_of(access(false, false, true), 1, 1).unwrap();
        assert!(role.is_admin && !role.is_member);
        assert_eq!(
            role_of(access(false, false, false), 1, 1),
            Err(AccessDenied::NotFound)
        );
    }

    #[test]
    fn mair_1310_an_unknown_chat_stays_unknown() {
        let mut unknown = access(false, false, true);
        unknown.chat_exists = false;
        assert_eq!(role_of(unknown, 1, 1), Err(AccessDenied::NotFound));
    }
}
