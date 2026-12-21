//! The live results endpoints, through the real router.

use std::sync::Arc;

use axum::{
    http::{Method, StatusCode},
    Router,
};
use serde_json::{json, Value};

use super::error_codes;
use super::model::{Attempt, LiveResult};
use super::{definition, recompute};
use crate::route::create_router;
use crate::state::{AppState, SharedState};
use crate::v1::tests::{call, config, DELEGATE, ID, OUTSIDER, OUTSIDER_USER_ID};

const ROUNDS: &str = "/api/v1/competitions/DummyCubingOpen2030/live/rounds";

fn setup() -> (SharedState, Router) {
    let state = Arc::new(AppState::new(config(&[
        ("GENERATED_COMPETITORS", "24"),
        ("GENERATED_EVENTS", "333:2"),
    ])));
    let app = create_router(state.clone());
    (state, app)
}

/// Gives everyone in the round a complete result, the first fastest.
fn finish_round(state: &SharedState, round_id: &str) {
    let competition = state.generated(ID).unwrap();
    let definition = definition(state, &competition);
    let index = definition.round(round_id).unwrap();
    state.live.with(ID, |results| {
        let round_results = results.get_mut(round_id).unwrap();
        for (place, result) in round_results.iter_mut().enumerate() {
            let value = 1000 + place as i64 * 10;
            result.attempts = (1..=5)
                .map(|attempt_number| Attempt {
                    attempt_number,
                    value,
                })
                .collect();
            result.best = value;
            result.average = value;
        }
        recompute(&definition, index, round_results, false);
    });
}

fn results(state: &SharedState, round_id: &str) -> Vec<LiveResult> {
    state.live.with(ID, |results| {
        results.get(round_id).cloned().unwrap_or_default()
    })
}

async fn round_states(app: &Router) -> Vec<String> {
    let (status, body) = call(app, Method::GET, ROUNDS, None, None).await;
    assert_eq!(status, StatusCode::OK, "{}", body);
    body["rounds"]
        .as_array()
        .unwrap()
        .iter()
        .map(|round| round["state"].as_str().unwrap().to_string())
        .collect()
}

/// The states of the rounds an open or close answered with.
fn response_states(body: &Value) -> Vec<String> {
    body["rounds"]
        .as_array()
        .unwrap()
        .iter()
        .map(|round| round["state"].as_str().unwrap().to_string())
        .collect()
}

async fn put(app: &Router, uri: &str, token: &str) -> (StatusCode, Value) {
    call(app, Method::PUT, uri, Some(token), None).await
}

