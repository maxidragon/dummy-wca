//! The `/api/v1` endpoints, through the real router.

use std::sync::Arc;

use axum::{
    body::Body,
    http::{Method, Request, StatusCode},
    Router,
};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

use crate::generator::GeneratorConfig;
use crate::route::create_router;
use crate::state::{AppState, Settings};

pub const ID: &str = "DummyCubingOpen2030";
pub const DELEGATE: &str = "token-2012VAQR01";
pub const ORGANIZER: &str = "token-2015YQVI01";
pub const OUTSIDER: &str = "token-2017KEXW01";
pub const OUTSIDER_USER_ID: u64 = 9_000_003;

/// Far in the future, so competitors may still edit their registrations.
pub fn config(extra: &'static [(&'static str, &'static str)]) -> GeneratorConfig {
    GeneratorConfig::from_vars(|key| {
        if key == "GENERATED_START_DATE" {
            return Some("2030-06-01".to_string());
        }
        extra
            .iter()
            .find(|(name, _)| *name == key)
            .map(|(_, value)| value.to_string())
    })
    .unwrap()
}

pub fn app_with(config: GeneratorConfig, rate_limit: &str) -> Router {
    let rate_limit = rate_limit.to_string();
    let settings =
        Settings::from_vars(|key| (key == "API_RATE_LIMIT_PER_MINUTE").then(|| rate_limit.clone()))
            .unwrap();
    create_router(Arc::new(AppState::new(config).with_settings(settings)))
}

pub fn app() -> Router {
    app_with(config(&[]), "0")
}

pub async fn call(
    app: &Router,
    method: Method,
    uri: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut request = Request::builder().method(method).uri(uri);
    if let Some(token) = token {
        request = request.header("Authorization", format!("Bearer {}", token));
    }
    let request = match body {
        Some(body) => request
            .header("Content-Type", "application/json")
            .body(Body::from(body.to_string())),
        None => request.body(Body::empty()),
    }
    .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into()));
    (status, value)
}

/// A competitor with a WCA ID, and their registration as the WCIF shows it.
async fn competitor(app: &Router) -> (String, Value) {
    let uri = format!("/api/v0/competitions/{}/wcif/version/2", ID);
    let (_, wcif) = call(app, Method::GET, &uri, Some(DELEGATE), None).await;
    let person = wcif["persons"]
        .as_array()
        .unwrap()
        .iter()
        .find(|person| {
            person["wcaId"].is_string()
                && person["roles"].as_array().unwrap().is_empty()
                && person["registration"]["status"] == "accepted"
        })
        .unwrap()
        .clone();
    (
        format!("token-{}", person["wcaId"].as_str().unwrap()),
        person["registration"].clone(),
    )
}

async fn registration_events(app: &Router, registration_id: i64) -> Value {
    let uri = format!("/api/v0/competitions/{}/wcif/version/2", ID);
    let (_, wcif) = call(app, Method::GET, &uri, Some(DELEGATE), None).await;
    wcif["persons"]
        .as_array()
        .unwrap()
        .iter()
        .find(|person| person["registration"]["wcaRegistrationId"] == registration_id)
        .unwrap()["registration"]["eventIds"]
        .clone()
}

