//! Règles de validation et modification partielle des événements (sans base de données).

use calendar_api::database::event::model::{
    EventCategory, EventInput, EventRecurrence, EventVisibility, RecurrenceFrequency,
};
use calendar_api::endpoints::v1::events::id::members::post::view::PostMemberView;
use calendar_api::endpoints::v1::events::id::patch::view::PatchEventView;
use calendar_api::endpoints::v1::events::id::validation::view::UpdateEventValidationView;
use calendar_api::endpoints::v1::events::post::view::PostEventView;
use calendar_api::endpoints::v1::events::validate_event_input;
use calendar_api::endpoints::v1::get::view::{GetCalendarParams, MAX_CALENDAR_RANGE_DAYS};
use chrono::{Duration, NaiveDate, TimeZone, Utc};

fn input() -> EventInput {
    let start = Utc.with_ymd_and_hms(2026, 9, 14, 10, 0, 0).unwrap();
    EventInput {
        name: "Conseil".to_string(),
        description: Some("Ordre du jour".to_string()),
        start,
        end: start + Duration::hours(1),
        visibility: EventVisibility::Public,
        category: EventCategory::Meeting,
        service: Some("Urbanisme".to_string()),
        location: Some("Salle A".to_string()),
        recurrence: None,
    }
}

fn weekly(
    days: Option<Vec<u8>>,
    ends_on: Option<NaiveDate>,
    interval: u32,
) -> Option<EventRecurrence> {
    Some(EventRecurrence {
        frequency: RecurrenceFrequency::Weekly,
        interval,
        days_of_week: days,
        ends_on,
    })
}

#[test]
fn event_input_validation() {
    assert!(validate_event_input(&input()).is_ok());

    let mut blank = input();
    blank.name = "  ".to_string();
    let mut reversed = input();
    reversed.end = reversed.start;
    let mut long_service = input();
    long_service.service = Some("x".repeat(129));
    assert!(validate_event_input(&blank).is_err());
    assert!(validate_event_input(&reversed).is_err());
    assert!(validate_event_input(&long_service).is_err());

    for (recurrence, valid) in [
        (
            weekly(Some(vec![1, 3]), NaiveDate::from_ymd_opt(2026, 9, 14), 1),
            true,
        ),
        (weekly(None, None, 365), true),
        (weekly(Some(vec![]), None, 1), false),
        (weekly(Some(vec![7]), None, 1), false),
        (weekly(Some(vec![2, 2]), None, 1), false),
        (weekly(None, None, 0), false),
        (weekly(None, NaiveDate::from_ymd_opt(2026, 9, 13), 1), false),
        (weekly(None, NaiveDate::from_ymd_opt(2999, 12, 31), 1), true),
        (weekly(None, NaiveDate::from_ymd_opt(3000, 1, 1), 1), false),
    ] {
        let mut event = input();
        event.recurrence = recurrence.clone();
        assert_eq!(
            validate_event_input(&event).is_ok(),
            valid,
            "{recurrence:?}"
        );
    }
}

#[test]
fn patch_keeps_missing_fields_and_clears_explicit_nulls() {
    let recurring = PatchEventView {
        recurrence: Some(weekly(Some(vec![1]), None, 2)),
        ..PatchEventView::default()
    }
    .apply_to(input());
    assert_eq!(recurring.recurrence, weekly(Some(vec![1]), None, 2));
    assert_eq!(recurring.location.as_deref(), Some("Salle A"));

    let patch: PatchEventView = serde_json::from_str(
        r#"{"name":" Conseil municipal ","location":null,"recurrence":null,"category":"ceremony"}"#,
    )
    .unwrap();
    let patched = patch.apply_to(recurring);

    assert_eq!(patched.name, "Conseil municipal");
    assert_eq!(patched.location, None);
    assert_eq!(patched.recurrence, None);
    assert_eq!(patched.category, EventCategory::Ceremony);
    assert_eq!(patched.description.as_deref(), Some("Ordre du jour"));
    assert_eq!(patched.service.as_deref(), Some("Urbanisme"));
}

#[test]
fn patch_reads_the_dates_under_the_post_and_get_names() {
    let patch: PatchEventView = serde_json::from_str(
        r#"{"events_start_time":"2026-10-12T18:00:00Z","events_end_time":"2026-10-12T20:00:00Z"}"#,
    )
    .unwrap();
    let patched = patch.apply_to(input());
    assert_eq!(
        patched.start,
        Utc.with_ymd_and_hms(2026, 10, 12, 18, 0, 0).unwrap()
    );
    assert_eq!(
        patched.end,
        Utc.with_ymd_and_hms(2026, 10, 12, 20, 0, 0).unwrap()
    );
    assert!(patched.changes_schedule(&input()));

    // Legacy names are still read.
    let legacy: PatchEventView =
        serde_json::from_str(r#"{"event_end_time":"2026-10-12T20:00:00Z"}"#).unwrap();
    assert!(legacy.events_end_time.is_some());
}

#[test]
fn write_bodies_reject_unknown_fields() {
    assert!(serde_json::from_str::<PatchEventView>(r#"{"start":"2026-10-12T18:00:00Z"}"#).is_err());
    assert!(serde_json::from_str::<PostEventView>(
        r#"{"name":"Conseil","events_start_time":"2026-10-12T18:00:00Z","events_end_time":"2026-10-12T20:00:00Z","colour":"red"}"#,
    )
    .is_err());
    assert!(serde_json::from_str::<PostMemberView>(r#"{"user_id":51,"role":"admin"}"#).is_err());
    assert!(serde_json::from_str::<UpdateEventValidationView>(
        r#"{"status":"approved","comment":"ok"}"#
    )
    .is_err());
}

#[test]
fn calendar_period_is_bounded() {
    let start = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
    let params = |end| GetCalendarParams { start, end };
    assert!(params(start).is_valid());
    assert!(params(start + Duration::days(MAX_CALENDAR_RANGE_DAYS)).is_valid());
    assert!(
        !params(start + Duration::days(MAX_CALENDAR_RANGE_DAYS) + Duration::seconds(1)).is_valid()
    );
    assert!(!params(start - Duration::seconds(1)).is_valid());
}

#[test]
fn recurrence_json_contract() {
    let json = serde_json::to_value(weekly(
        Some(vec![1, 5]),
        NaiveDate::from_ymd_opt(2026, 12, 18),
        2,
    ))
    .unwrap();

    assert_eq!(
        json,
        serde_json::json!({ "frequency": "weekly", "interval": 2, "days_of_week": [1, 5], "ends_on": "2026-12-18" })
    );
}

/// MAIR-1439: `days_of_week` set implies a weekly rule, whatever the other fields.
#[test]
fn days_of_week_only_with_weekly_frequency() {
    let start = Utc.with_ymd_and_hms(2026, 9, 14, 10, 0, 0).unwrap();
    for frequency in [
        RecurrenceFrequency::Daily,
        RecurrenceFrequency::Weekly,
        RecurrenceFrequency::Monthly,
    ] {
        for days in [None, Some(vec![0u8]), Some(vec![1, 3])] {
            let rule = EventRecurrence {
                frequency,
                interval: 1,
                days_of_week: days.clone(),
                ends_on: None,
            };
            let valid = days.is_none() || frequency == RecurrenceFrequency::Weekly;
            assert_eq!(rule.is_valid_for(start), valid, "{frequency:?} {days:?}");
        }
    }
}
