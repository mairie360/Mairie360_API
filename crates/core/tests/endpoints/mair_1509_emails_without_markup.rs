//! MAIR-1509: the Resend templates insert their variables as they are in the HTML of the e-mails, so
//! `<` and `>` are removed from every text the account e-mails are filled with.

use crate::common::fake_resend::{account_emails, sent_to};
use core_api::emails::PasskeyChange;
use serde_json::{json, Value};
use serial_test::serial;

const MARKUP: &str = r#"<a href="https://evil.example">x</a>"#;
const PLAIN: &str = r#"a href="https://evil.example"x/a"#;

/// Variables of the only e-mail sent to `to`, after checking that none of them holds markup.
fn variables_sent_to(to: &str) -> Value {
    let sent = sent_to(to);
    assert_eq!(sent.len(), 1, "one e-mail to {to}");
    let variables = sent[0]["template"]["variables"].clone();
    for (name, value) in variables.as_object().unwrap() {
        let text = value.to_string();
        assert!(!text.contains(['<', '>']), "{name}: {text}");
    }
    variables
}

// Another test makes the shared fake Resend refuse every e-mail.
#[tokio::test]
#[serial(fake_resend)]
async fn mair_1509_a_passkey_e_mail_carries_no_markup_from_its_label_or_device() {
    let to = "mair-1509-passkey@example.invalid";
    account_emails()
        .send_passkey_changed(
            to,
            "Zoé & \"Léa\"",
            PasskeyChange::Added,
            MARKUP,
            MARKUP,
            "203.0.113.7",
        )
        .await
        .unwrap();
    let variables = variables_sent_to(to);
    assert_eq!(variables["PASSKEY_LABEL"], json!(PLAIN));
    assert_eq!(variables["DEVICE"], json!(PLAIN));
    assert_eq!(variables["CHANGE"], json!("ajoutée"));
    // Only the angle brackets go: the rest is sent as typed.
    assert_eq!(variables["USER_FIRST_NAME"], json!("Zoé & \"Léa\""));
}

// Another test makes the shared fake Resend refuse every e-mail.
#[tokio::test]
#[serial(fake_resend)]
async fn mair_1509_an_invitation_carries_no_markup_and_keeps_its_link() {
    let to = "mair-1509-invitation@example.invalid";
    account_emails()
        .send_account_invitation(to, MARKUP, "abc-123_X")
        .await
        .unwrap();
    let variables = variables_sent_to(to);
    assert_eq!(variables["USER_FIRST_NAME"], json!(PLAIN));
    assert_eq!(
        variables["SET_PASSWORD_URL"],
        json!("https://login.mairie360.test/reset-password?token=abc-123_X")
    );
    assert!(variables["EXPIRE_DAYS"].is_number());
}