#[tokio::test]
async fn managers_replace_a_registrations_events() {
    let app = app();
    let (_, registration) = competitor(&app).await;
    let id = registration["wcaRegistrationId"].as_i64().unwrap();
    let uri = format!("/api/v1/registrations/{}", id);
    let body = json!({ "competing": { "event_ids": ["333", "pyram"] } });

    let (status, updated) = call(&app, Method::PATCH, &uri, Some(DELEGATE), Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{}", updated);
    assert_eq!(updated["status"], "ok");
    assert_eq!(updated["registration"]["id"], id);
    assert_eq!(
        updated["registration"]["competing"]["event_ids"],
        json!(["333", "pyram"])
    );
    assert_eq!(registration_events(&app, id).await, json!(["333", "pyram"]));

    let reset = format!("/dummy/reset?id={}", ID);
    call(&app, Method::POST, &reset, None, None).await;
    assert_eq!(
        registration_events(&app, id).await,
        registration["eventIds"]
    );
}

#[tokio::test]
async fn registration_updates_check_who_and_what() {
    let app = app();
    let (competitor_token, registration) = competitor(&app).await;
    let id = registration["wcaRegistrationId"].as_i64().unwrap();
    let uri = format!("/api/v1/registrations/{}", id);
    let events = json!({ "competing": { "event_ids": ["333"] } });
    let patch = |token: Option<String>, body: Value| {
        let app = app.clone();
        let uri = uri.clone();
        async move { call(&app, Method::PATCH, &uri, token.as_deref(), Some(body)).await }
    };

    let (status, body) = patch(None, events.clone()).await;
    assert_eq!(
        (status, &body["error"]),
        (StatusCode::UNAUTHORIZED, &json!("Please log in"))
    );

    let (status, body) = patch(Some(OUTSIDER.to_string()), events.clone()).await;
    assert_eq!(
        (status, &body["error"]),
        (StatusCode::UNAUTHORIZED, &json!(-2003))
    );

    // A competitor may change their own events before the competition starts.
    let (status, _) = patch(Some(competitor_token), events.clone()).await;
    assert_eq!(status, StatusCode::OK);

    // A token without manage_registrations may not, even a manager's.
    let scoped = crate::auth::access_token("2012VAQR01", &["public"], i64::MAX);
    let (status, body) = patch(Some(scoped), events.clone()).await;
    assert_eq!(
        (status, &body["error"]),
        (StatusCode::FORBIDDEN, &json!(-2003))
    );

    let (status, body) = patch(
        Some(DELEGATE.to_string()),
        json!({ "competing": { "event_ids": ["333", "777"] } }),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body, json!({ "error": -4004, "data": ["777"] }));

    let (status, body) = patch(Some(DELEGATE.to_string()), json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], "You need to supply at least one lane");

    let (status, body) = call(
        &app,
        Method::PATCH,
        "/api/v1/registrations/1",
        Some(DELEGATE),
        Some(events),
    )
    .await;
    assert_eq!(
        (status, &body["error"]),
        (StatusCode::NOT_FOUND, &json!(-3000))
    );
}

#[tokio::test]
async fn managers_are_held_to_the_events_limit() {
    let app = app_with(
        config(&[("GENERATED_EVENTS_PER_REGISTRATION_LIMIT", "2")]),
        "0",
    );
    let (_, registration) = competitor(&app).await;
    let uri = format!(
        "/api/v1/registrations/{}",
        registration["wcaRegistrationId"]
    );
    let three = json!({ "competing": { "event_ids": ["333", "222", "pyram"] } });
    let (status, body) = call(&app, Method::PATCH, &uri, Some(DELEGATE), Some(three)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["error"], -4004);
    assert_eq!(body["data"]["count"], 2);
}

