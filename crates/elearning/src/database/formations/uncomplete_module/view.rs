use mairie360_api_lib::database::db_interface::{
    id_from_sql, id_to_sql, ApiRequestDto, QueryParam,
};

/// Marks a module as not completed for a user, when the user is enrolled in the course of the path
/// and the module belongs to that course: the learner ticked it by mistake. Only that module
/// changes, the modules after it keep their state. A module that is not completed is accepted
/// again (idempotence) and nothing is written.
///
/// The access check and the update run as a single statement. The enrolment row is
/// locked `FOR UPDATE` for the same reasons as [`CompleteModuleQueryView`](crate::database::formations::complete_module::view::CompleteModuleQueryView): an
/// unenrolment in flight either waits for this statement or wins, and the database-side trigger
/// (`fn_update_user_course_progress`), which updates the parent `user_courses` row, does not
/// deadlock with another write of the same user. That trigger sends a completed course back in
/// progress and clears its completion date. Read the result with `fetch_one` into an
/// [`UncompleteModuleRow`].
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct UncompleteModuleQueryView {
    params: Vec<QueryParam>,
}

impl UncompleteModuleQueryView {
    pub fn new(user_id: u64, formation_id: u64, module_id: u64) -> Self {
        Self {
            params: vec![
                QueryParam::I32(id_to_sql(user_id)),
                QueryParam::I32(id_to_sql(formation_id)),
                QueryParam::I32(id_to_sql(module_id)),
            ],
        }
    }

    pub fn user_id(&self) -> u64 {
        id_from_sql(self.params[0].as_i32())
    }

    pub fn formation_id(&self) -> u64 {
        id_from_sql(self.params[1].as_i32())
    }

    pub fn module_id(&self) -> u64 {
        id_from_sql(self.params[2].as_i32())
    }
}

impl ApiRequestDto for UncompleteModuleQueryView {
    fn query_sql(&self) -> &'static str {
        "WITH enrolment AS ( \
            SELECT 1 FROM user_courses WHERE user_id = $1 AND course_id = $2 FOR UPDATE \
         ), decision AS ( \
            SELECT \
                EXISTS(SELECT 1 FROM enrolment) AS enrolled, \
                EXISTS( \
                    SELECT 1 FROM course_modules WHERE id = $3 AND course_id = $2 \
                ) AS module_in_formation \
         ), updated AS ( \
            UPDATE user_modules SET is_completed = FALSE, completed_at = NULL \
            WHERE user_id = $1 AND module_id = $3 AND is_completed \
              AND (SELECT enrolled AND module_in_formation FROM decision) \
            RETURNING 1 \
         ) \
         SELECT to_jsonb(t) FROM ( \
            SELECT enrolled, module_in_formation, \
                (SELECT COUNT(*) FROM updated) > 0 AS uncompleted \
            FROM decision \
         ) t"
    }

    fn query_params(&self) -> &[QueryParam] {
        &self.params
    }
}

/// Outcome of an [`UncompleteModuleQueryView`]. Nothing was written unless the user is enrolled and
/// the module is in the course.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct UncompleteModuleRow {
    enrolled: bool,
    module_in_formation: bool,
    uncompleted: bool,
}

impl UncompleteModuleRow {
    /// The user is enrolled in the course of the path.
    pub fn enrolled(&self) -> bool {
        self.enrolled
    }

    /// The module exists and belongs to the course of the path.
    pub fn module_in_formation(&self) -> bool {
        self.module_in_formation
    }

    /// A completed module was set back to not completed by this statement (`false` when it was not
    /// completed: nothing to do).
    pub fn uncompleted(&self) -> bool {
        self.uncompleted
    }
}
