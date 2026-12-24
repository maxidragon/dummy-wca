//! What the WCA does with the `schedule` of a `PATCH .../wcif`, as its
//! `Competition#set_wcif!`, `CompetitionVenue`, `VenueRoom` and
//! `ScheduleActivity` do it:
//!
//! - The JSON schema is checked first, against the whole body.
//! - The schedule's `startDate` and `numberOfDays` must be the competition's.
//! - Every activity is validated as it is saved: venue by venue, room by
//!   room, a parent before its children. The first one that fails stops the
//!   PATCH and nothing of it is saved.
//! - An activity is found again by its id within the same room and, for a
//!   group, within the same parent. One left out, or moved to another room
//!   or parent, is deleted with its assignments, and in its new place it is
//!   a new activity without any. `persons` are saved after the schedule, so
//!   the same request can give it assignments again.
//!
//! `PUT .../wcif/check` validates the JSON schema only, so of all this it
//! does just the first step.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Duration, NaiveDate, Utc};
use serde_json::Value;

use crate::generator::events;

/// Why the WCA refuses a PATCH.
#[derive(Debug, PartialEq)]
pub enum Refusal {
    /// The body breaks the WCIF JSON schema (`JSON::Schema::ValidationError`).
    Schema(String),
    /// A record failed its validations (`ActiveRecord::RecordInvalid`).
    Invalid(String),
    /// `WcaExceptions::BadApiParameter`.
    BadParameter(String),
}

/// `ScheduleActivity::VALID_OTHER_ACTIVITY_CODE`.
const OTHER_ACTIVITY_CODES: [&str; 12] = [
    "registration",
    "checkin",
    "multi",
    "breakfast",
    "lunch",
    "dinner",
    "awards",
    "unofficial",
    "misc",
    "tutorial",
    "setup",
    "teardown",
];

/// `Event::OFFICIAL_IDS`: the generator's events and FTO.
fn is_official_event(id: &str) -> bool {
    events::find(id).is_some() || id == "fto"
}

/// `Format#expected_solve_count`.
fn expected_solve_count(format: &str) -> u32 {
    match format {
        "1" => 1,
        "2" => 2,
        "3" | "m" => 3,
        "5" | "a" => 5,
        _ => 0,
    }
}

/// `ScheduleActivity.parse_activity_code`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Code<'a> {
    event_id: &'a str,
    round_number: Option<u32>,
    attempt_number: Option<u32>,
}

/// Like Ruby's `to_i`: the leading digits, or 0.
fn leading_number(text: &str) -> u32 {
    let digits: String = text.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().unwrap_or(0)
}

fn parse_code(code: &str) -> Code<'_> {
    let mut parts = code.split('-');
    let mut parsed = Code {
        event_id: parts.next().unwrap_or_default(),
        ..Code::default()
    };
    for part in parts {
        let (first, rest) = part.split_at(part.chars().next().map_or(0, char::len_utf8));
        match first {
            "a" => parsed.attempt_number = Some(leading_number(rest)),
            "r" => parsed.round_number = Some(leading_number(rest)),
            _ => {}
        }
    }
    parsed
}

#[derive(Clone, Copy)]
struct Round<'a> {
    event_id: &'a str,
    number: u32,
    format: &'a str,
}

/// What a child activity is checked against.
struct Parent<'a> {
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    base: &'a str,
    round: Option<Round<'a>>,
}

struct Competition<'a> {
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    rounds: Vec<Round<'a>>,
}

impl Competition<'_> {
    /// `ScheduleActivity#find_matched_round`.
    fn round(&self, code: &Code) -> Option<Round<'_>> {
        self.rounds
            .iter()
            .find(|round| {
                round.event_id == code.event_id && Some(round.number) == code.round_number
            })
            .copied()
    }
}

/// `Competition#start_time` and `#end_time`: from midnight at UTC+14 on the
/// first day to midnight at UTC−12 after the last one, so any venue's whole
/// days fit.
fn competition_window(
    start_date: NaiveDate,
    number_of_days: i64,
) -> (DateTime<Utc>, DateTime<Utc>) {
    let midnight = |date: NaiveDate| {
        date.and_hms_opt(0, 0, 0)
            .expect("midnight exists")
            .and_utc()
    };
    (
        midnight(start_date) - Duration::hours(14),
        midnight(start_date + Duration::days(number_of_days)) + Duration::hours(12),
    )
}

fn timestamp(value: &Value) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value.as_str()?)
        .ok()
        .map(|time| time.with_timezone(&Utc))
}