#[tokio::test]
async fn rounds_open_lock_and_close_like_the_wca() {
    let (state, app) = setup();
    assert_eq!(round_states(&app).await, ["ready", "pending"]);

    let (status, body) = put(&app, &format!("{}/333-r2/open", ROUNDS), DELEGATE).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body,
        json!({ "error": error_codes::PREVIOUS_ROUND_NOT_FINISHED })
    );

    let (status, opened) = put(&app, &format!("{}/333-r1/open", ROUNDS), DELEGATE).await;
    assert_eq!(status, StatusCode::OK, "{}", opened);
    assert_eq!(
        response_states(&opened),
        ["open"],
        "a first round has no source"
    );
    assert_eq!(opened["rounds"][0]["id"], "333-r1");
    let competitors = opened["rounds"][0]["total_competitors"].as_u64().unwrap();
    assert!(competitors >= 16);
    let (status, body) = put(&app, &format!("{}/333-r1/open", ROUNDS), DELEGATE).await;
    assert_eq!(
        (status, body),
        (
            StatusCode::BAD_REQUEST,
            json!({ "error": error_codes::ROUND_ALREADY_OPEN })
        )
    );
    assert_eq!(round_states(&app).await, ["open", "pending"]);

    finish_round(&state, "333-r1");
    assert_eq!(round_states(&app).await, ["open", "ready"]);

    let (status, opened) = put(&app, &format!("{}/333-r2/open", ROUNDS), DELEGATE).await;
    assert_eq!(status, StatusCode::OK, "{}", opened);
    assert_eq!(response_states(&opened), ["open", "locked"]);
    assert_eq!(opened["rounds"][1]["id"], "333-r1");
    assert_eq!(opened["rounds"][1]["total_competitors"], competitors);
    let proceeding = results(&state, "333-r1")
        .iter()
        .filter(|result| result.advancing)
        .count();
    assert_eq!(opened["rounds"][0]["total_competitors"], proceeding);
    assert_eq!(round_states(&app).await, ["locked", "open"]);
    let (status, body) = put(&app, &format!("{}/333-r1/clear", ROUNDS), DELEGATE).await;
    assert_eq!(
        (status, body),
        (
            StatusCode::BAD_REQUEST,
            json!({ "error": error_codes::ROUND_LOCKED })
        )
    );

    let close = format!("{}/333-r2/close", ROUNDS);
    let (status, closed) = call(&app, Method::DELETE, &close, Some(DELEGATE), None).await;
    assert_eq!(status, StatusCode::OK, "{}", closed);
    assert_eq!(
        response_states(&closed),
        ["ready", "open"],
        "the closed round and the unlocked round 1"
    );
    assert_eq!(
        round_states(&app).await,
        ["open", "ready"],
        "round 1 unlocked"
    );

    let close = format!("{}/333-r1/close", ROUNDS);
    let (status, body) = call(&app, Method::DELETE, &close, Some(DELEGATE), None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body, json!({ "error": error_codes::ROUND_HAS_RESULTS }));

    let (status, cleared) = put(&app, &format!("{}/333-r1/clear", ROUNDS), DELEGATE).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(cleared["recreated_rows"], competitors);
    let (status, _) = call(&app, Method::DELETE, &close, Some(DELEGATE), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(round_states(&app).await, ["ready", "pending"]);
}

#[tokio::test]
async fn round_results_are_public_and_carry_a_state_hash() {
    let (state, app) = setup();
    put(&app, &format!("{}/333-r1/open", ROUNDS), DELEGATE).await;
    let uri = format!("{}/333-r1", ROUNDS);
    let (status, before) = call(&app, Method::GET, &uri, None, None).await;
    assert_eq!(status, StatusCode::OK, "{}", before);
    assert_eq!(before["id"], "333-r1");
    assert_eq!(before["format"], "a");
    assert!(before["round_id"].is_number());
    let competitor = &before["competitors"][0];
    for key in [
        "id",
        "user_id",
        "registrant_id",
        "name",
        "country_iso2",
        "wca_id",
    ] {
        assert!(competitor.get(key).is_some(), "competitor has {}", key);
    }
    assert_eq!(before["results"][0]["attempts"], json!([]));
    assert_eq!(before["completed_competitors"], 0);

    finish_round(&state, "333-r1");
    let (_, after) = call(&app, Method::GET, &uri, None, None).await;
    let result = &after["results"][0];
    assert_eq!(
        result["attempts"][0],
        json!({ "value": 1000, "attempt_number": 1 })
    );
    assert_eq!(result["best"], 1000);
    assert_eq!(result["average"], 1000);
    assert_eq!(result["global_pos"], 1);
    assert_eq!(result["advancing"], true);
    assert!(result["advancing_questionable"].is_boolean());
    assert_ne!(before["state_hash"], after["state_hash"]);
}

/// A GET of `uri` with these headers: status, response headers and body.
async fn get_with(
    app: &Router,
    uri: &str,
    headers: &[(&str, &str)],
) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    use axum::body::Body;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    let mut request = axum::http::Request::builder().uri(uri);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let response = app
        .clone()
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let (status, headers) = (response.status(), response.headers().clone());
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (status, headers, body.to_vec())
}

