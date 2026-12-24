use chrono::NaiveDate;
use serde_json::{json, Value};

use super::*;
use crate::generator::{self, wcif, GeneratorConfig};
use crate::utils::read_json_file;

/// One venue, two rooms, a day on 2030-06-01: 333 round 1 with two groups in
/// the first room, lunch in the second.
fn schedule() -> Value {
    json!({
        "startDate": "2030-06-01",
        "numberOfDays": 1,
        "venues": [{
            "id": 1,
            "rooms": [
                {"id": 1, "activities": [{
                    "id": 1, "name": "3x3x3 Cube, Round 1", "activityCode": "333-r1",
                    "startTime": "2030-06-01T08:00:00Z", "endTime": "2030-06-01T09:00:00Z",
                    "childActivities": [
                        {"id": 11, "name": "Group 1", "activityCode": "333-r1-g1",
                         "startTime": "2030-06-01T08:00:00Z", "endTime": "2030-06-01T08:30:00Z",
                         "childActivities": []},
                        {"id": 12, "name": "Group 2", "activityCode": "333-r1-g2",
                         "startTime": "2030-06-01T08:30:00Z", "endTime": "2030-06-01T09:00:00Z",
                         "childActivities": []},
                    ],
                }]},
                {"id": 2, "activities": [{
                    "id": 2, "name": "Lunch", "activityCode": "other-lunch",
                    "startTime": "2030-06-01T11:00:00Z", "endTime": "2030-06-01T12:00:00Z",
                    "childActivities": [],
                }]},
            ],
        }],
    })
}

fn events() -> Value {
    json!([
        {"id": "333", "rounds": [{"id": "333-r1", "format": "a"}]},
        {"id": "333fm", "rounds": [{"id": "333fm-r1", "format": "m"}]},
    ])
}

fn checked(schedule: &Value) -> Result<(), Refusal> {
    check(schedule, &events(), &self::schedule())
}

fn invalid(message: &str) -> Result<(), Refusal> {
    Err(Refusal::Invalid(format!("Validation failed: {}", message)))
}

#[test]
fn an_unchanged_schedule_passes() {
    assert_eq!(check_shape(&schedule()), Ok(()));
    assert_eq!(checked(&schedule()), Ok(()));
}

#[test]
fn a_group_outside_its_round_is_refused() {
    let mut late = schedule();
    late["venues"][0]["rooms"][0]["activities"][0]["childActivities"][1]["endTime"] =
        json!("2030-06-01T09:05:00Z");
    assert_eq!(
        checked(&late),
        invalid("End time should be before parent's end_time")
    );

    let mut early = schedule();
    early["venues"][0]["rooms"][0]["activities"][0]["childActivities"][0]["startTime"] =
        json!("2030-06-01T07:55:00Z");
    assert_eq!(
        checked(&early),
        invalid("Start time should be after parent's start_time")
    );
}

#[test]
fn a_round_moved_with_its_groups_passes_and_without_them_is_refused() {
    let mut moved = schedule();
    let round = &mut moved["venues"][0]["rooms"][0]["activities"][0];
    round["startTime"] = json!("2030-06-01T10:00:00Z");
    round["endTime"] = json!("2030-06-01T11:00:00Z");
    // The groups weren't moved, so the first one fails first.
    assert_eq!(
        checked(&moved),
        invalid("Start time should be after parent's start_time")
    );
    let groups = moved["venues"][0]["rooms"][0]["activities"][0]["childActivities"]
        .as_array_mut()
        .unwrap();
    groups[0]["startTime"] = json!("2030-06-01T10:00:00Z");
    groups[0]["endTime"] = json!("2030-06-01T10:30:00Z");
    groups[1]["startTime"] = json!("2030-06-01T10:30:00Z");
    groups[1]["endTime"] = json!("2030-06-01T11:00:00Z");
    assert_eq!(checked(&moved), Ok(()));
}

#[test]
fn an_end_before_its_start_is_refused_but_an_empty_activity_is_not() {
    let mut backwards = schedule();
    let lunch = &mut backwards["venues"][0]["rooms"][1]["activities"][0];
    lunch["endTime"] = json!("2030-06-01T10:00:00Z");
    assert_eq!(
        checked(&backwards),
        invalid("End time should be after start_time")
    );
    // The WCA compares with <=, so a zero-length activity passes.
    backwards["venues"][0]["rooms"][1]["activities"][0]["endTime"] = json!("2030-06-01T11:00:00Z");
    assert_eq!(checked(&backwards), Ok(()));
}