/// The schema's required properties of venues, rooms and activities, and the
/// types this server reads. The message is worded like the WCA's JSON
/// schema errors.
pub fn check_shape(schedule: &Value) -> Result<(), Refusal> {
    let missing = |pointer: &str, property: &str| {
        Refusal::Schema(format!(
            "The property '{}' did not contain a required property of '{}'",
            pointer, property
        ))
    };
    let wrong_type = |pointer: &str, property: &str, expected: &str| {
        Refusal::Schema(format!(
            "The property '{}/{}' did not match the following type: {}",
            pointer, property, expected
        ))
    };
    fn activities(
        list: &Value,
        pointer: &str,
        missing: &dyn Fn(&str, &str) -> Refusal,
        wrong_type: &dyn Fn(&str, &str, &str) -> Refusal,
    ) -> Result<(), Refusal> {
        for (index, activity) in list.as_array().into_iter().flatten().enumerate() {
            let pointer = format!("{}/{}", pointer, index);
            for (property, kind) in [
                ("id", "integer"),
                ("name", "string"),
                ("activityCode", "string"),
                ("startTime", "string"),
                ("endTime", "string"),
                ("childActivities", "array"),
            ] {
                let value = activity
                    .get(property)
                    .ok_or_else(|| missing(&pointer, property))?;
                let fits = match kind {
                    "integer" => value.is_i64(),
                    "string" => value.is_string(),
                    _ => value.is_array(),
                };
                if !fits {
                    return Err(wrong_type(&pointer, property, kind));
                }
            }
            activities(
                &activity["childActivities"],
                &format!("{}/childActivities", pointer),
                missing,
                wrong_type,
            )?;
        }
        Ok(())
    }

    for (venue_index, venue) in schedule["venues"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        let pointer = format!("#/schedule/venues/{}", venue_index);
        for property in ["id", "rooms"] {
            venue
                .get(property)
                .ok_or_else(|| missing(&pointer, property))?;
        }
        if !venue["rooms"].is_array() {
            return Err(wrong_type(&pointer, "rooms", "array"));
        }
        for (room_index, room) in venue["rooms"].as_array().into_iter().flatten().enumerate() {
            let pointer = format!("{}/rooms/{}", pointer, room_index);
            for property in ["id", "activities"] {
                room.get(property)
                    .ok_or_else(|| missing(&pointer, property))?;
            }
            if !room["activities"].is_array() {
                return Err(wrong_type(&pointer, "activities", "array"));
            }
            activities(
                &room["activities"],
                &format!("{}/activities", pointer),
                &missing,
                &wrong_type,
            )?;
        }
    }
    Ok(())
}

/// What saving `schedule` would refuse, as the WCA's `set_wcif_schedule!`
/// and `ScheduleActivity`'s validations would. `competition` is the
/// competition's schedule as it stands, for its dates; `events` are the
/// events the activities belong to, the ones in the same PATCH if it has
/// them, since the WCA saves events first. Run `check_shape` before.
pub fn check(schedule: &Value, events: &Value, competition: &Value) -> Result<(), Refusal> {
    if schedule["startDate"] != competition["startDate"] {
        return Err(Refusal::BadParameter(
            "Wrong start date for competition".to_string(),
        ));
    }
    if schedule["numberOfDays"] != competition["numberOfDays"] {
        return Err(Refusal::BadParameter(
            "Wrong number of days for competition".to_string(),
        ));
    }
    let start_date = competition["startDate"]
        .as_str()
        .and_then(|date| NaiveDate::parse_from_str(date, "%Y-%m-%d").ok());
    let number_of_days = competition["numberOfDays"].as_i64();
    let (Some(start_date), Some(number_of_days)) = (start_date, number_of_days) else {
        // A snapshot without dates: nothing to compare the times with.
        return Ok(());
    };
    let (start, end) = competition_window(start_date, number_of_days);
    let rounds = events
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|event| Some((event["id"].as_str()?, event["rounds"].as_array()?)))
        .flat_map(|(event_id, rounds)| {
            rounds.iter().filter_map(move |round| {
                Some(Round {
                    event_id,
                    number: parse_code(round["id"].as_str()?).round_number?,
                    format: round["format"].as_str().unwrap_or_default(),
                })
            })
        })
        .collect();
    let competition = Competition { start, end, rounds };

    for venue in schedule["venues"].as_array().into_iter().flatten() {
        for room in venue["rooms"].as_array().into_iter().flatten() {
            let mut ids = HashSet::new();
            for activity in room["activities"].as_array().into_iter().flatten() {
                check_activity(activity, None, &competition, &mut ids)?;
            }
        }
    }
    Ok(())
}