#[tokio::test]
async fn round_results_answer_an_unchanged_poll_with_a_304() {
    let (state, app) = setup();
    put(&app, &format!("{}/333-r1/open", ROUNDS), DELEGATE).await;
    let uri = format!("{}/333-r1", ROUNDS);

    let (status, headers, _) = get_with(&app, &uri, &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["cache-control"], "public");
    let etag = headers["etag"].to_str().unwrap().to_string();
    assert!(etag.starts_with("W/\"") && etag.ends_with('"'), "{}", etag);

    let (status, headers, body) = get_with(&app, &uri, &[("If-None-Match", &etag)]).await;
    assert_eq!(status, StatusCode::NOT_MODIFIED);
    assert!(body.is_empty());
    assert_eq!(headers["etag"], etag.as_str());
    assert_eq!(headers["cache-control"], "public");

    let strong = etag.trim_start_matches("W/");
    let listed = format!("\"other\", {}", strong);
    let (status, _, _) = get_with(&app, &uri, &[("If-None-Match", &listed)]).await;
    assert_eq!(
        status,
        StatusCode::NOT_MODIFIED,
        "matches weakly, in a list"
    );
    let (status, _, _) = get_with(&app, &uri, &[("If-None-Match", "*")]).await;
    assert_eq!(status, StatusCode::NOT_MODIFIED);
    let (status, _, _) = get_with(&app, &uri, &[("If-None-Match", "W/\"other\"")]).await;
    assert_eq!(status, StatusCode::OK);

    finish_round(&state, "333-r1");
    let (status, headers, body) = get_with(&app, &uri, &[("If-None-Match", &etag)]).await;
    assert_eq!(status, StatusCode::OK, "a result changed");
    assert_ne!(headers["etag"], etag.as_str());
    assert!(!body.is_empty());
}

#[tokio::test]
async fn only_managers_and_scoretakers_may_scoretake() {
    let (_, app) = setup();
    let open = format!("{}/333-r1/open", ROUNDS);
    let (status, body) = call(&app, Method::PUT, &open, None, None).await;
    assert_eq!(
        (status, &body["error"]),
        (StatusCode::UNAUTHORIZED, &json!("Please log in"))
    );
    let (status, body) = put(&app, &open, OUTSIDER).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body, json!({ "error": "Score taking privileges required" }));

    let scoretakers = format!("/api/v1/competitions/{}/scoretakers", ID);
    let add = json!({ "user_id": OUTSIDER_USER_ID });
    call(&app, Method::POST, &scoretakers, Some(DELEGATE), Some(add)).await;
    assert_eq!(put(&app, &open, OUTSIDER).await.0, StatusCode::OK);

    let (status, _) = put(&app, &format!("{}/333-r9/open", ROUNDS), DELEGATE).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn other_scoretaking_software_gets_403() {
    let state = Arc::new(AppState::new(config(&[
        ("GENERATED_EVENTS", "333:1"),
        ("GENERATED_SCORETAKING_SOFTWARE", "wca_live"),
    ])));
    let app = create_router(state);
    let (status, body) = call(&app, Method::GET, ROUNDS, None, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        body["error"],
        "Scoretaking software needs to be set to Internal"
    );
    let (status, _) = put(&app, &format!("{}/333-r1/open", ROUNDS), DELEGATE).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // Round results stay public.
    let uri = format!("{}/333-r1", ROUNDS);
    assert_eq!(
        call(&app, Method::GET, &uri, None, None).await.0,
        StatusCode::OK
    );
}

/// Round 1 finished and round 2 opened: returns who proceeded, best first.
async fn second_round_open(state: &SharedState, app: &Router) -> Vec<u64> {
    put(app, &format!("{}/333-r1/open", ROUNDS), DELEGATE).await;
    finish_round(state, "333-r1");
    put(app, &format!("{}/333-r2/open", ROUNDS), DELEGATE).await;
    results(state, "333-r1")
        .iter()
        .filter(|result| result.advancing)
        .map(|result| result.registration_id)
        .collect()
}

