//! Training attestations (MAIR-1149): one A4 page per completed formation, in French, rendered
//! by the document engine (MAIR-1276) with the `attestation` template of the templates
//! repository (`mairie360/Templates`). The layout lives in that template; this module only builds
//! the data its `schema.json` describes.

use chrono::NaiveDateTime;
use documents::{Contract, DocumentEngine, RenderError};
use serde_json::{json, Value};

/// Name of the template of the attestations.
pub const DOCUMENT: &str = "attestation";

/// What an attestation states about one completed formation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attestation {
    pub first_name: String,
    pub last_name: String,
    pub course_title: String,
    pub category: Option<String>,
    pub completed_at: NaiveDateTime,
    /// Sum of the durations of the contents of the formation.
    pub duration_seconds: i64,
}

/// `5400` → `1 h 30 min`, `2700` → `45 min`, `7200` → `2 h`.
pub fn format_duration(seconds: i64) -> String {
    let minutes = seconds.max(0) / 60;
    match (minutes / 60, minutes % 60) {
        (0, minutes) => format!("{minutes} min"),
        (hours, 0) => format!("{hours} h"),
        (hours, minutes) => format!("{hours} h {minutes:02} min"),
    }
}

/// The data of the `attestation` template: one entry per attestation, in the given order, the
/// date as `dd/mm/yyyy` and the duration already written out. A blank category is sent as
/// `null` (the template then leaves its line out).
#[must_use]
pub fn template_data(attestations: &[Attestation]) -> Value {
    let entries: Vec<Value> = attestations
        .iter()
        .map(|attestation| {
            json!({
                "first_name": attestation.first_name,
                "last_name": attestation.last_name,
                "course_title": attestation.course_title,
                "category": attestation
                    .category
                    .as_deref()
                    .map(str::trim)
                    .filter(|category| !category.is_empty()),
                "completed_on": attestation.completed_at.format("%d/%m/%Y").to_string(),
                "duration": format_duration(attestation.duration_seconds),
            })
        })
        .collect();
    json!({ "attestations": entries })
}

/// The data of an attestation as the routes build it, checked against every template the engine
/// takes for this document (and by `document-check` in the CI of the templates repository).
fn sample() -> Value {
    template_data(&[Attestation {
        first_name: "Νίκος".to_string(),
        last_name: "Παπαδόπουλος".to_string(),
        course_title: "Охрана труда".to_string(),
        category: Some("Sécurité".to_string()),
        completed_at: chrono::NaiveDate::from_ymd_opt(2026, 12, 31)
            .and_then(|d| d.and_hms_opt(23, 59, 0))
            .unwrap_or_default(),
        duration_seconds: 9_000,
    }])
}

/// The contract of the attestation with its template.
#[must_use]
pub fn contract() -> Contract {
    Contract {
        document: DOCUMENT,
        sample,
    }
}

