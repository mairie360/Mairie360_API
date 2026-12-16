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
    // Quoted by the description of the field name of `TaskHistoryChange`.
    "« Priorité »",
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

/// French texts kept on purpose only as a whole value: the field names of the task history
/// (MAIR-1418). Removed as substrings, they would let `Échéancier` through as `ier`.
const ALLOWED_VALUES: &[&str] = &["Priorité", "Échéance"];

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

fn strings(value: &serde_json::Value, out: &mut Vec<String>) {
    match value {
        serde_json::Value::String(s) => out.push(s.clone()),
        serde_json::Value::Array(items) => items.iter().for_each(|v| strings(v, out)),
        serde_json::Value::Object(map) => map.values().for_each(|v| strings(v, out)),
        _ => {}
    }
}

fn is_french(text: &str) -> bool {
    if ALLOWED_VALUES.contains(&text) {
        return false;
    }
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
    strings(&spec, &mut texts);
    let french: Vec<&String> = texts.iter().filter(|t| is_french(t)).collect();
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
    // The field names of the task history pass as a whole value only.
    assert!(!is_french("Priorité"));
    assert!(is_french("Échéancier"));
    assert!(is_french("Priorités du projet"));
}
