//! MAIR-247: the OpenAPI contract (what the BFFs read through `@mairie360/*-api-openapi`) is
//! written in English. Fails on any French text that comes back into a description, a summary
//! or an example.

use project_api::endpoints::swagger::ApiDoc;
use utoipa::OpenApi;

/// French texts kept on purpose, removed before the check.
const ALLOWED: &[&str] = &[
    // Labels of the task history, written in French for the interface (MAIR-1418). Longest
    // first: the texts are removed in this order.
    "Priorité : Moyenne → Haute · Échéance : 12/10/2026 → 30/10/2026",
    "Statut : À faire → En cours",
    "Tâche créée",
    // Texts mairie360_api_lib returns today (401 / 404 examples).
    "Jeton expiré",
    "Utilisateur inconnu",
    // Status and template names seeded by the database (Devops/Database, MAIR-566).
    "Les tâches terminées attendent une validation.",
    "Status changed: À faire → En cours",
    "À faire, en cours, terminé.",
    "Avec validation",
    "À faire",
    "À valider",
    "Terminé",
    // Person name of an example.
    "Bensaïd",
];

/// French texts kept on purpose at one place of the contract only: the field names of the task
/// history (MAIR-1418), as `(where, the whole value)`. `where` is a part of the JSON pointer of
/// the value: the `label` of `TaskHistoryChange` (its example, and its description quoting one)
/// and the `label` of a change in the example of the task collaboration.
const ALLOWED_AT: &[(&str, &str)] = &[
    (
        "/components/schemas/TaskHistoryChange/properties/label/example",
        "Priorité",
    ),
    (
        "/components/schemas/TaskHistoryChange/properties/label/description",
        "Name of the field as the interface shows it, in French (« Priorité »).",
    ),
    (
        "/collaboration/get/responses/200/content/application/json/example/history/0/details/0/label",
        "Priorité",
    ),
    (
        "/collaboration/get/responses/200/content/application/json/example/history/0/details/1/label",
        "Échéance",
    ),
];

const FRENCH_WORDS: &[&str] = &[
    "les",
    "des",
    "une",
    "est",
    "pour",
    "avec",
    "sans",
    "dans",
    "aucun",
    "aucune",
    "identifiant",
    "utilisateur",
    "requête",
    "erreur",
    "corps",
    "chemin",
    "renvoie",
    // Unaccented words (review of the MAIR-247 PRs: "Nom du projet." and "Oui" went through).
    "de",
    "du",
    "la",
    "le",
    "au",
    "aux",
    "nom",
    "oui",
    "projet",
    "retourne",
    "fichier",
    "liste",
    "travaux",
    "voirie",
    "chantier",
    "accueil",
    "urbanisme",
    "autoroute",
];

/// Every string of `value`, with its JSON pointer.
fn strings(value: &serde_json::Value, pointer: &str, out: &mut Vec<(String, String)>) {
    match value {
        serde_json::Value::String(s) => out.push((pointer.to_owned(), s.clone())),
        serde_json::Value::Array(items) => items
            .iter()
            .enumerate()
            .for_each(|(i, v)| strings(v, &format!("{pointer}/{i}"), out)),
        serde_json::Value::Object(map) => map
            .iter()
            .for_each(|(k, v)| strings(v, &format!("{pointer}/{k}"), out)),
        _ => {}
    }
}

/// A French text the contract keeps on purpose at this place (`ALLOWED_AT`).
fn allowed_at(pointer: &str, text: &str) -> bool {
    ALLOWED_AT
        .iter()
        .any(|(place, value)| pointer.ends_with(place) && text == *value)
}

fn is_french(text: &str) -> bool {
    let text = ALLOWED
        .iter()
        .fold(text.to_owned(), |t, a| t.replace(a, ""));
    text.chars().any(|c| "àâçéèêëîïôûùüÿœÀÂÇÉÈÊÎÔÛ".contains(c))
        || text
            .split(|c: char| !c.is_alphanumeric())
            .any(|word| FRENCH_WORDS.contains(&word.to_lowercase().as_str()))
}

#[test]
fn mair_247_openapi_contract_has_no_french_text() {
    let spec = serde_json::to_value(ApiDoc::openapi()).expect("the spec serializes");
    let mut texts = Vec::new();
    strings(&spec, "", &mut texts);
    let french: Vec<&(String, String)> = texts
        .iter()
        .filter(|(pointer, text)| !allowed_at(pointer, text) && is_french(text))
        .collect();
    assert!(
        french.is_empty(),
        "French text in the OpenAPI contract: {french:#?}"
    );
}

#[test]
fn mair_247_detector_flags_french() {
    assert!(is_french("Identifiant de la conversation."));
    assert!(is_french("Erreur de base de données."));
    assert!(!is_french("Id of the conversation."));
    // Unaccented French found in review.
    for text in [
        "Nom du projet.",
        "Description du module.",
        "Retourne la liste.",
        "Oui",
        "Travaux de voirie",
        "Service urbanisme",
    ] {
        assert!(is_french(text), "{text}");
    }
    assert!(!is_french("Name of the project."));
    assert!(!is_french("The user in charge of the project."));
    assert!(!is_french("Jeton expiré"));
    // The field names of the task history pass at their place only, as a whole value.
    assert!(is_french("Priorité"));
    assert!(is_french("Échéancier"));
    let label = "/components/schemas/TaskHistoryChange/properties/label/example";
    assert!(allowed_at(label, "Priorité"));
    assert!(!allowed_at(label, "Échéancier"));
    assert!(!allowed_at(
        "/components/schemas/TaskHistoryChange/properties/label/description",
        "Priorité"
    ));
    assert!(!allowed_at(
        "/components/schemas/Task/properties/title/description",
        "Priorité"
    ));
}