#[test]
fn the_competition_runs_from_utc_plus_14_to_utc_minus_12() {
    // 2030-06-01 00:00 at UTC+14 is 2030-05-31 10:00 UTC; 2030-06-02 00:00 at
    // UTC−12 is 2030-06-02 12:00 UTC.
    let lunch_at = |start: &str, end: &str| {
        let mut schedule = schedule();
        let lunch = &mut schedule["venues"][0]["rooms"][1]["activities"][0];
        lunch["startTime"] = json!(start);
        lunch["endTime"] = json!(end);
        checked(&schedule)
    };
    assert_eq!(
        lunch_at("2030-05-31T10:00:00Z", "2030-06-02T12:00:00Z"),
        Ok(())
    );
    assert_eq!(
        lunch_at("2030-05-31T09:55:00Z", "2030-05-31T11:00:00Z"),
        invalid("Start time should be after competition's start_time")
    );
    assert_eq!(
        lunch_at("2030-06-02T11:00:00Z", "2030-06-02T12:05:00Z"),
        invalid("End time should be before competition's end_time")
    );
    // A day late, written with an offset.
    assert_eq!(
        lunch_at("2030-06-03T10:00:00+02:00", "2030-06-03T11:00:00+02:00"),
        invalid("End time should be before competition's end_time")
    );
}

#[test]
fn the_dates_of_the_schedule_must_be_the_competitions() {
    let mut moved = schedule();
    moved["startDate"] = json!("2030-06-02");
    assert_eq!(
        checked(&moved),
        Err(Refusal::BadParameter(
            "Wrong start date for competition".to_string()
        ))
    );
    let mut longer = schedule();
    longer["numberOfDays"] = json!(2);
    assert_eq!(
        checked(&longer),
        Err(Refusal::BadParameter(
            "Wrong number of days for competition".to_string()
        ))
    );
}

#[test]
fn activity_codes_must_name_a_round_or_a_known_other_activity() {
    let with_lunch_code = |code: &str| {
        let mut schedule = schedule();
        schedule["venues"][0]["rooms"][1]["activities"][0]["activityCode"] = json!(code);
        checked(&schedule)
    };
    assert_eq!(with_lunch_code("other-misc"), Ok(()));
    assert_eq!(
        with_lunch_code("other-break"),
        invalid("Activity code is an invalid 'other' activity code")
    );
    assert_eq!(with_lunch_code("333-r2"), invalid("Round can't be blank"));
    assert_eq!(with_lunch_code("444-r1"), invalid("Round can't be blank"));
    assert_eq!(with_lunch_code("333fm-r1-a1"), Ok(()));
    assert_eq!(
        with_lunch_code("333fm-r1-a4"),
        invalid("Activity code attempt number should not be larger than the number of expected attempts")
    );

    let mut stray = schedule();
    stray["venues"][0]["rooms"][0]["activities"][0]["childActivities"][1]["activityCode"] =
        json!("333-r2-g2");
    assert_eq!(
        checked(&stray),
        invalid("Activity code round number should match the selected round")
    );
}

#[test]
fn an_id_is_used_once_per_room() {
    let mut twice = schedule();
    twice["venues"][0]["rooms"][0]["activities"][0]["childActivities"][1]["id"] = json!(11);
    assert_eq!(checked(&twice), invalid("Wcif has already been taken"));
    // In another room it is the WCA's to accept.
    let mut elsewhere = schedule();
    elsewhere["venues"][0]["rooms"][1]["activities"][0]["id"] = json!(1);
    assert_eq!(checked(&elsewhere), Ok(()));
}

#[test]
fn a_new_activity_is_checked_like_the_others() {
    let mut added = schedule();
    added["venues"][0]["rooms"][1]["activities"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "id": 3, "name": "Awards", "activityCode": "other-awards",
            "startTime": "2030-06-01T17:00:00Z", "endTime": "2030-06-01T16:45:00Z",
            "childActivities": [],
        }));
    assert_eq!(
        checked(&added),
        invalid("End time should be after start_time")
    );
}

