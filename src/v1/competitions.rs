//! `GET /api/v1/competitions/:id`: a competition's general information, as
//! the WCA's `Api::V1::CompetitionsController#show`
//! (`Competition#to_v1_info_json`) gives it.
//!
//! It is built from what `/api/v0/competitions/:id` and the WCIF know, for
//! generated competitions and snapshots alike. dummy-wca has no tabs,
//! championships or waiting lists, so those parts are empty.

use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::IntoResponse,
    Json,
};
use std::collections::HashSet;

use chrono::{NaiveDate, Utc};
use serde_json::{json, Value};

use super::{ApiError, ApiResult, Token};
use crate::auth;
use crate::generator::wcif::{self, Version};
use crate::handler::can_manage_snapshot;
use crate::state::SharedState;
use crate::utils::read_json_file;

/// The scope a token needs to see an unannounced competition it manages.
const MANAGE_COMPETITIONS_SCOPE: &str = "manage_competitions";

/// The WCA's column defaults, for snapshots recorded before these existed.
const DEFAULT_SCORETAKING_SOFTWARE: &str = "external";
const DEFAULT_COMPETITOR_CAN_CANCEL: &str = "not_accepted";
const DEFAULT_GUEST_ENTRY_STATUS: &str = "unclear";

/// Delegate statuses a competition page tells apart; the rest act as full
/// Delegates at a competition.
const DISTINCT_DELEGATE_STATUSES: [&str; 2] = ["trainee_delegate", "junior_delegate"];

/// Public for announced competitions. Unannounced ones answer like unknown
/// ones, unless the caller manages them with a `manage_competitions` token.
pub async fn show(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    token: Token,
) -> ApiResult {
    let not_found = || {
        ApiError::with_data(
            StatusCode::NOT_FOUND,
            format!("Competition with id {} not found", id),
            json!({ "model": "Competition", "id": id }),
        )
    };
    let (source, generated) = match state.generated(&id) {
        Some(competition) => {
            let mut wcif = wcif::wcif(&competition, Version::V1);
            state.apply_patches(&id, &mut wcif);
            let source = Source {
                info: wcif::competition_info(&competition),
                wcif,
                lead_delegate_id: first_with_role(&competition, "delegate"),
                lead_organizer_id: first_with_role(&competition, "organizer"),
            };
            (source, Some(competition))
        }
        None => {
            let read = |file: &str| read_json_file(&format!("data/competitions/{}/{}", id, file));
            let (Ok(info), Ok(mut wcif)) = (read("competition.json"), read("wcif.json")) else {
                return Err(not_found());
            };
            state.apply_patches(&id, &mut wcif);
            let source = Source {
                info,
                wcif,
                lead_delegate_id: None,
                lead_organizer_id: None,
            };
            (source, None)
        }
    };

    let today = Utc::now().date_naive();
    let status = status(&source.info, today);
    if !is_announced(status) {
        let manages = token
            .as_ref()
            .and_then(|token| auth::caller(token.token()))
            .filter(|caller| caller.has_scope(MANAGE_COMPETITIONS_SCOPE))
            .is_some_and(|caller| match &generated {
                Some(competition) => super::can_manage(&state, competition, caller.wca_id),
                None => can_manage_snapshot(&id, caller.wca_id).unwrap_or(false),
            });
        if !manages {
            return Err(not_found());
        }
    }
    Ok(Json(v1_info(&source, status)).into_response())
}

/// What the v1 info is built from.
struct Source {
    /// `GET /api/v0/competitions/:id`.
    info: Value,
    /// The private WCIF, with patches applied.
    wcif: Value,
    /// The WCA's `lead_delegate_id`. Snapshots don't record it.
    lead_delegate_id: Option<u64>,
    /// The WCA's `lead_organizer_id`. Snapshots don't record it.
    lead_organizer_id: Option<u64>,
}

/// The generated competition's first person with `role`. The first delegate is
/// its lead delegate, and the first organizer its lead organizer.
fn first_with_role(competition: &crate::generator::Competition, role: &str) -> Option<u64> {
    competition
        .persons
        .iter()
        .find(|person| person.roles.contains(&role))
        .map(|person| person.wca_user_id)
}

/// `Competition#status`. dummy-wca can't tell `confirmed` from `unconfirmed`,
/// or a WCAT-hidden competition from an announced one, and has no posted
/// results unless a snapshot recorded `results_posted_at`.
fn status(info: &Value, today: NaiveDate) -> &'static str {
    let set = |key: &str| !info[key].is_null();
    let over = info["end_date"]
        .as_str()
        .and_then(|date| NaiveDate::parse_from_str(date, "%Y-%m-%d").ok())
        .is_some_and(|end| end < today);
    if set("cancelled_at") {
        "cancelled"
    } else if set("results_posted_at") {
        "results_posted"
    } else if !set("announced_at") {
        "unconfirmed"
    } else if over {
        "results_pending"
    } else {
        "announced"
    }
}