/// `ScheduleActivity`'s validations, in the order the model declares them,
/// for one activity and then each of its children.
fn check_activity(
    activity: &Value,
    parent: Option<&Parent>,
    competition: &Competition,
    ids_in_room: &mut HashSet<i64>,
) -> Result<(), Refusal> {
    let code_text = activity["activityCode"].as_str().unwrap_or_default();
    let code = parse_code(code_text);
    // `parent_activity&.round || find_matched_round`
    let round = parent
        .and_then(|parent| parent.round)
        .or_else(|| competition.round(&code));
    let start = timestamp(&activity["startTime"]);
    let end = timestamp(&activity["endTime"]);

    let mut errors: Vec<&str> = Vec::new();
    if activity["name"]
        .as_str()
        .unwrap_or_default()
        .trim()
        .is_empty()
    {
        errors.push("Name can't be blank");
    }
    // Unique within its room, groups included.
    if let Some(id) = activity["id"].as_i64() {
        if !ids_in_room.insert(id) {
            errors.push("Wcif has already been taken");
        }
    }
    if start.is_none() {
        errors.push("Start time can't be blank");
    }
    if end.is_none() {
        errors.push("End time can't be blank");
    }
    if code_text.trim().is_empty() {
        errors.push("Activity code can't be blank");
    }
    if code.event_id != "other" && round.is_none() {
        errors.push("Round can't be blank");
    }
    if let (Some(start), Some(end)) = (start, end) {
        if start < competition.start {
            errors.push("Start time should be after competition's start_time");
        }
        if end > competition.end {
            errors.push("End time should be before competition's end_time");
        }
        if let Some(parent) = parent {
            if start < parent.start {
                errors.push("Start time should be after parent's start_time");
            }
            if end > parent.end {
                errors.push("End time should be before parent's end_time");
            }
        }
        if start > end {
            errors.push("End time should be after start_time");
        }
    }
    // `valid_activity_code` returns early when anything above failed.
    if errors.is_empty() {
        if !(is_official_event(code.event_id) || code.event_id == "other") {
            errors.push("Activity code should be a valid activity code");
        }
        if code.event_id == "other"
            && !OTHER_ACTIVITY_CODES.contains(&code_text.split('-').nth(1).unwrap_or_default())
        {
            errors.push("Activity code is an invalid 'other' activity code");
        }
        if parent.is_some_and(|parent| parent.base != code.event_id) {
            errors.push("Activity code should share its base activity id with parent");
        }
    }
    if let Some(round) = round {
        if code.event_id != round.event_id {
            errors.push("Activity code event should match the selected round");
        }
        if code
            .round_number
            .is_some_and(|number| number != round.number)
        {
            errors.push("Activity code round number should match the selected round");
        }
        if code
            .attempt_number
            .is_some_and(|attempt| attempt > expected_solve_count(round.format))
        {
            errors.push(
                "Activity code attempt number should not be larger than the number of expected attempts",
            );
        }
    }
    if !errors.is_empty() {
        return Err(Refusal::Invalid(format!(
            "Validation failed: {}",
            errors.join(", ")
        )));
    }

    let (Some(start), Some(end)) = (start, end) else {
        unreachable!("a missing time is an error above");
    };
    let this = Parent {
        start,
        end,
        base: code.event_id,
        round,
    };
    for child in activity["childActivities"].as_array().into_iter().flatten() {
        check_activity(child, Some(&this), competition, ids_in_room)?;
    }
    Ok(())
}

/// Each activity by where the WCA finds it again: venue id, room id, then
/// the ids from the top-level activity down.
fn activity_places(schedule: &Value) -> HashMap<Vec<i64>, i64> {
    fn walk(activities: &Value, place: &[i64], into: &mut HashMap<Vec<i64>, i64>) {
        for activity in activities.as_array().into_iter().flatten() {
            let Some(id) = activity["id"].as_i64() else {
                continue;
            };
            let mut here = place.to_vec();
            here.push(id);
            walk(&activity["childActivities"], &here, into);
            into.insert(here, id);
        }
    }
    let mut places = HashMap::new();
    for venue in schedule["venues"].as_array().into_iter().flatten() {
        for room in venue["rooms"].as_array().into_iter().flatten() {
            if let (Some(venue_id), Some(room_id)) = (venue["id"].as_i64(), room["id"].as_i64()) {
                walk(&room["activities"], &[venue_id, room_id], &mut places);
            }
        }
    }
    places
}

/// Ids of the activities the WCA deletes, with their assignments, when
/// `new` replaces `old`: those left out, and those now in another room or
/// under another parent. An id can be in the result and in `new` too, as an
/// activity the WCA creates anew.
pub fn replaced_activity_ids(old: &Value, new: &Value) -> HashSet<i64> {
    let kept = activity_places(new);
    activity_places(old)
        .into_iter()
        .filter(|(place, _)| !kept.contains_key(place))
        .map(|(_, id)| id)
        .collect()
}

#[cfg(test)]
#[path = "wcif_schedule_tests.rs"]
mod tests;