#[tokio::test]
async fn managers_add_and_remove_scoretakers() {
    let app = app();
    let uri = format!("/api/v1/competitions/{}/scoretakers", ID);
    let one = format!("{}/{}", uri, OUTSIDER_USER_ID);

    assert_eq!(
        call(&app, Method::GET, &uri, None, None).await.0,
        StatusCode::UNAUTHORIZED
    );
    let (status, list) = call(&app, Method::GET, &uri, Some(OUTSIDER), None).await;
    assert_eq!((status, list), (StatusCode::OK, json!([])));

    let add = json!({ "user_id": OUTSIDER_USER_ID });
    let (status, body) = call(&app, Method::POST, &uri, Some(OUTSIDER), Some(add.clone())).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["error"], "Organizer privileges required");

    let (status, added) = call(&app, Method::POST, &uri, Some(ORGANIZER), Some(add.clone())).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        added,
        json!({ "user_id": OUTSIDER_USER_ID, "name": "Otis Kexwold" })
    );
    call(&app, Method::POST, &uri, Some(ORGANIZER), Some(add)).await;
    let (_, list) = call(&app, Method::GET, &uri, Some(OUTSIDER), None).await;
    assert_eq!(list, json!([added]), "added once");

    let (status, body) = call(
        &app,
        Method::POST,
        &uri,
        Some(DELEGATE),
        Some(json!({ "user_id": 1 })),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{}", body);

    assert_eq!(
        call(&app, Method::DELETE, &one, Some(OUTSIDER), None)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    let (status, removed) = call(&app, Method::DELETE, &one, Some(DELEGATE), None).await;
    assert_eq!((status, removed), (StatusCode::OK, added));
    let (_, removed) = call(&app, Method::DELETE, &one, Some(DELEGATE), None).await;
    assert_eq!(removed, Value::Null);

    let unknown = "/api/v1/competitions/NoSuchCompetition2030/scoretakers";
    assert_eq!(
        call(&app, Method::GET, unknown, Some(DELEGATE), None)
            .await
            .0,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn v1_requests_are_rate_limited_per_controller() {
    let app = app_with(config(&[]), "3");
    let uri = format!("/api/v1/competitions/{}/scoretakers", ID);
    for _ in 0..3 {
        let (status, _) = call(&app, Method::GET, &uri, Some(DELEGATE), None).await;
        assert_eq!(status, StatusCode::OK);
    }
    let (status, body) = call(&app, Method::GET, &uri, Some(DELEGATE), None).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(body, json!(""));

    // Other controllers and the v0 API count separately.
    let (status, _) = call(
        &app,
        Method::PATCH,
        "/api/v1/registrations/1",
        Some(DELEGATE),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(&app, Method::GET, "/api/v0/me", Some(DELEGATE), None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(&app, Method::GET, "/api/v1/persons/2013KOSK01", None, None).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn created_competitions_get_their_own_registration_ids() {
    let app = app();
    let request = Request::builder()
        .method(Method::POST)
        .uri("/dummy/competitions")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from(
            "name=Dummy+Cubing+Open&start_date=2031-06-01&event_333=1",
        ))
        .unwrap();
    assert_eq!(
        app.clone().oneshot(request).await.unwrap().status(),
        StatusCode::SEE_OTHER
    );
    let ids = |wcif: &Value| -> Vec<i64> {
        wcif["persons"]
            .as_array()
            .unwrap()
            .iter()
            .map(|person| {
                person["registration"]["wcaRegistrationId"]
                    .as_i64()
                    .unwrap()
            })
            .collect()
    };
    let uri = |id: &str| format!("/api/v0/competitions/{}/wcif/public", id);
    let (_, first) = call(&app, Method::GET, &uri(ID), None, None).await;
    let (_, second) = call(&app, Method::GET, &uri("DummyCubingOpen2031"), None, None).await;
    let first = ids(&first);
    assert!(ids(&second).iter().all(|id| !first.contains(id)));
}

async fn v1_person(app: &Router, wca_id: &str) -> (StatusCode, Value) {
    let uri = format!("/api/v1/persons/{}", wca_id);
    call(app, Method::GET, &uri, None, None).await
}

#[tokio::test]
async fn a_person_is_public_and_shaped_like_the_wcas_v1() {
    let (status, person) = v1_person(&app(), "2013KOSK01").await;
    assert_eq!(status, StatusCode::OK);
    let mut keys: Vec<&str> = person
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "avatar",
            "championship_podium_results",
            "competition_count",
            "completed_solves_count",
            "country_iso2",
            "delegate_status",
            "event_ids_with_results",
            "gender",
            "medals",
            "name",
            "previous_persons",
            "ranks_by_event",
            "records",
            "teams",
            "url",
            "wca_id",
        ]
    );
    assert_eq!(person["wca_id"], "2013KOSK01");
    assert_eq!(
        person["teams"],
        json!([{ "friendly_id": "wst", "status": "senior_member" }])
    );
    let mut avatar: Vec<&String> = person["avatar"].as_object().unwrap().keys().collect();
    avatar.sort_unstable();
    assert_eq!(avatar, ["is_default", "thumb_url", "url"]);
    assert_eq!(
        person["ranks_by_event"]["333"]["single"]
            .as_object()
            .unwrap()
            .len(),
        4
    );
    assert_eq!(
        person["championship_podium_results"],
        json!({ "world": [], "continental": [], "greater_china": [], "national": [] })
    );
    assert_eq!(person["previous_persons"], json!([]));
}

#[tokio::test]
async fn a_persons_events_follow_the_wca_order_and_ranks_only_official_ones() {
    let (_, person) = v1_person(&app(), "2013ROGA02").await;
    let events = person["event_ids_with_results"].as_array().unwrap();
    assert_eq!(events.first().unwrap(), "333");
    assert_eq!(events[1], "222");
    assert_eq!(events.last().unwrap(), "333ft", "retired events come last");
    assert!(person["ranks_by_event"]["333"].is_object());
    assert!(person["ranks_by_event"].get("333ft").is_none());
    assert_eq!(person["delegate_status"], "regional_delegate");
}

#[tokio::test]
async fn generated_people_have_a_person_page_too() {
    let app = app();
    let (status, person) = v1_person(&app, "2012vaqr01").await;
    assert_eq!(status, StatusCode::OK, "WCA IDs match regardless of case");
    assert_eq!(person["wca_id"], "2012VAQR01");
    assert_eq!(person["delegate_status"], "delegate");
    assert_eq!(person["avatar"]["is_default"], true);
    let ranks = person["ranks_by_event"].as_object().unwrap();
    assert!(!ranks.is_empty(), "generated people have ranks");
    assert!(ranks
        .values()
        .all(|ranks| ranks["single"]["world_rank"].is_u64()));
    let events = person["event_ids_with_results"].as_array().unwrap();
    assert_eq!(events.len(), ranks.len());

    let (_, admin) = v1_person(&app, "2011ULQA01").await;
    assert_eq!(
        admin["teams"],
        json!([{ "friendly_id": "wst", "status": "member" }])
    );
}

#[tokio::test]
async fn an_unknown_person_gives_the_wcas_404() {
    let (status, body) = v1_person(&app(), "1000AAAA01").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        body,
        json!({
            "error": "Couldn't find Person with [WHERE `persons`.`sub_id` = ? AND `persons`.`wca_id` = ?]",
            "data": { "model": "Person", "id": null },
        })
    );
}

async fn v1_competition(app: &Router, id: &str, token: Option<&str>) -> (StatusCode, Value) {
    let uri = format!("/api/v1/competitions/{}", id);
    call(app, Method::GET, &uri, token, None).await
}

#[tokio::test]
async fn competition_info_is_public_and_shaped_like_the_wcas_v1() {
    let (status, info) = v1_competition(&app(), ID, None).await;
    assert_eq!(status, StatusCode::OK);
    let mut keys: Vec<&str> = info
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "championship_types",
            "competition_series_ids",
            "competitors_with_results_count",
            "contact",
            "end_date",
            "events",
            "id",
            "information",
            "location",
            "name",
            "number_of_bookmarks",
            "organization_team",
            "registration_info",
            "scoretaking_software",
            "short_name",
            "start_date",
            "status",
            "tabs",
            "venues",
            "website",
        ]
    );
    assert_eq!(info["id"], ID);
    assert_eq!(info["status"], "announced");
    assert_eq!(
        info["competitors_with_results_count"],
        Value::Null,
        "results aren't posted"
    );
    assert_eq!(info["contact"], Value::Null);
    assert_eq!(info["events"]["main_event_id"], "333");
    assert_eq!(info["venues"][0]["wcif_id"], 1);
    assert!(info["venues"][0]["timezone_id"].is_string());
    assert_eq!(info["location"]["city"], "Dummy City");

    let registration = &info["registration_info"];
    assert_eq!(registration["fees"]["currency_code"], "PLN");
    assert_eq!(registration["competitor_can_cancel"], "not_accepted");
    assert_eq!(registration["guest_entry_status"], "unclear");
    let limit = registration["competitor_limit"].as_i64().unwrap();
    let spots_left = registration["spots_left"].as_i64().unwrap();
    assert!(
        spots_left >= 0 && spots_left < limit,
        "accepted competitors take spots"
    );

    let team: Vec<(u64, &Value)> = info["organization_team"]
        .as_array()
        .unwrap()
        .iter()
        .map(|member| (member["id"].as_u64().unwrap(), &member["roles"]))
        .collect();
    assert!(team.contains(&(9_000_001, &json!(["delegate", "lead_delegate"]))));
    assert!(team.contains(&(9_000_002, &json!(["organizer", "lead_organizer"]))));
    let names: Vec<&str> = info["organization_team"]
        .as_array()
        .unwrap()
        .iter()
        .map(|member| member["name"].as_str().unwrap())
        .collect();
    assert!(names.is_sorted(), "ordered by name");
}

