use crate::database::groups::get_group::Group;
use utoipa::ToSchema;

/// Page of the groups of the platform, administrator view.
#[derive(Debug, serde::Deserialize, serde::Serialize, ToSchema)]
pub struct AdminGetGroupsResultView {
    /// Groups of the page, whether or not the administrator is a member of them. Empty past the
    /// last one.
    groups: Vec<Group>,
}

impl From<Vec<Group>> for AdminGetGroupsResultView {
    fn from(groups: Vec<Group>) -> Self {
        Self { groups }
    }
}