/// One PDF holding one page per attestation, in the given order. CPU work: call it from a
/// blocking task.
///
/// # Errors
///
/// When the template refuses the data or fails (logged by the engine, without the data).
pub fn render(
    engine: &DocumentEngine,
    attestations: &[Attestation],
) -> Result<Vec<u8>, RenderError> {
    engine.render(DOCUMENT, &template_data(attestations))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attestation(title: &str, category: Option<&str>) -> Attestation {
        Attestation {
            first_name: "Hélène".to_string(),
            last_name: "Dupré".to_string(),
            course_title: title.to_string(),
            category: category.map(str::to_string),
            completed_at: chrono::NaiveDate::from_ymd_opt(2026, 3, 9)
                .unwrap()
                .and_hms_opt(14, 5, 0)
                .unwrap(),
            duration_seconds: 5400,
        }
    }

    fn engine() -> DocumentEngine {
        DocumentEngine::embedded(&[contract()])
    }

    fn pages(attestations: &[Attestation]) -> Vec<Vec<String>> {
        engine()
            .template(DOCUMENT)
            .unwrap()
            .page_lines(&template_data(attestations))
            .unwrap()
    }

    #[test]
    fn durations_read_in_hours_and_minutes() {
        assert_eq!(format_duration(0), "0 min");
        assert_eq!(format_duration(2700), "45 min");
        assert_eq!(format_duration(7200), "2 h");
        assert_eq!(format_duration(5460), "1 h 31 min");
        assert_eq!(format_duration(3900), "1 h 05 min");
        assert_eq!(format_duration(-5), "0 min");
    }

    #[test]
    fn the_data_follows_the_schema_of_the_template() {
        let data = template_data(&[
            attestation("Accueil du public (niveau 1)", Some("Relation usager")),
            attestation("Second", Some("  ")),
            attestation("Troisième", None),
        ]);
        assert_eq!(
            data["attestations"][0],
            json!({
                "first_name": "Hélène",
                "last_name": "Dupré",
                "course_title": "Accueil du public (niveau 1)",
                "category": "Relation usager",
                "completed_on": "09/03/2026",
                "duration": "1 h 30 min",
            })
        );
        assert_eq!(data["attestations"][1]["category"], Value::Null);
        assert_eq!(data["attestations"][2]["category"], Value::Null);
        engine()
            .template(DOCUMENT)
            .unwrap()
            .validate(&data)
            .unwrap();
        engine()
            .template(DOCUMENT)
            .unwrap()
            .validate(&sample())
            .unwrap();
    }

    #[test]
    fn dates_keep_two_digit_days_and_months() {
        let mut early = attestation("Titre", None);
        early.completed_at = chrono::NaiveDate::from_ymd_opt(2027, 1, 2)
            .unwrap()
            .and_hms_opt(0, 0, 0)
            .unwrap();
        assert_eq!(
            template_data(&[early])["attestations"][0]["completed_on"],
            "02/01/2027"
        );
    }

    #[test]
    fn an_attestation_states_the_agent_the_course_the_date_and_the_duration() {
        let pdf = render(
            &engine(),
            &[attestation(
                "Accueil du public (niveau 1)",
                Some("Relation usager"),
            )],
        )
        .unwrap();
        assert!(pdf.starts_with(b"%PDF-"));
        let pages = pages(&[attestation(
            "Accueil du public (niveau 1)",
            Some("Relation usager"),
        )]);
        assert_eq!(pages.len(), 1);
        for expected in [
            "Attestation de formation",
            "Hélène Dupré",
            "Accueil du public (niveau 1)",
            "Catégorie : Relation usager",
            "Durée de la formation : 1 h 30 min",
            "Formation terminée le 09/03/2026",
        ] {
            assert!(
                pages[0].iter().any(|t| t == expected),
                "{expected}: {:?}",
                pages[0]
            );
        }
    }

    #[test]
    fn names_and_titles_outside_latin_1_are_kept() {
        let mut polish = attestation("Bezpieczeństwo w pracy", None);
        polish.first_name = "Łukasz".to_string();
        polish.last_name = "Kowalski".to_string();
        let mut greek = attestation("Ασφάλεια στην εργασία", None);
        greek.first_name = "Νίκος".to_string();
        greek.last_name = "Παπαδόπουλος".to_string();
        let mut russian = attestation("Охрана труда", Some("Безопасность"));
        russian.first_name = "Анна".to_string();
        russian.last_name = "Иванова".to_string();
        let lines: Vec<String> = pages(&[polish, greek, russian]).concat();
        for expected in [
            "Łukasz Kowalski",
            "Bezpieczeństwo w pracy",
            "Νίκος Παπαδόπουλος",
            "Ασφάλεια στην εργασία",
            "Анна Иванова",
            "Охрана труда",
            "Catégorie : Безопасность",
        ] {
            assert!(lines.iter().any(|t| t == expected), "{expected}: {lines:?}");
        }
    }

    #[test]
    fn the_category_line_is_left_out_without_a_category_and_pages_follow_the_order() {
        let pages = pages(&[
            attestation("Premier", None),
            attestation("Second", Some(" ")),
        ]);
        assert_eq!(pages.len(), 2);
        assert!(!pages.concat().iter().any(|t| t.starts_with("Catégorie")));
        assert!(pages[0].iter().any(|t| t == "Premier"));
        assert!(pages[1].iter().any(|t| t == "Second"));
    }

    /// Writes a sample attestation when `ATTESTATION_SAMPLE` names a file (manual check with a
    /// PDF reader or `pdftotext`).
    #[test]
    fn writes_a_sample_when_asked() {
        let Some(path) = std::env::var_os("ATTESTATION_SAMPLE") else {
            return;
        };
        let mut polish = attestation("Bezpieczeństwo w pracy", Some("Sécurité"));
        polish.first_name = "Łukasz".to_string();
        polish.last_name = "Kowalski".to_string();
        std::fs::write(path, render(&engine(), &[polish]).unwrap()).unwrap();
    }
}
