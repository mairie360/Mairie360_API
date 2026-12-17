//! The query views behind the course administration (MAIR-817): creation, update, id checks,
//! saves of modules and files, deletions.

use crate::common::{fixture_db, get_smart_db};
use crate::queries::fixtures::{count_rows, create_attachment, create_course, create_module};
use elearning_api::database::admin::formations::check_course_content::view::{
    CheckCourseContentQueryView, CourseContentCheckRow, KeptFile,
};
use elearning_api::database::admin::formations::create_course::view::{
    CourseFields, CreateCourseQueryView,
};
use elearning_api::database::admin::formations::delete_course::view::DeleteCourseQueryView;
use elearning_api::database::admin::formations::delete_course_content::view::{
    CourseContent, DeleteCourseContentQueryView,
};
use elearning_api::database::admin::formations::save_file::view::{FileFields, SaveFilesQueryView};
use elearning_api::database::admin::formations::save_module::view::{
    ModuleFields, SaveModulesQueryView,
};
use elearning_api::database::admin::formations::update_course::view::UpdateCourseQueryView;
use mairie360_api_lib::database::db_interface::{ApiRequestDto, QueryParam};
use mairie360_api_lib::smart_db::SmartDatabase;

fn fields(name: &str) -> CourseFields {
    CourseFields {
        name: name.to_string(),
        description: None,
        category: Some("Sécurité".to_string()),
        level: Some("advanced".to_string()),
        is_mandatory: true,
        deadline: chrono::NaiveDate::from_ymd_opt(2030, 1, 31),
        source: "platform".to_string(),
        instructor: Some("Service RH".to_string()),
    }
}

fn link(title: &str, sort_order: i32) -> FileFields {
    FileFields {
        title: title.to_string(),
        description: None,
        file_type: "link".to_string(),
        duration_seconds: Some(60),
        is_required: false,
        sort_order,
        url: Some("https://example.org/link".to_string()),
        file_key: None,
        file_name: None,
        file_size_bytes: None,
    }
}

#[tokio::test]
async fn test_create_and_update_course_write_every_field() {
    let db = get_smart_db().await;
    let course: i32 = db
        .fetch_scalar(&CreateCourseQueryView::new(&fields("Créée")))
        .await
        .expect("create failed");
    assert!(course > 0);

    let found: bool = db
        .fetch_scalar(&UpdateCourseQueryView::new(
            course as u64,
            &fields("Mise à jour"),
        ))
        .await
        .expect("update failed");
    assert!(found);
    let missing: bool = db
        .fetch_scalar(&UpdateCourseQueryView::new(
            u64::from(u32::MAX),
            &fields("X"),
        ))
        .await
        .expect("update failed");
    assert!(!missing);

    let deleted: bool = db
        .fetch_scalar(&DeleteCourseQueryView::new(course as u64))
        .await
        .expect("delete failed");
    assert!(deleted);
    let again: bool = db
        .fetch_scalar(&DeleteCourseQueryView::new(course as u64))
        .await
        .expect("delete failed");
    assert!(!again);
}

fn module_fields(name: &str, sort_order: i32) -> ModuleFields {
    ModuleFields {
        name: name.to_string(),
        description: Some("Description".to_string()),
        sort_order,
    }
}

#[tokio::test]
async fn test_save_modules_and_files_insert_then_update() {
    let db = get_smart_db().await;
    let fx = fixture_db().await;
    let course = create_course(&fx, "Contenu", "Contenu").await;

    let modules: Vec<i32> = db
        .fetch_one(&SaveModulesQueryView::new(
            course as u64,
            &[(None, module_fields("Module", 1))],
        ))
        .await
        .expect("insert module");
    assert_eq!(modules.len(), 1);
    let module = modules[0];
    let same: Vec<i32> = db
        .fetch_one(&SaveModulesQueryView::new(
            course as u64,
            &[(Some(module as u64), module_fields("Module", 3))],
        ))
        .await
        .expect("update module");
    assert_eq!(same, modules);

    db.execute(SaveFilesQueryView::new(&[(
        module as u64,
        None,
        link("Lien", 1),
    )]))
    .await
    .expect("insert file");
    assert_eq!(count_rows(&fx, "course_attachments", course).await, 1);
    let file = first_attachment(&fx, module).await;
    let quiz = FileFields {
        file_type: "quiz".to_string(),
        url: None,
        ..link("Quiz", 2)
    };
    db.execute(SaveFilesQueryView::new(&[(
        module as u64,
        Some(file as u64),
        quiz,
    )]))
    .await
    .expect("update file");
    assert_eq!(count_rows(&fx, "course_attachments", course).await, 1);
    assert_eq!(count_rows(&fx, "course_modules", course).await, 1);
}

/// MAIR-1432: a mix of kept and new modules comes back in the order of the batch, and a full
/// course (100 modules of 100 files) is written by two statements.
#[tokio::test]
async fn test_save_modules_keeps_the_order_of_the_batch_for_a_full_course() {
    let db = get_smart_db().await;
    let fx = fixture_db().await;
    let course = create_course(&fx, "Complète", "Complète").await;
    let kept = create_module(&fx, course, "Gardé", "Contenu", 9).await;

    // new, kept, new, then 97 new ones
    let mut batch = vec![
        (None, module_fields("M1", 1)),
        (Some(kept as u64), module_fields("M2", 2)),
        (None, module_fields("M3", 3)),
    ];
    for i in 4..=100 {
        batch.push((None, module_fields(&format!("M{i}"), i)));
    }
    let ids: Vec<i32> = db
        .fetch_one(&SaveModulesQueryView::new(course as u64, &batch))
        .await
        .expect("save modules");
    assert_eq!(ids.len(), 100);
    assert_eq!(ids[1], kept);
    let titles = module_titles(&fx, &ids).await;
    let expected: Vec<String> = (1..=100).map(|i| format!("M{i}")).collect();
    assert_eq!(titles, expected);

    let files: Vec<_> = ids
        .iter()
        .flat_map(|module| {
            (1..=100).map(move |f| (*module as u64, None, link(&format!("F{f}"), f)))
        })
        .collect();
    db.execute(SaveFilesQueryView::new(&files))
        .await
        .expect("save files");
    assert_eq!(count_rows(&fx, "course_attachments", course).await, 10_000);
}