#[tokio::test]
async fn snapshot_competitions_have_v1_info_too() {
    let (status, info) = v1_competition(&app(), "SLSFinal2024", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(info["status"], "results_pending");
    assert_eq!(info["competitors_with_results_count"], Value::Null);
    assert_eq!(info["scoretaking_software"], "external");
    assert_eq!(info["registration_info"]["guest_entry_status"], "free");
    assert_eq!(info["number_of_bookmarks"], 12);
    assert_eq!(info["venues"][0]["timezone_id"], "Europe/Warsaw");
    assert_eq!(info["registration_info"]["refund_policy"]["percent"], 95);
    let team = info["organization_team"].as_array().unwrap();
    assert!(!team.is_empty());
    assert!(
        team.iter().all(|member| !member["roles"]
            .as_array()
            .unwrap()
            .contains(&json!("lead_organizer"))),
        "snapshots don't record a lead organizer"
    );
}

#[tokio::test]
async fn an_unknown_competition_gives_the_wcas_404() {
    let (status, body) = v1_competition(&app(), "NoSuchCompetition2030", Some(DELEGATE)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        body,
        json!({
            "error": "Competition with id NoSuchCompetition2030 not found",
            "data": { "model": "Competition", "id": "NoSuchCompetition2030" },
        })
    );
}