fn is_announced(status: &str) -> bool {
    !matches!(status, "unconfirmed" | "confirmed")
}

/// `Competition#to_v1_info_json`.
fn v1_info(source: &Source, status: &str) -> Value {
    let info = &source.info;
    let or = |key: &str, default: Value| match &info[key] {
        Value::Null => default,
        value => value.clone(),
    };
    json!({
        "id": info["id"],
        "name": info["name"],
        "short_name": info["short_name"],
        "status": status,
        "information": info["information"],
        "website": info["website"],
        "contact": info["contact"].as_str().filter(|contact| !contact.is_empty()),
        "start_date": info["start_date"],
        "end_date": info["end_date"],
        "scoretaking_software": or("scoretaking_software", json!(DEFAULT_SCORETAKING_SOFTWARE)),
        "number_of_bookmarks": or("number_of_bookmarks", json!(0)),
        "competitors_with_results_count": competitors_with_results_count(&source.wcif, status),
        "competition_series_ids": or("competition_series_ids", json!([])),
        "championship_types": [],
        "tabs": [],
        "events": {
            "event_ids": info["event_ids"],
            "main_event_id": info["main_event_id"],
        },
        "venues": venues(&source.wcif),
        "location": {
            "name": info["venue"],
            "address": info["venue_address"],
            "details": info["venue_details"],
            "city": info["city"],
            "country_iso2": info["country_iso2"],
            "latitude_degrees": info["latitude_degrees"],
            "longitude_degrees": info["longitude_degrees"],
        },
        "registration_info": {
            "opens_at": info["registration_open"],
            "closes_at": info["registration_close"],
            "competitor_limit": info["competitor_limit"],
            "spots_left": info["competitor_limit"]
                .as_i64()
                .map(|limit| limit - accepted_competitors(&source.wcif)),
            "waiting_list_count": 0,
            "on_the_spot_registration": info["on_the_spot_registration"],
            "extra_requirements": info["extra_registration_requirements"],
            "external_registration_page": info["external_registration_page"],
            "event_change_deadline": info["event_change_deadline_date"],
            "waiting_list_deadline": info["waiting_list_deadline_date"],
            "guest_entry_status": or("guest_entry_status", json!(DEFAULT_GUEST_ENTRY_STATUS)),
            "competitor_can_cancel": or("competitor_can_cancel", json!(DEFAULT_COMPETITOR_CAN_CANCEL)),
            "fees": {
                "currency_code": info["currency_code"],
                "base_entry_lowest_denomination": info["base_entry_fee_lowest_denomination"],
                "guests_entry_lowest_denomination": info["guests_entry_fee_lowest_denomination"],
                "on_the_spot_entry_lowest_denomination": info["on_the_spot_entry_fee_lowest_denomination"],
            },
            "refund_policy": {
                "percent": info["refund_policy_percent"],
                "limit_date": info["refund_policy_limit_date"],
            },
        },
        "organization_team": organization_team(info, source.lead_delegate_id, source.lead_organizer_id),
    })
}

/// `Competition#competitors_with_results_count`: the people with results,
/// once results are posted. dummy-wca has no results table, so it counts the
/// people with a result that has attempts in the WCIF's rounds.
fn competitors_with_results_count(wcif: &Value, status: &str) -> Option<usize> {
    if status != "results_posted" {
        return None;
    }
    let people: HashSet<u64> = wcif["events"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|event| event["rounds"].as_array().into_iter().flatten())
        .flat_map(|round| round["results"].as_array().into_iter().flatten())
        .filter(|result| result["best"].as_i64().is_some_and(|best| best != 0))
        .filter_map(|result| result["personId"].as_u64())
        .collect();
    Some(people.len())
}

/// The WCIF's venues, as `CompetitionVenue` serializes them.
fn venues(wcif: &Value) -> Vec<Value> {
    let degrees = |microdegrees: &Value| microdegrees.as_f64().map(|value| value / 1e6);
    wcif["schedule"]["venues"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|venue| {
            json!({
                "wcif_id": venue["id"],
                "name": venue["name"],
                "country_iso2": venue["countryIso2"],
                "timezone_id": venue["timezone"],
                "latitude_degrees": degrees(&venue["latitudeMicrodegrees"]),
                "longitude_degrees": degrees(&venue["longitudeMicrodegrees"]),
            })
        })
        .collect()
}