#[derive(serde::Deserialize)]
struct FirstAttachment {
    params: Vec<QueryParam>,
}

impl ApiRequestDto for FirstAttachment {
    fn query_sql(&self) -> &'static str {
        "SELECT id FROM course_attachments WHERE module_id = $1"
    }

    fn query_params(&self) -> &[QueryParam] {
        &self.params
    }
}

async fn first_attachment(fx: &SmartDatabase, module: i32) -> i32 {
    fx.fetch_scalar(&FirstAttachment {
        params: vec![QueryParam::I32(module)],
    })
    .await
    .expect("attachment")
}

#[derive(serde::Deserialize)]
struct ModuleTitles {
    params: Vec<QueryParam>,
}

impl ApiRequestDto for ModuleTitles {
    fn query_sql(&self) -> &'static str {
        // `$1` holds the ids as a JSON array; the titles come back in that order.
        "SELECT to_jsonb(array_agg(m.title ORDER BY i.ord)) \
         FROM jsonb_array_elements_text($1::jsonb) WITH ORDINALITY AS i(id, ord) \
         JOIN course_modules m ON m.id = i.id::int"
    }

    fn query_params(&self) -> &[QueryParam] {
        &self.params
    }
}

/// The titles of the modules, in the order of `ids`.
async fn module_titles(fx: &SmartDatabase, ids: &[i32]) -> Vec<String> {
    fx.fetch_one(&ModuleTitles {
        params: vec![QueryParam::Text(serde_json::to_string(ids).unwrap())],
    })
    .await
    .expect("titles")
}

#[tokio::test]
async fn test_check_course_content_refuses_foreign_ids_and_retyped_stored_files() {
    let db = get_smart_db().await;
    let fx = fixture_db().await;
    let course = create_course(&fx, "Vérification", "Vérification").await;
    let module = create_module(&fx, course, "Module", "Contenu", 1).await;
    let video = create_attachment(&fx, module, "v.mp4", "video", "s3/v", 1).await;
    let quiz = create_attachment(&fx, module, "Quiz", "quiz", "", 0).await;
    let other = create_course(&fx, "Autre", "Autre").await;
    let other_module = create_module(&fx, other, "Autre", "Contenu", 1).await;
    let foreign = create_attachment(&fx, other_module, "Autre", "quiz", "", 0).await;
    let kept = |id: i32, file_type: &str| KeptFile {
        id,
        file_type: file_type.to_string(),
    };

    let row: CourseContentCheckRow = db
        .fetch_one(&CheckCourseContentQueryView::new(
            course as u64,
            &[module as u64],
            &[kept(video, "video"), kept(quiz, "link")],
        ))
        .await
        .expect("query failed");
    assert!(row.unknown_modules().is_empty());
    assert!(row.unknown_files().is_empty());
    assert!(row.retyped_files().is_empty());

    let row: CourseContentCheckRow = db
        .fetch_one(&CheckCourseContentQueryView::new(
            course as u64,
            &[other_module as u64],
            &[
                kept(video, "pdf"),
                kept(quiz, "audio"),
                kept(foreign, "quiz"),
            ],
        ))
        .await
        .expect("query failed");
    assert_eq!(row.unknown_modules(), [other_module]);
    assert_eq!(row.unknown_files(), [foreign]);
    let mut retyped = row.retyped_files().to_vec();
    retyped.sort_unstable();
    let mut expected = vec![video, quiz];
    expected.sort_unstable();
    assert_eq!(retyped, expected);
}

#[tokio::test]
async fn test_delete_course_content_keeps_the_listed_rows_of_the_course_only() {
    let db = get_smart_db().await;
    let fx = fixture_db().await;
    let course = create_course(&fx, "Suppression", "Suppression").await;
    let kept_module = create_module(&fx, course, "Gardé", "Contenu", 1).await;
    let dropped_module = create_module(&fx, course, "Supprimé", "Contenu", 2).await;
    let kept_file = create_attachment(&fx, kept_module, "Gardé", "quiz", "", 0).await;
    create_attachment(&fx, kept_module, "Supprimé", "quiz", "", 0).await;
    create_attachment(&fx, dropped_module, "Supprimé aussi", "quiz", "", 0).await;
    let other = create_course(&fx, "Intacte", "Intacte").await;
    let other_module = create_module(&fx, other, "Intact", "Contenu", 1).await;
    create_attachment(&fx, other_module, "Intact", "quiz", "", 0).await;

    db.execute(DeleteCourseContentQueryView::new(
        CourseContent::Files,
        course as u64,
        &[kept_file as u64],
    ))
    .await
    .expect("delete files");
    assert_eq!(count_rows(&fx, "course_attachments", course).await, 1);
    db.execute(DeleteCourseContentQueryView::new(
        CourseContent::Modules,
        course as u64,
        &[kept_module as u64],
    ))
    .await
    .expect("delete modules");
    assert_eq!(count_rows(&fx, "course_modules", course).await, 1);
    // Another course is never touched.
    assert_eq!(count_rows(&fx, "course_modules", other).await, 1);
    assert_eq!(count_rows(&fx, "course_attachments", other).await, 1);
}
