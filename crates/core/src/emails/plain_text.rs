use std::collections::HashMap;

use mairie360_api_lib::email::EmailTemplate;
use serde_json::Value;

/// An e-mail whose text variables lose `<` and `>` when it is sent (MAIR-1509).
///
/// Resend inserts the variables as they are in the HTML of the templates, and some are typed by users
/// or sent by their browser (names, passkey label, device). The characters are removed, not escaped:
/// a variable may also be in the subject, which would show the entities. The links never hold them.
pub(super) struct PlainText<'a, T>(pub(super) &'a T);

impl<T: EmailTemplate> EmailTemplate for PlainText<'_, T> {
    fn alias(&self) -> &'static str {
        self.0.alias()
    }

    fn variables(&self) -> HashMap<String, Value> {
        let mut variables = self.0.variables();
        for value in variables.values_mut() {
            if let Value::String(text) = value {
                text.retain(|c| !matches!(c, '<' | '>'));
            }
        }
        variables
    }
}