#[test]
fn the_shape_follows_the_wca_schema() {
    let mut no_times = schedule();
    no_times["venues"][0]["rooms"][0]["activities"][0]["childActivities"][1]
        .as_object_mut()
        .unwrap()
        .remove("endTime");
    assert_eq!(
        check_shape(&no_times),
        Err(Refusal::Schema(
            "The property '#/schedule/venues/0/rooms/0/activities/0/childActivities/1' did not contain a required property of 'endTime'".to_string()
        ))
    );
    let mut text_id = schedule();
    text_id["venues"][0]["rooms"][1]["activities"][0]["id"] = json!("2");
    assert_eq!(
        check_shape(&text_id),
        Err(Refusal::Schema(
            "The property '#/schedule/venues/0/rooms/1/activities/0/id' did not match the following type: integer".to_string()
        ))
    );
}

#[test]
fn a_moved_or_left_out_activity_is_replaced_with_its_groups() {
    let unchanged = schedule();
    assert!(replaced_activity_ids(&unchanged, &unchanged).is_empty());

    // Round 1 to the second room: it and its groups are new there.
    let mut moved = schedule();
    let round = moved["venues"][0]["rooms"][0]["activities"]
        .as_array_mut()
        .unwrap()
        .remove(0);
    moved["venues"][0]["rooms"][1]["activities"]
        .as_array_mut()
        .unwrap()
        .push(round);
    assert_eq!(
        replaced_activity_ids(&unchanged, &moved),
        HashSet::from([1, 11, 12])
    );

    // A group left out goes alone; a retimed one stays.
    let mut fewer = schedule();
    let round = &mut fewer["venues"][0]["rooms"][0]["activities"][0];
    round["childActivities"].as_array_mut().unwrap().pop();
    round["childActivities"][0]["endTime"] = json!("2030-06-01T08:45:00Z");
    assert_eq!(
        replaced_activity_ids(&unchanged, &fewer),
        HashSet::from([12])
    );

    // A group under another parent is new there too.
    let mut adopted = schedule();
    let group = adopted["venues"][0]["rooms"][0]["activities"][0]["childActivities"]
        .as_array_mut()
        .unwrap()
        .remove(1);
    adopted["venues"][0]["rooms"][1]["activities"][0]["childActivities"]
        .as_array_mut()
        .unwrap()
        .push(group);
    assert_eq!(
        replaced_activity_ids(&unchanged, &adopted),
        HashSet::from([12])
    );
}

fn generated(vars: &[(&str, &str)]) -> Value {
    let vars: Vec<(String, String)> = vars
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect();
    let config = GeneratorConfig::from_vars(|key| {
        vars.iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.clone())
    })
    .unwrap();
    let start = NaiveDate::from_ymd_opt(2030, 6, 1).unwrap();
    wcif::wcif(&generator::generate(&config, start), wcif::Version::V2)
}

fn passes_as_it_is(wcif: &Value, name: &str) {
    let schedule = &wcif["schedule"];
    assert_eq!(check_shape(schedule), Ok(()), "{}", name);
    assert_eq!(
        check(schedule, &wcif["events"], schedule),
        Ok(()),
        "{}",
        name
    );
    assert!(
        replaced_activity_ids(schedule, schedule).is_empty(),
        "{}",
        name
    );
}

#[test]
fn generated_schedules_pass() {
    let configs: [&[(&str, &str)]; 4] = [
        &[],
        &[
            ("GENERATED_ROOMS", "1"),
            ("GENERATED_DAYS", "1"),
            ("GENERATED_EVENTS", "333:2,222:1,333fm:1,333mbf:1"),
        ],
        &[
            ("GENERATED_ROOMS", "4"),
            ("GENERATED_DAYS", "4"),
            ("GENERATED_COMPETITORS", "300"),
            ("GENERATED_TIMEZONE", "Australia/Sydney"),
        ],
        &[
            ("GENERATED_DAYS", "3"),
            ("GENERATED_TIMEZONE", "America/Los_Angeles"),
            ("GENERATED_SEED", "7"),
        ],
    ];
    for vars in configs {
        passes_as_it_is(&generated(vars), &format!("{:?}", vars));
    }
}

#[test]
fn snapshot_schedules_pass() {
    let mut seen = 0;
    for entry in std::fs::read_dir("data/competitions").unwrap() {
        let dir = entry.unwrap().path();
        for file in ["wcif.json", "wcif_v2.json"] {
            let Ok(wcif) = read_json_file(dir.join(file).to_str().unwrap()) else {
                continue;
            };
            passes_as_it_is(&wcif, &dir.join(file).display().to_string());
            seen += 1;
        }
    }
    assert!(seen >= 7, "only {} snapshots", seen);
}