#[tokio::test]
async fn quitting_everyone_from_a_later_round_is_refused() {
    let (state, app) = setup();
    second_round_open(&state, &app).await;
    let round_two: Vec<u64> = results(&state, "333-r2")
        .iter()
        .map(|result| result.registration_id)
        .collect();
    assert!(round_two.len() >= 2);

    let bulk_quit = format!("{}/333-r2/bulk_quit", ROUNDS);
    let everyone = json!({ "registration_ids": round_two });
    let (status, body) = call(
        &app,
        Method::DELETE,
        &bulk_quit,
        Some(DELEGATE),
        Some(everyone),
    )
    .await;
    assert_eq!(
        (status, body),
        (
            StatusCode::BAD_REQUEST,
            json!({ "error": error_codes::QUITTING_EMPTIES_ROUND })
        )
    );
    assert_eq!(results(&state, "333-r2").len(), round_two.len());

    let all_but_last = json!({ "registration_ids": round_two[..round_two.len() - 1] });
    let (status, body) = call(
        &app,
        Method::DELETE,
        &bulk_quit,
        Some(DELEGATE),
        Some(all_but_last),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", body);

    let last = format!("{}/333-r2/{}", ROUNDS, round_two[round_two.len() - 1]);
    let (status, body) = call(&app, Method::DELETE, &last, Some(DELEGATE), None).await;
    assert_eq!(
        (status, body),
        (
            StatusCode::BAD_REQUEST,
            json!({ "error": error_codes::QUITTING_EMPTIES_ROUND })
        )
    );
    assert_eq!(results(&state, "333-r2").len(), 1);
}

#[tokio::test]
async fn opening_a_round_nobody_proceeds_to_is_refused() {
    let (state, app) = setup();
    put(&app, &format!("{}/333-r1/open", ROUNDS), DELEGATE).await;
    finish_round(&state, "333-r1");
    // Everyone tied: letting them all proceed would break the 75% rule, so
    // nobody does.
    let competition = state.generated(ID).unwrap();
    let definition = definition(&state, &competition);
    let index = definition.round("333-r1").unwrap();
    state.live.with(ID, |results| {
        let round_results = results.get_mut("333-r1").unwrap();
        for result in round_results.iter_mut() {
            for attempt in result.attempts.iter_mut() {
                attempt.value = 1000;
            }
            result.best = 1000;
            result.average = 1000;
        }
        recompute(&definition, index, round_results, false);
    });
    assert!(results(&state, "333-r1").iter().all(|r| !r.advancing));
    assert_eq!(round_states(&app).await, ["open", "ready"]);

    let (status, body) = put(&app, &format!("{}/333-r2/open", ROUNDS), DELEGATE).await;
    assert_eq!(
        (status, body),
        (
            StatusCode::BAD_REQUEST,
            json!({ "error": error_codes::NO_COMPETITORS_ADVANCING })
        )
    );
    assert_eq!(round_states(&app).await, ["open", "ready"]);
}

#[tokio::test]
async fn quitting_checks_who_should_proceed_instead() {
    let (state, app) = setup();
    let proceeding = second_round_open(&state, &app).await;
    let winner = proceeding[0];
    let round_one = results(&state, "333-r1");
    let next = round_one
        .iter()
        .find(|result| !result.advancing)
        .unwrap()
        .registration_id;

    let uri = format!("{}/333-r2/next_if_quit?registration_id={}", ROUNDS, winner);
    let (status, body) = call(&app, Method::GET, &uri, Some(DELEGATE), None).await;
    assert_eq!(status, StatusCode::OK, "{}", body);
    assert_eq!(body["next_advancing"][0]["id"], next);
    assert_eq!(body["next_advancing"].as_array().unwrap().len(), 1);

    let quit = format!("{}/333-r2/{}", ROUNDS, winner);
    let wrong = json!({ "advancing_ids": [winner] });
    let (status, body) = call(&app, Method::DELETE, &quit, Some(DELEGATE), Some(wrong)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], error_codes::ADVANCING_COMPETITORS_MISMATCH);
    assert_eq!(body["should_advance"][0]["registration_id"], next);

    let right = format!("{}?advancing_ids[]={}", quit, next);
    let (status, body) = call(&app, Method::DELETE, &right, Some(DELEGATE), None).await;
    assert_eq!(status, StatusCode::OK, "{}", body);
    assert_eq!(body["quit"], 1);

    let round_two: Vec<u64> = results(&state, "333-r2")
        .iter()
        .map(|result| result.registration_id)
        .collect();
    assert!(!round_two.contains(&winner));
    assert!(round_two.contains(&next));
    let round_one = results(&state, "333-r1");
    let quitter = round_one
        .iter()
        .find(|r| r.registration_id == winner)
        .unwrap();
    assert!(quitter.quit && !quitter.advancing);
    assert!(
        round_one
            .iter()
            .find(|r| r.registration_id == next)
            .unwrap()
            .advancing
    );

    // Quitting from a first round can't name anyone to proceed.
    let uri = format!("{}/333-r1/{}?advancing_ids[]=1", ROUNDS, next);
    let (status, body) = call(&app, Method::DELETE, &uri, Some(DELEGATE), None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body,
        json!({ "error": error_codes::CANNOT_ADVANCE_IN_FIRST_ROUND })
    );
    let uri = format!("{}/333-r1/{}", ROUNDS, next);
    let (status, body) = call(&app, Method::DELETE, &uri, Some(DELEGATE), None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body,
        json!({ "error": error_codes::COMPETITOR_HAS_RESULTS })
    );
}