/// Accepted, competing registrations: what takes up a spot.
fn accepted_competitors(wcif: &Value) -> i64 {
    wcif["persons"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|person| {
            let registration = &person["registration"];
            registration["status"] == "accepted" && registration["isCompeting"] == true
        })
        .count() as i64
}

/// Delegates and organizers, each once, ordered by name, with every role
/// they hold at the competition.
fn organization_team(
    info: &Value,
    lead_delegate_id: Option<u64>,
    lead_organizer_id: Option<u64>,
) -> Vec<Value> {
    let users = |key: &str| info[key].as_array().cloned().unwrap_or_default();
    let (delegates, organizers) = (users("delegates"), users("organizers"));
    let has = |list: &[Value], user: &Value| list.iter().any(|other| other["id"] == user["id"]);

    let mut team: Vec<Value> = Vec::new();
    for user in delegates.iter().chain(&organizers) {
        if has(&team, user) {
            continue;
        }
        let mut roles: Vec<&str> = Vec::new();
        if has(&organizers, user) {
            roles.push("organizer");
            if user["id"].as_u64().is_some() && user["id"].as_u64() == lead_organizer_id {
                roles.push("lead_organizer");
            }
        }
        if has(&delegates, user) {
            let status = user["delegate_status"].as_str().unwrap_or_default();
            roles.push(
                DISTINCT_DELEGATE_STATUSES
                    .into_iter()
                    .find(|distinct| *distinct == status)
                    .unwrap_or("delegate"),
            );
            if user["id"].as_u64().is_some() && user["id"].as_u64() == lead_delegate_id {
                roles.push("lead_delegate");
            }
        }
        team.push(json!({
            "id": user["id"],
            "name": user["name"],
            "url": user["wca_id"].as_str().and(user["url"].as_str()),
            "avatar": user["avatar"],
            "roles": roles,
        }));
    }
    team.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    team
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(text: &str) -> NaiveDate {
        NaiveDate::parse_from_str(text, "%Y-%m-%d").unwrap()
    }

    #[test]
    fn status_follows_the_competitions_lifecycle() {
        let today = date("2030-06-10");
        let info = |extra: Value| {
            let mut info =
                json!({ "end_date": "2030-06-20", "announced_at": "2030-01-01T00:00:00.000Z" });
            info.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            info
        };
        assert_eq!(status(&info(json!({})), today), "announced");
        assert_eq!(
            status(&info(json!({ "end_date": "2030-06-01" })), today),
            "results_pending"
        );
        assert_eq!(
            status(&info(json!({ "results_posted_at": "2030-06-02" })), today),
            "results_posted"
        );
        assert_eq!(
            status(&info(json!({ "cancelled_at": "2030-02-01" })), today),
            "cancelled"
        );
        assert_eq!(
            status(&info(json!({ "announced_at": null })), today),
            "unconfirmed"
        );
    }

    #[test]
    fn competitors_with_results_are_counted_once_results_are_posted() {
        let result = |person: u64, best: i64| json!({ "personId": person, "best": best });
        let wcif = json!({ "events": [
            { "rounds": [
                { "results": [result(1, 900), result(2, -1), result(3, 0)] },
                { "results": [result(1, 850)] },
            ] },
            { "rounds": [{ "results": [result(4, -2), result(2, 1200)] }] },
        ] });
        assert_eq!(
            competitors_with_results_count(&wcif, "results_posted"),
            Some(3)
        );
        assert_eq!(
            competitors_with_results_count(&json!({}), "results_posted"),
            Some(0)
        );
        for status in ["announced", "results_pending", "cancelled"] {
            assert_eq!(competitors_with_results_count(&wcif, status), None);
        }
    }

    #[test]
    fn the_team_lists_everyone_once_with_all_their_roles() {
        let user = |id: u64, name: &str, status: Option<&str>| json!({ "id": id, "name": name, "wca_id": "2020TEST01", "url": "u", "avatar": {}, "delegate_status": status });
        let info = json!({
            "delegates": [user(2, "Bea", Some("delegate")), user(3, "Cyd", Some("trainee_delegate"))],
            "organizers": [user(2, "Bea", Some("delegate")), user(1, "Ada", None)],
        });
        let team = organization_team(&info, Some(2), Some(2));
        let roles: Vec<(&str, &Value)> = team
            .iter()
            .map(|member| (member["name"].as_str().unwrap(), &member["roles"]))
            .collect();
        assert_eq!(
            roles,
            [
                ("Ada", &json!(["organizer"])),
                (
                    "Bea",
                    &json!(["organizer", "lead_organizer", "delegate", "lead_delegate"])
                ),
                ("Cyd", &json!(["trainee_delegate"])),
            ]
        );
    }
}
