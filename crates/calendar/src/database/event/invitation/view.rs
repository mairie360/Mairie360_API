//! What the notification of an invitation tells (MAIR-1396): the name of the event and the day of
//! the calendar its link opens.

use std::fmt::Display;

use mairie360_api_lib::database::db_interface::{id_to_sql, ApiRequestDto, QueryParam};

/// The name of event `$1` and the Paris day it starts on (`YYYY-MM-DD`, the day the calendar
/// opens on).
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct EventInvitation {
    pub name: String,
    pub date: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct EventInvitationQueryView {
    params: Vec<QueryParam>,
}

impl EventInvitationQueryView {
    pub fn new(event_id: u64) -> Self {
        Self {
            params: vec![QueryParam::I32(id_to_sql(event_id))],
        }
    }
}

impl ApiRequestDto for EventInvitationQueryView {
    fn query_sql(&self) -> &'static str {
        "SELECT jsonb_build_object('name', e.name, \
           'date', to_char(e.start_date AT TIME ZONE 'Europe/Paris', 'YYYY-MM-DD')) \
         FROM events e WHERE e.id = $1"
    }

    fn query_params(&self) -> &[QueryParam] {
        &self.params
    }
}

impl Display for EventInvitationQueryView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("EventInvitationQueryView")
    }
}