#[tokio::test]
async fn bulk_quit_and_adding_back() {
    let (state, app) = setup();
    let proceeding = second_round_open(&state, &app).await;
    let uri = format!("{}/333-r2/bulk_quit", ROUNDS);
    let body = json!({ "registration_ids": [proceeding[1], proceeding[2]] });
    let (status, quit) = call(&app, Method::DELETE, &uri, Some(DELEGATE), Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{}", quit);
    assert_eq!(quit["quit"], 2);
    assert_eq!(results(&state, "333-r2").len(), proceeding.len() - 2);
    let (status, _) = call(&app, Method::DELETE, &uri, Some(DELEGATE), Some(json!({}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let addable = format!("{}/333-r2/addable_competitors", ROUNDS);
    let (status, body) = call(&app, Method::GET, &addable, Some(DELEGATE), None).await;
    assert_eq!(status, StatusCode::OK);
    let ids: Vec<u64> = body["registrations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|registration| registration["id"].as_u64().unwrap())
        .collect();
    assert!(ids.contains(&proceeding[1]), "everyone from round 1");
    assert_eq!(body["colinked_status"], json!([]));

    let add = format!("{}/333-r2/{}", ROUNDS, proceeding[1]);
    let (status, added) = put(&app, &add, DELEGATE).await;
    assert_eq!(status, StatusCode::OK, "{}", added);
    assert_eq!(added["competitor"]["id"], proceeding[1]);
    assert_eq!(results(&state, "333-r2").len(), proceeding.len() - 1);

    let (status, _) = put(&app, &format!("{}/333-r2/1", ROUNDS), DELEGATE).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "no such registration");
}

#[tokio::test]
async fn adding_to_a_locked_round_keeps_who_proceeds() {
    let (state, app) = setup();
    put(&app, &format!("{}/333-r1/open", ROUNDS), DELEGATE).await;
    finish_round(&state, "333-r1");
    // The slowest competitor is missing from round 1, as if added too late.
    let missing = state.live.with(ID, |results| {
        results
            .get_mut("333-r1")
            .unwrap()
            .pop()
            .unwrap()
            .registration_id
    });

    let add_to_two = format!("{}/333-r2/{}", ROUNDS, missing);
    let (status, body) = put(&app, &add_to_two, DELEGATE).await;
    assert_eq!(
        (status, body),
        (
            StatusCode::BAD_REQUEST,
            json!({ "error": error_codes::ROUND_NOT_OPEN })
        ),
        "round 2 is only ready"
    );

    let (status, _) = put(&app, &format!("{}/333-r2/open", ROUNDS), DELEGATE).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(round_states(&app).await, ["locked", "open"]);
    let proceeding = |state: &SharedState| -> Vec<u64> {
        results(state, "333-r1")
            .iter()
            .filter(|result| result.advancing)
            .map(|result| result.registration_id)
            .collect()
    };
    let before = proceeding(&state);

    let (status, added) = put(&app, &format!("{}/333-r1/{}", ROUNDS, missing), DELEGATE).await;
    assert_eq!(status, StatusCode::OK, "{}", added);
    assert_eq!(added["competitor"]["id"], missing);
    let round_one = results(&state, "333-r1");
    let added = round_one
        .iter()
        .find(|result| result.registration_id == missing)
        .expect("added to the locked round");
    assert!(added.locked && !added.advancing);
    assert_eq!(proceeding(&state), before);
    assert_eq!(round_states(&app).await, ["locked", "open"]);
}

#[tokio::test]
async fn clearing_a_competitor_removes_their_attempts() {
    let (state, app) = setup();
    put(&app, &format!("{}/333-r1/open", ROUNDS), DELEGATE).await;
    finish_round(&state, "333-r1");
    let first = results(&state, "333-r1")[0].registration_id;
    let uri = format!("{}/333-r1/{}/clear", ROUNDS, first);
    let (status, body) = put(&app, &uri, DELEGATE).await;
    assert_eq!(status, StatusCode::OK, "{}", body);
    assert_eq!(body["deleted_attempts"], 5);
    let cleared = results(&state, "333-r1")
        .into_iter()
        .find(|result| result.registration_id == first)
        .unwrap();
    assert!(cleared.attempts.is_empty() && cleared.best == 0 && !cleared.advancing);
    assert_eq!(cleared.global_pos, None);

    let reset = format!("/dummy/reset?id={}", ID);
    call(&app, Method::POST, &reset, None, None).await;
    assert_eq!(round_states(&app).await, ["ready", "pending"]);
}

/// The WCA scores head-to-head matches outside live results, so the round is
/// listed, its previous round says who proceeds, and it can't be opened.
#[tokio::test]
async fn a_head_to_head_round_is_listed_but_cannot_be_opened() {
    let state = Arc::new(AppState::new(config(&[
        ("GENERATED_COMPETITORS", "40"),
        ("GENERATED_EVENTS", "333oh:2"),
    ])));
    let app = create_router(state.clone());
    let (status, round) = call(
        &app,
        Method::GET,
        &format!("{}/333oh-r2", ROUNDS),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", round);
    assert_eq!(round["format"], "h");
    assert_eq!(round_states(&app).await, ["ready", "pending"]);
    let open_h2h = format!("{}/333oh-r2/open", ROUNDS);
    let refused = json!("head-to-head rounds can't be opened in live results");
    let (status, body) = put(&app, &open_h2h, DELEGATE).await;
    assert_eq!(
        (status, &body["status"]),
        (StatusCode::BAD_REQUEST, &refused),
        "while pending"
    );

    put(&app, &format!("{}/333oh-r1/open", ROUNDS), DELEGATE).await;
    finish_round(&state, "333oh-r1");
    assert_eq!(round_states(&app).await, ["open", "ready"]);
    let bracket_size = round["participationRuleset"]["participationSource"]["resultCondition"]
        ["value"]
        .as_u64()
        .unwrap();
    let proceeding = results(&state, "333oh-r1")
        .iter()
        .filter(|result| result.advancing)
        .count();
    assert_eq!(proceeding as u64, bracket_size);

    let (status, body) = put(&app, &format!("{}/333oh-r2/open", ROUNDS), DELEGATE).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["status"],
        "head-to-head rounds can't be opened in live results"
    );
    assert_eq!(
        round_states(&app).await,
        ["open", "ready"],
        "round 1 not locked"
    );

    // Quitting someone with a replacement doesn't open it either.
    let advancing: Vec<u64> = results(&state, "333oh-r1")
        .iter()
        .filter(|result| result.advancing)
        .map(|result| result.registration_id)
        .collect();
    let next = format!(
        "{}/333oh-r2/next_if_quit?registration_id={}",
        ROUNDS, advancing[0]
    );
    let (status, next) = call(&app, Method::GET, &next, Some(DELEGATE), None).await;
    assert_eq!(status, StatusCode::OK, "{}", next);
    let replacement = next["next_advancing"][0]["id"].as_u64().unwrap();
    let body = json!({ "registration_ids": [advancing[0]], "advancing_ids": [replacement] });
    let uri = format!("{}/333oh-r2/bulk_quit", ROUNDS);
    let (status, body) = call(&app, Method::DELETE, &uri, Some(DELEGATE), Some(body)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{}", body);
    assert_eq!(
        body["status"],
        "head-to-head rounds can't be opened in live results"
    );
    assert_eq!(round_states(&app).await, ["open", "ready"]);

    let quit_one = format!("{}/333oh-r2/{}", ROUNDS, advancing[0]);
    let (status, body) = call(&app, Method::DELETE, &quit_one, Some(DELEGATE), None).await;
    assert_eq!(
        (status, &body["status"]),
        (StatusCode::BAD_REQUEST, &refused)
    );
}
