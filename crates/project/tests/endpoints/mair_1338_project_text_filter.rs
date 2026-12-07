//! MAIR-1338: the `search` filter of `GET /api/v1/projects/` is an `ILIKE` on the title and the
//! description (served by their trigram indexes), case-insensitive, where `%`, `_` and `\` of the
//! term only match themselves. Each test isolates its rows with a unique marker.

use serde_json::{json, Value};

use super::{get, json, post, TestContext};
use crate::common::fixtures::unique_suffix;
use crate::init_app;

fn titles(list: &Value) -> Vec<String> {
    let mut titles: Vec<String> = list["projects"]
        .as_array()
        .expect("projects")
        .iter()
        .map(|item| item["name"].as_str().unwrap().to_string())
        .collect();
    titles.sort();
    titles
}

#[actix_web::test]
async fn mair_1338_matches_the_title_or_the_description_whatever_the_case() {
    let ctx = TestContext::new().await;
    let app = init_app!(ctx);
    let owner = ctx.user("Owner", Some("Responsable")).await;
    let marker = format!("Kermesse{}", unique_suffix());

    for body in [
        json!({ "name": format!("{marker} de printemps") }),
        json!({ "name": "Préau", "description": format!("Abri pour la {marker}") }),
        json!({ "name": "Cantine", "description": "Menus bio" }),
    ] {
        json(&app, post("/api/v1/projects/", owner, body)).await;
    }

    let upper = marker.to_uppercase();
    let list = json(
        &app,
        get(&format!("/api/v1/projects/?search={upper}"), owner),
    )
    .await;
    assert_eq!(list["total"], 2, "{list}");
    assert_eq!(
        titles(&list),
        vec![format!("{marker} de printemps"), "Préau".to_string()]
    );
}

#[actix_web::test]
async fn mair_1338_wildcards_of_the_term_only_match_themselves() {
    let ctx = TestContext::new().await;
    let app = init_app!(ctx);
    let owner = ctx.user("Owner", Some("Responsable")).await;
    let marker = format!("Budget{}", unique_suffix());

    for name in [
        format!("{marker} 100% voté"),
        format!("{marker} 1000 voté"),
        format!("{marker} a_b"),
        format!("{marker} axb"),
        format!("{marker} c\\d"),
        format!("{marker} cd"),
    ] {
        json(
            &app,
            post("/api/v1/projects/", owner, json!({ "name": name })),
        )
        .await;
    }

    // `%25` = `%`, `%5C` = `\`: as wildcards they would match the sibling of each pair too.
    for (term, expected) in [
        (format!("{marker}%20100%25"), format!("{marker} 100% voté")),
        (format!("{marker}%20a_b"), format!("{marker} a_b")),
        (format!("{marker}%20c%5Cd"), format!("{marker} c\\d")),
    ] {
        let list = json(
            &app,
            get(&format!("/api/v1/projects/?search={term}"), owner),
        )
        .await;
        assert_eq!(titles(&list), vec![expected], "{term}: {list}");
    }
}

#[test]
fn mair_1338_the_filter_is_an_escaped_ilike_on_the_indexed_columns() {
    use mairie360_api_lib::database::db_interface::ApiRequestDto;
    use project_api::database::project::get_projects::view::GetProjectsQueryView;

    let sql = GetProjectsQueryView::new(1, 10, 0).query_sql();
    assert!(!sql.contains("strpos"), "{sql}");
    assert!(sql.contains("p.title ILIKE"), "{sql}");
    assert!(sql.contains("p.description ILIKE"), "{sql}");
    assert_eq!(sql.matches("ESCAPE '\\'").count(), 2, "{sql}");
}
