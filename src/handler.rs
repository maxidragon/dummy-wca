use std::collections::HashSet;

use askama::Template;
use axum::{
    extract::{FromRequest, Path, Query, Request, State},
    http::{header, StatusCode},
    response::{Html, IntoResponse, Response},
    Form, Json,
};

use axum_extra::{
    headers::{self, authorization::Bearer},
    TypedHeader,
};
use chrono::NaiveDate;
use serde_json::{json, Value};

use crate::auth;
use crate::generator::{
    events,
    names::{self, Account, ACCOUNTS},
    wcif::{self, Version},
    Competition,
};
use crate::live::{
    self,
    model::{Definition, Round as LiveRound},
};
use crate::schema::{
    ManagedCompetitionsOptions, OauthRequestOptions, OauthTokenRequestOptions, ResetOptions,
    SearchUsersOptions,
};
use crate::state::SharedState;

use crate::utils::read_json_file;
use crate::wcif_schedule::{self, Refusal};

type ApiResult = Result<Response, (StatusCode, Json<Value>)>;

#[derive(Template)]
#[template(path = "authorize.html")]
struct AuthorizeTemplate {
    redirect_uri: String,
    state: String,
    /// Appended to `code-<WCA ID>` so the code carries the requested scopes.
    code_suffix: String,
    accounts: &'static [Account],
}

const ADMIN_TEAMS: [&str; 3] = ["wst", "wrt", "wcat"];
const PATCHABLE_KEYS: [&str; 3] = ["schedule", "events", "extensions"];

fn error(status: StatusCode, message: &str) -> (StatusCode, Json<Value>) {
    (status, Json(json!({"status": "error","message": message})))
}

/// The WCA ID behind a token that is well-formed and not expired.
fn wca_id_from_token(token: &str) -> Option<&str> {
    auth::caller(token).map(|caller| caller.wca_id)
}

impl IntoResponse for AuthorizeTemplate {
    fn into_response(self) -> Response {
        match self.render() {
            Ok(html) => {
                let mut response = Html(html).into_response();
                response.headers_mut().insert(
                    header::CONTENT_TYPE,
                    header::HeaderValue::from_static("text/html"),
                );
                response
            }
            Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        }
    }
}

#[derive(Template)]
#[template(path = "wca_only.html")]
struct WcaOnlyTemplate;

/// Stands in for the WCA website's own pages, which apps link to.
pub async fn wca_only_handler() -> Response {
    match WcaOnlyTemplate.render() {
        Ok(html) => Html(html).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

pub async fn code_handler(
    State(state): State<SharedState>,
    params: Query<OauthRequestOptions>,
) -> Result<impl IntoResponse, (StatusCode, Json<serde_json::Value>)> {
    if !auth::is_client(&params.client_id) {
        return Err(error(StatusCode::NOT_FOUND, "Invalid client_id"));
    }
    let Some(redirect_uri) = state
        .settings
        .allowed_return_addresses
        .check(&params.redirect_uri)
    else {
        return Err(oauth_error(
            "invalid_redirect_uri",
            "The requested redirect uri is malformed or doesn't match client redirect URI.",
        ));
    };
    let Some(scopes) = auth::parse_scopes(params.scope.as_deref().unwrap_or_default()) else {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "The requested scope is invalid, unknown, or malformed.",
        ));
    };
    let challenge = code_challenge(&params)?;
    let template = AuthorizeTemplate {
        redirect_uri: redirect_uri.into(),
        state: params.state.clone().unwrap_or_default(),
        code_suffix: auth::code_suffix(&scopes, challenge),
        accounts: &ACCOUNTS,
    };
    Ok(template.into_response())
}

/// The PKCE challenge the code should carry. Like Doorkeeper, a challenge
/// needs a method it supports, and a method alone is ignored.
fn code_challenge(
    params: &OauthRequestOptions,
) -> Result<Option<auth::Challenge<'_>>, (StatusCode, Json<Value>)> {
    let Some(value) = params
        .code_challenge
        .as_deref()
        .filter(|value| !value.is_empty())
    else {
        return Ok(None);
    };
    match params
        .code_challenge_method
        .as_deref()
        .filter(|method| auth::CODE_CHALLENGE_METHODS.contains(method))
    {
        Some(method) => Ok(Some(auth::Challenge { method, value })),
        None => Err(oauth_error(
            "invalid_code_challenge_method",
            &format!(
                "The code_challenge_method must be one of {}.",
                auth::CODE_CHALLENGE_METHODS.join(", ")
            ),
        )),
    }
}

/// The WCA takes both: FKMTime sends JSON, and OAuth clients send a form.
async fn token_request(
    request: Request,
) -> Result<OauthTokenRequestOptions, (StatusCode, Json<Value>)> {
    let is_form = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("application/x-www-form-urlencoded"));
    let invalid = |_| error(StatusCode::BAD_REQUEST, "Invalid data");
    if is_form {
        let Form(body) = Form::from_request(request, &())
            .await
            .map_err(|_| error(StatusCode::BAD_REQUEST, "Invalid data"))?;
        Ok(body)
    } else {
        let Json(body) = Json::from_request(request, &()).await.map_err(invalid)?;
        Ok(body)
    }
}

/// Doorkeeper's error shape, which OAuth clients look for.
fn oauth_error(code: &str, description: &str) -> (StatusCode, Json<Value>) {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "error": code, "error_description": description })),
    )
}

/// Exchanges a code or a refresh token for a new access and refresh token,
/// as the WCA's Doorkeeper does. Each refresh token works once.
pub async fn get_token_handler(
    State(state): State<SharedState>,
    request: Request,
) -> Result<impl IntoResponse, (StatusCode, Json<serde_json::Value>)> {
    let body = token_request(request).await?;
    if !auth::client_authenticates(&body.client_id, body.client_secret.as_deref()) {
        return Err(error(StatusCode::NOT_FOUND, "Invalid data"));
    }
    let invalid_grant = || {
        oauth_error(
            "invalid_grant",
            "The provided authorization grant is invalid, expired, revoked, does not match the redirection URI used in the authorization request, or was issued to another client.",
        )
    };
    let (wca_id, scopes) = match body.grant_type.as_str() {
        "authorization_code" => {
            let grant = body
                .code
                .as_deref()
                .and_then(auth::code_grant)
                .ok_or_else(invalid_grant)?;
            // Doorkeeper asks for a missing verifier before checking one.
            match body.code_verifier.as_deref().filter(|v| !v.is_empty()) {
                None if grant.challenge.is_some() => {
                    return Err(oauth_error(
                        "invalid_request",
                        "Missing required parameter: code_verifier.",
                    ))
                }
                Some(verifier) if !grant.verifier_matches(verifier) => return Err(invalid_grant()),
                _ => {}
            }
            (grant.wca_id, grant.scopes)
        }
        "refresh_token" => {
            let token = body.refresh_token.as_deref().unwrap_or_default();
            let grant = auth::refresh_grant(token).ok_or_else(invalid_grant)?;
            if !state.use_refresh_token(token) {
                return Err(invalid_grant());
            }
            grant
        }
        _ => {
            return Err(oauth_error(
                "unsupported_grant_type",
                "The authorization grant type is not supported by the authorization server.",
            ))
        }
    };
    let now = chrono::Utc::now().timestamp();
    let lifetime = state.settings.token_lifetime_seconds;
    Ok(Json(json!({
        "access_token": auth::access_token(wca_id, &scopes, now + i64::from(lifetime)),
        "token_type": "Bearer",
        "expires_in": lifetime,
        "refresh_token": auth::refresh_token(wca_id, &scopes, state.nonce()),
        "scope": scopes.join(" "),
        "created_at": now,
    })))
}

pub async fn get_me_handler(
    State(state): State<SharedState>,
    bearer_token: TypedHeader<headers::Authorization<Bearer>>,
) -> Result<impl IntoResponse, (StatusCode, Json<serde_json::Value>)> {
    let token_str = bearer_token.token();
    let Some(wca_id) = wca_id_from_token(token_str) else {
        return Err(error(StatusCode::UNAUTHORIZED, "Unauthorized"));
    };
    let file_path = &format!("data/users/{}/me.json", wca_id);
    match read_json_file(file_path) {
        Ok(data) => Ok(Json(data)),
        Err(_) => match generated_user(&state, wca_id) {
            Some(user) => Ok(Json(json!({ "me": user }))),
            None => Err(error(StatusCode::NOT_FOUND, "Something went wrong")),
        },
    }
}

pub async fn get_user_by_wca_id_handler(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, (StatusCode, Json<serde_json::Value>)> {
    let file_path = &format!("data/users/{}/me.json", id);
    match read_json_file(file_path) {
        Ok(mut data) => {
            data["user"] = data["me"].clone();
            data["me"] = json!({});
            Ok(Json(data))
        }
        Err(_) => match generated_user(&state, &id) {
            Some(user) => Ok(Json(json!({ "user": user }))),
            None => Err(error(StatusCode::NOT_FOUND, "ID not found")),
        },
    }
}

/// The user behind a WCA ID in any generated competition.
fn generated_user(state: &SharedState, wca_id: &str) -> Option<Value> {
    state
        .competitions()
        .iter()
        .find_map(|competition| wcif::user_by_wca_id(competition, wca_id))
}

/// Everyone with a WCA ID in the generated competitions, once each.
fn generated_persons(state: &SharedState) -> Vec<Value> {
    let mut seen = HashSet::new();
    state
        .competitions()
        .iter()
        .flat_map(|competition| wcif::person_entries(competition))
        .filter(|entry| {
            seen.insert(
                entry["person"]["wca_id"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string(),
            )
        })
        .collect()
}

fn snapshot_persons() -> Vec<Value> {
    read_json_file("data/persons/persons.json")
        .ok()
        .and_then(|data| data["persons"].as_array().cloned())
        .unwrap_or_default()
}

/// Persons whose name or WCA ID contains the query, ignoring case.
fn find_persons(state: &SharedState, query: &str) -> Vec<Value> {
    let query = query.to_lowercase();
    let matches = |entry: &Value| {
        let person = &entry["person"];
        let name = person["name"].as_str().unwrap_or_default();
        let wca_id = person["wca_id"].as_str().unwrap_or_default();
        name.to_lowercase().contains(&query) || wca_id.to_lowercase().contains(&query)
    };
    snapshot_persons()
        .into_iter()
        .chain(generated_persons(state))
        .filter(|entry| matches(entry))
        .collect()
}

pub async fn search_users_handler(
    State(state): State<SharedState>,
    Query(params): Query<SearchUsersOptions>,
) -> Result<impl IntoResponse, (StatusCode, Json<serde_json::Value>)> {
    Ok(Json(json!(find_persons(&state, &params.q))))
}

pub async fn search_users_by_path_handler(
    State(state): State<SharedState>,
    Path(query): Path<String>,
) -> Result<impl IntoResponse, (StatusCode, Json<serde_json::Value>)> {
    let result: Vec<Value> = find_persons(&state, &query)
        .into_iter()
        .map(|entry| entry["person"].clone())
        .collect();
    Ok(Json(json!({ "result": result })))
}

pub async fn get_person_handler(
    State(state): State<SharedState>,
    Path(wca_id): Path<String>,
) -> ApiResult {
    person_entry(&state, &wca_id)
        .map(|entry| Json(entry).into_response())
        .ok_or_else(|| error(StatusCode::NOT_FOUND, "Person not found"))
}

/// A person in the `/api/v0/persons/:wca_id` shape, snapshot or generated,
/// matching the WCA ID regardless of case.
pub fn person_entry(state: &SharedState, wca_id: &str) -> Option<Value> {
    snapshot_persons()
        .into_iter()
        .chain(generated_persons(state))
        .find(|entry| {
            entry["person"]["wca_id"]
                .as_str()
                .is_some_and(|id| id.eq_ignore_ascii_case(wca_id))
        })
}

/// Like the WCA, `start` keeps competitions that end on or after it and `end`
/// keeps those that start on or before it. Both accept a date or an ISO timestamp.
fn within_dates(competition: &Competition, params: &ManagedCompetitionsOptions) -> bool {
    let parse = |value: &Option<String>| {
        value
            .as_deref()
            .and_then(|value| value.get(..10))
            .and_then(|date| NaiveDate::parse_from_str(date, "%Y-%m-%d").ok())
    };
    parse(&params.start).is_none_or(|start| competition.end_date() >= start)
        && parse(&params.end).is_none_or(|end| competition.start_date <= end)
}

/// The WCA's default and largest page size for `GET /api/v0/competitions`.
const COMPETITIONS_PER_PAGE: usize = 25;

/// `GET /api/v0/competitions` without `managed_by_me`: the WCA's public search. Every
/// competition dummy-wca serves, generated and snapshot, whose id or name contains `q`
/// (ignoring case), latest start first. No token needed.
fn search_competitions(state: &SharedState, params: &ManagedCompetitionsOptions) -> Vec<Value> {
    let query = params.q.as_deref().unwrap_or("").trim().to_lowercase();
    let generated = state
        .competitions()
        .iter()
        .map(|competition| wcif::competition_info(competition))
        .collect::<Vec<_>>();
    let generated_ids: HashSet<String> = generated
        .iter()
        .filter_map(|info| info["id"].as_str().map(str::to_owned))
        .collect();
    let snapshots = std::fs::read_dir("data/competitions")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let path = entry.path().join("competition.json");
            read_json_file(path.to_str()?).ok()
        })
        .filter(|info| {
            !info["id"]
                .as_str()
                .is_some_and(|id| generated_ids.contains(id))
        });
    let mut found: Vec<Value> = generated
        .into_iter()
        .chain(snapshots)
        .filter(|info| {
            ["id", "name"].iter().any(|field| {
                info[*field]
                    .as_str()
                    .is_some_and(|text| text.to_lowercase().contains(&query))
            })
        })
        .collect();
    // ISO dates sort as text; ties keep a stable order by id.
    found.sort_by(|a, b| {
        let key = |info: &Value| {
            (
                info["start_date"].as_str().unwrap_or("").to_owned(),
                info["id"].as_str().unwrap_or("").to_owned(),
            )
        };
        key(b).cmp(&key(a))
    });
    let per_page = params
        .per_page
        .unwrap_or(COMPETITIONS_PER_PAGE)
        .clamp(1, COMPETITIONS_PER_PAGE);
    found.truncate(per_page);
    found
}

pub async fn get_competitions_handler(
    State(state): State<SharedState>,
    Query(params): Query<ManagedCompetitionsOptions>,
    bearer_token: Option<TypedHeader<headers::Authorization<Bearer>>>,
) -> Result<impl IntoResponse, (StatusCode, Json<serde_json::Value>)> {
    if params.managed_by_me.is_none() {
        return Ok(Json(json!(search_competitions(&state, &params))));
    }
    let Some(bearer_token) = bearer_token else {
        return Err(error(StatusCode::UNAUTHORIZED, "Unauthorized"));
    };
    let token_str = bearer_token.token();
    let Some(wca_id) = wca_id_from_token(token_str) else {
        return Err(error(StatusCode::UNAUTHORIZED, "Unauthorized"));
    };
    let file_path = &format!("data/users/{}/manageable-competitions.json", wca_id);
    match read_json_file(file_path) {
        // Snapshot accounts keep their full, unfiltered lists: FKMTime still imports past snapshots.
        Ok(data) => Ok(Json(data)),
        Err(_) => {
            if generated_user(&state, wca_id).is_none() {
                return Err(error(StatusCode::NOT_FOUND, "Something went wrong"));
            }
            let listed: Vec<Value> = state
                .competitions()
                .iter()
                .filter(|competition| {
                    wcif::manager_role(competition, wca_id).is_some()
                        && within_dates(competition, &params)
                })
                .map(|competition| wcif::listing(competition))
                .collect();
            Ok(Json(json!(listed)))
        }
    }
}

pub async fn get_public_wcif_handler(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, (StatusCode, Json<serde_json::Value>)> {
    if let Some(competition) = state.generated(&id) {
        let mut data = wcif::wcif(&competition, Version::V1);
        state.apply_patches(&id, &mut data);
        return Ok(Json(wcif::public_view(data)));
    }
    let file_path = &format!("data/competitions/{}/wcif.json", id);
    match read_json_file(file_path) {
        Ok(mut data) => {
            state.apply_patches(&id, &mut data);
            Ok(Json(data))
        }
        Err(err) => {
            println!("{}", err);
            Err((
                StatusCode::NOT_FOUND,
                Json(json!({"status": "error","message": "ID not found"})),
            ))
        }
    }
}

pub async fn get_competition_info_handler(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, (StatusCode, Json<serde_json::Value>)> {
    if let Some(competition) = state.generated(&id) {
        return Ok(Json(wcif::competition_info(&competition)));
    }
    let file_path = &format!("data/competitions/{}/competition.json", id);
    match read_json_file(file_path) {
        Ok(data) => Ok(Json(data)),
        Err(_) => Err((
            StatusCode::NOT_FOUND,
            Json(json!({"status": "error","message": "ID not found"})),
        )),
    }
}

/// `GET /api/v0/competitions/:competition_id/results/:event_id`, like the
/// WCA's `event_results`: an event's rounds, last round first. Public.
///
/// For generated competitions, round ids are the ones the live results API
/// uses (`round_id`). Results stay empty: dummy-wca has no posted results.
pub async fn get_event_results_handler(
    State(state): State<SharedState>,
    Path((id, event_id)): Path<(String, String)>,
) -> ApiResult {
    let definition = match state.generated(&id) {
        Some(competition) => live::definition(&state, &competition),
        None => {
            let snapshot =
                |file: &str| read_json_file(&format!("data/competitions/{}/{}", id, file));
            let mut data = snapshot("wcif_v2.json")
                .or_else(|_| snapshot("wcif.json"))
                .map_err(|_| v0_not_found(format!("Competition with id {} not found", id)))?;
            state.apply_patches(&id, &mut data);
            Definition::from_wcif(&data)
        }
    };
    // The WCA raises on an unknown event id (a 500 there); 404 is what a
    // client should expect.
    if !events::is_wca_event(&event_id) {
        return Err(v0_not_found(format!(
            "Cached model Event ID not found: {}",
            event_id
        )));
    }
    let mut rounds: Vec<&LiveRound> = definition
        .rounds
        .iter()
        .filter(|round| round.event_id == event_id)
        .collect();
    rounds.sort_by_key(|round| std::cmp::Reverse(round.number));
    let rounds: Vec<Value> = rounds
        .iter()
        .map(|round| {
            json!({
                "id": round.db_id,
                "roundTypeId": round.round_type_id(),
                // A flag WCA staff set by hand for the H2H results import.
                "isH2hMock": false,
                "isLinked": round.wcif["linkedRounds"]
                    .as_array()
                    .is_some_and(|linked| !linked.is_empty()),
                "results": [],
            })
        })
        .collect();
    Ok(Json(json!({ "id": event_id, "rounds": rounds })).into_response())
}

/// A 404 from the WCA's `Api::V0` controllers.
fn v0_not_found(message: String) -> (StatusCode, Json<Value>) {
    (StatusCode::NOT_FOUND, Json(json!({ "error": message })))
}

/// Whether the token's user may read the private WCIF of the generated
/// competition: its delegates and organizers, and WCA admin teams.
pub fn can_manage_generated(
    state: &SharedState,
    competition: &Competition,
    wca_id: &str,
) -> Result<bool, (StatusCode, Json<Value>)> {
    if wcif::manager_role(competition, wca_id).is_some() {
        return Ok(true);
    }
    if let Some(account) = names::account(wca_id) {
        return Ok(account.team.is_some_and(|team| ADMIN_TEAMS.contains(&team)));
    }
    if let Ok(user_info) = read_json_file(&format!("data/users/{}/me.json", wca_id)) {
        return Ok(has_admin_team(&user_info));
    }
    if generated_user(state, wca_id).is_some() {
        return Ok(false);
    }
    Err(error(StatusCode::UNAUTHORIZED, "Unauthorized"))
}

/// Teams in `me.json` are objects with a `friendly_id` (`wst`, `wrt`, ...).
fn has_admin_team(user_info: &Value) -> bool {
    user_info["me"]["teams"].as_array().is_some_and(|teams| {
        teams.iter().any(|team| {
            team["friendly_id"]
                .as_str()
                .or(team.as_str())
                .is_some_and(|team| ADMIN_TEAMS.contains(&team))
        })
    })
}

fn generated_wcif(
    state: &SharedState,
    competition: &Competition,
    bearer_token: Option<TypedHeader<headers::Authorization<Bearer>>>,
    version: Version,
    allow_public: bool,
) -> ApiResult {
    let mut data = wcif::wcif(competition, version);
    state.apply_patches(&competition.id, &mut data);
    let Some(bearer_token) = bearer_token else {
        if allow_public {
            return Ok(Json(wcif::public_view(data)).into_response());
        }
        return Err(error(StatusCode::UNAUTHORIZED, "Unauthorized"));
    };
    let Some(wca_id) = wca_id_from_token(bearer_token.token()) else {
        return Err(error(StatusCode::UNAUTHORIZED, "Unauthorized"));
    };
    if !can_manage_generated(state, competition, wca_id)? {
        return Err(error(StatusCode::FORBIDDEN, "Forbidden resource"));
    }
    Ok(Json(data).into_response())
}

pub async fn get_wcif_v2_handler(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    bearer_token: Option<TypedHeader<headers::Authorization<Bearer>>>,
) -> ApiResult {
    if let Some(competition) = state.generated(&id) {
        // Without a token this is the public WCIF, which is how FKMTime fetches it.
        return generated_wcif(&state, &competition, bearer_token, Version::V2, true);
    }
    let file_path = format!("data/competitions/{}/wcif_v2.json", id);
    match read_json_file(&file_path) {
        Ok(mut data) => {
            state.apply_patches(&id, &mut data);
            Ok(Json(data).into_response())
        }
        Err(_) => Err(error(StatusCode::NOT_FOUND, "ID not found")),
    }
}

pub async fn get_wcif_handler(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    bearer_token: Option<TypedHeader<headers::Authorization<Bearer>>>,
) -> ApiResult {
    if let Some(competition) = state.generated(&id) {
        return generated_wcif(&state, &competition, bearer_token, Version::V1, false);
    }
    let token_str = match &bearer_token {
        Some(token) => token.token(),
        None => "",
    };
    let Some(wca_id) = wca_id_from_token(token_str) else {
        return Err(error(StatusCode::UNAUTHORIZED, "Unauthorized"));
    };
    if !can_manage_snapshot(&id, wca_id)? {
        return Err((
            StatusCode::FORBIDDEN,
            Json(json!({"status": "error","message": "Forbidden resource"})),
        ));
    }
    let file_path = &format!("data/competitions/{}/wcif.json", id);
    match read_json_file(file_path) {
        Ok(mut data) => {
            state.apply_patches(&id, &mut data);
            Ok(Json(data).into_response())
        }
        Err(_) => Err((
            StatusCode::NOT_FOUND,
            Json(json!({"status": "error","message": "ID not found"})),
        )),
    }
}

/// Snapshot competitions: listed in the user's manageable competitions, or
/// the user is in a WCA admin team.
pub fn can_manage_snapshot(id: &str, wca_id: &str) -> Result<bool, (StatusCode, Json<Value>)> {
    let manageable_competitions_file_path =
        &format!("data/users/{}/manageable-competitions.json", wca_id);
    let user_info_path = &format!("data/users/{}/me.json", wca_id);
    let manageable_competitions = read_json_file(manageable_competitions_file_path)
        .map_err(|_| error(StatusCode::NOT_FOUND, "Something went wrong"))?;
    let listed = manageable_competitions
        .as_array()
        .is_some_and(|competitions| {
            competitions
                .iter()
                .any(|competition| competition["id"] == id)
        });
    if listed {
        return Ok(true);
    }
    let user_info = read_json_file(user_info_path)
        .map_err(|_| error(StatusCode::NOT_FOUND, "Something went wrong"))?;
    Ok(has_admin_team(&user_info))
}

fn activity_ids(activities: &Value, ids: &mut HashSet<i64>) {
    for activity in activities.as_array().into_iter().flatten() {
        if let Some(id) = activity["id"].as_i64() {
            ids.insert(id);
        }
        activity_ids(&activity["childActivities"], ids);
    }
}

/// Why a PATCH or check is refused: dummy-wca's own reasons, and the WCA's.
enum PatchError {
    /// Answered with this server's own `{"status": "error", "message"}`.
    Dummy(String),
    Wca(Refusal),
}

impl From<String> for PatchError {
    fn from(message: String) -> Self {
        PatchError::Dummy(message)
    }
}

impl From<&str> for PatchError {
    fn from(message: &str) -> Self {
        PatchError::Dummy(message.to_string())
    }
}

impl From<Refusal> for PatchError {
    fn from(refusal: Refusal) -> Self {
        PatchError::Wca(refusal)
    }
}

/// Which endpoint answers: they word the WCA's errors differently.
#[derive(Clone, Copy, PartialEq)]
enum PatchMode {
    /// `PATCH .../wcif`, which saves.
    Save,
    /// `PUT .../wcif/check`, which only validates the JSON schema.
    Check,
}

impl PatchError {
    /// The WCA's status and body for each kind of refusal.
    fn response(self, mode: PatchMode) -> (StatusCode, Json<Value>) {
        match self {
            PatchError::Dummy(message) => error(StatusCode::BAD_REQUEST, &message),
            // The check answers with the list of schema errors.
            PatchError::Wca(Refusal::Schema(message)) if mode == PatchMode::Check => {
                (StatusCode::BAD_REQUEST, Json(json!([message])))
            }
            PatchError::Wca(Refusal::Schema(message) | Refusal::Invalid(message)) => (
                StatusCode::BAD_REQUEST,
                Json(json!({"status": "Error while saving WCIF", "error": message})),
            ),
            PatchError::Wca(Refusal::BadParameter(message)) => (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(json!({"error": message})),
            ),
        }
    }
}

/// What a PATCH body would change, once checked.
struct ValidPatch {
    persons: Vec<serde_json::Map<String, Value>>,
    /// `schedule`, `events` and `extensions`, which replace the WCIF's own.
    document: serde_json::Map<String, Value>,
}

/// Checks a PATCH body against the competition's WCIF as it stands. `id` and
/// `formatVersion` may be sent; everything else must be something to save.
/// A check validates the schedule's shape only, as the WCA's does.
fn validate_patch(
    id: &str,
    body: &Value,
    base: &Value,
    mode: PatchMode,
) -> Result<ValidPatch, PatchError> {
    let body = body.as_object().ok_or("The body must be a WCIF object")?;
    if let Some(unsupported) = body.keys().find(|key| {
        !["id", "formatVersion", "persons"].contains(&key.as_str())
            && !PATCHABLE_KEYS.contains(&key.as_str())
    }) {
        return Err(format!("dummy-wca can not patch {:?}", unsupported).into());
    }
    if body.get("id").is_some_and(|body_id| body_id != id) {
        return Err(format!("The WCIF id does not match {}", id).into());
    }
    if let Some(schedule) = body.get("schedule") {
        if !schedule["venues"].is_array() {
            return Err("schedule needs venues".into());
        }
        wcif_schedule::check_shape(schedule)?;
    }
    for key in ["events", "extensions"] {
        if body.get(key).is_some_and(|value| !value.is_array()) {
            return Err(format!("{} must be an array", key).into());
        }
    }
    // The WCA saves the schedule before persons, after events.
    let replaced = match body.get("schedule") {
        Some(schedule) => {
            if mode == PatchMode::Save {
                let events = body.get("events").unwrap_or(&base["events"]);
                wcif_schedule::check(schedule, events, &base["schedule"])?;
            }
            wcif_schedule::replaced_activity_ids(&base["schedule"], schedule)
        }
        None => HashSet::new(),
    };
    let document = PATCHABLE_KEYS
        .iter()
        .filter_map(|key| body.get(*key).map(|value| (key.to_string(), value.clone())))
        .collect();
    let empty = Vec::new();
    let persons = match body.get("persons") {
        None => &empty,
        Some(persons) => persons.as_array().ok_or("persons must be an array")?,
    };

    // The WCA finds each person's registration by wcaUserId. registrantId is
    // null for anyone not competing (pending, deleted), so it can't be the key.
    let user_ids: HashSet<i64> = base["persons"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|person| person["wcaUserId"].as_i64())
        .collect();
    // Groups pushed in the same PATCH are what its assignments point at.
    let schedule = body.get("schedule").unwrap_or(&base["schedule"]);
    let mut known_activities = HashSet::new();
    for venue in schedule["venues"].as_array().into_iter().flatten() {
        for room in venue["rooms"].as_array().into_iter().flatten() {
            activity_ids(&room["activities"], &mut known_activities);
        }
    }

    let mut saved = Vec::new();
    for person in persons {
        let person = person.as_object().ok_or("Every person must be an object")?;
        // Like the WCA, a person matching no registration is skipped, not an
        // error. (The WCA would add one sent with isCompeting false as
        // non-competing staff; dummy-wca doesn't.)
        let Some(user_id) = person
            .get("wcaUserId")
            .and_then(Value::as_i64)
            .filter(|id| user_ids.contains(id))
        else {
            continue;
        };
        saved.push(saved_person(person, user_id, &known_activities)?);
    }
    drop_replaced_assignments(base, &replaced, &mut saved);
    Ok(ValidPatch {
        persons: saved,
        document,
    })
}

/// The part of a person the WCA saves: assignments, roles and extensions.
/// Everything else in it (name, registrantId, ...) is ignored.
fn saved_person(
    person: &serde_json::Map<String, Value>,
    user_id: i64,
    known_activities: &HashSet<i64>,
) -> Result<serde_json::Map<String, Value>, PatchError> {
    if let Some(assignments) = person.get("assignments") {
        for assignment in assignments
            .as_array()
            .ok_or("assignments must be an array")?
        {
            let activity_id = assignment["activityId"]
                .as_i64()
                .ok_or("Every assignment needs an activityId")?;
            if !known_activities.contains(&activity_id) {
                return Err(Refusal::BadParameter(format!(
                    "Cannot create assignment for non-existent activity with id {}",
                    activity_id
                ))
                .into());
            }
            if !assignment["assignmentCode"].is_string() {
                return Err("Every assignment needs an assignmentCode".into());
            }
            if !(assignment["stationNumber"].is_null() || assignment["stationNumber"].is_i64()) {
                return Err("stationNumber must be a number or null".into());
            }
        }
    }
    let mut saved = serde_json::Map::new();
    saved.insert("wcaUserId".to_string(), Value::from(user_id));
    for key in ["assignments", "roles", "extensions"] {
        if let Some(value) = person.get(key) {
            saved.insert(key.to_string(), value.clone());
        }
    }
    Ok(saved)
}

/// The WCA deletes the assignments of an activity it deletes: one left out
/// of the schedule, or moved to another room or parent. Everyone keeps the
/// rest of theirs. Persons sent with `assignments` already have the ones
/// they keep.
fn drop_replaced_assignments(
    base: &Value,
    replaced: &HashSet<i64>,
    saved: &mut Vec<serde_json::Map<String, Value>>,
) {
    if replaced.is_empty() {
        return;
    }
    for person in base["persons"].as_array().into_iter().flatten() {
        let (Some(user_id), Some(assignments)) = (
            person["wcaUserId"].as_i64(),
            person["assignments"].as_array(),
        ) else {
            continue;
        };
        let is_replaced = |assignment: &Value| {
            assignment["activityId"]
                .as_i64()
                .is_some_and(|id| replaced.contains(&id))
        };
        if !assignments.iter().any(is_replaced) {
            continue;
        }
        let kept: Vec<Value> = assignments
            .iter()
            .filter(|assignment| !is_replaced(assignment))
            .cloned()
            .collect();
        match saved
            .iter_mut()
            .find(|sent| sent["wcaUserId"].as_i64() == Some(user_id))
        {
            Some(sent) if sent.contains_key("assignments") => {}
            Some(sent) => {
                sent.insert("assignments".to_string(), Value::from(kept));
            }
            None => {
                let mut patch = serde_json::Map::new();
                patch.insert("wcaUserId".to_string(), Value::from(user_id));
                patch.insert("assignments".to_string(), Value::from(kept));
                saved.push(patch);
            }
        }
    }
}

/// Who is asking and what they sent, checked as for a real save, or as the
/// check does.
fn checked_patch(
    state: &SharedState,
    id: &str,
    bearer_token: Option<TypedHeader<headers::Authorization<Bearer>>>,
    body: &Value,
    mode: PatchMode,
) -> Result<ValidPatch, (StatusCode, Json<Value>)> {
    let token_str = bearer_token
        .as_ref()
        .map(|token| token.token())
        .unwrap_or_default();
    let Some(wca_id) = wca_id_from_token(token_str) else {
        return Err(error(StatusCode::UNAUTHORIZED, "Unauthorized"));
    };

    let mut base = match state.generated(id) {
        Some(competition) => {
            if !can_manage_generated(state, &competition, wca_id)? {
                return Err(error(StatusCode::FORBIDDEN, "Forbidden resource"));
            }
            wcif::wcif(&competition, Version::V2)
        }
        None => {
            let base = read_json_file(&format!("data/competitions/{}/wcif_v2.json", id))
                .or_else(|_| read_json_file(&format!("data/competitions/{}/wcif.json", id)))
                .map_err(|_| error(StatusCode::NOT_FOUND, "ID not found"))?;
            if !can_manage_snapshot(id, wca_id)? {
                return Err(error(StatusCode::FORBIDDEN, "Forbidden resource"));
            }
            base
        }
    };

    state.apply_patches(id, &mut base);
    validate_patch(id, body, &base, mode).map_err(|refusal| refusal.response(mode))
}

pub async fn patch_wcif_handler(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    bearer_token: Option<TypedHeader<headers::Authorization<Bearer>>>,
    Json(body): Json<Value>,
) -> ApiResult {
    let patch = checked_patch(&state, &id, bearer_token, &body, PatchMode::Save)?;
    state.save_patch(&id, patch.persons, patch.document);
    Ok(Json(json!({"status": "Successfully saved WCIF"})).into_response())
}

/// `PUT /api/v0/competitions/wcif/check`: says whether a PATCH would be
/// accepted, and saves nothing. The competition comes from the body's `id`.
pub async fn check_wcif_handler(
    State(state): State<SharedState>,
    bearer_token: Option<TypedHeader<headers::Authorization<Bearer>>>,
    Json(body): Json<Value>,
) -> ApiResult {
    let id = body["id"]
        .as_str()
        .ok_or_else(|| error(StatusCode::BAD_REQUEST, "The WCIF needs an id"))?
        .to_string();
    checked_patch(&state, &id, bearer_token, &body, PatchMode::Check)?;
    Ok(Json(json!({"status": "The WCIF is valid"})).into_response())
}

/// Test helper: what the generated competition is, and which accounts can
/// sign in to it. FKMTime's seed reads its id and dates from here.
pub async fn get_generated_handler(State(state): State<SharedState>) -> ApiResult {
    let competition = state.competition();
    let accounts: serde_json::Map<String, Value> = ACCOUNTS
        .iter()
        .map(|account| {
            (
                account.key.to_string(),
                json!({
                    "name": account.name,
                    "wcaId": account.wca_id,
                    "wcaUserId": account.user_id,
                    "role": wcif::manager_role(&competition, account.wca_id).or(account.team),
                    "code": format!("code-{}", account.wca_id),
                    "token": format!("token-{}", account.wca_id),
                    "description": account.description,
                }),
            )
        })
        .collect();
    Ok(Json(json!({
        "id": competition.id,
        "name": competition.name,
        "startDate": competition.start_date.format("%Y-%m-%d").to_string(),
        "endDate": competition.end_date().format("%Y-%m-%d").to_string(),
        "numberOfDays": competition.number_of_days,
        "timezone": competition.timezone.name(),
        "countryIso2": competition.host.country_iso2,
        // Pinned by GENERATED_START_DATE, or else today in the venue timezone
        // when the server started; it only moves on a restart.
        "startDatePinned": state.config.start_date.is_some(),
        "serverStartedAt": state.started_at.format("%Y-%m-%dT%H:%M:%SZ").to_string(),
        "seed": state.config.seed,
        "scoretakingSoftware": competition.scoretaking_software,
        "competitors": competition.persons.len(),
        "acceptedCompetitors": competition.accepted().count(),
        "rooms": competition.venue.rooms.len(),
        "events": competition.events.iter().map(|event| json!({
            "id": event.info.id,
            "rounds": event.rounds.iter().map(|round| json!({
                "id": round.id,
                "expectedCompetitors": round.competitors,
                "groups": round.groups,
            })).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
        "accounts": accounts,
        "patchedPersons": state.patched_persons(&competition.id),
    }))
    .into_response())
}

pub async fn reset_handler(
    State(state): State<SharedState>,
    Query(params): Query<ResetOptions>,
) -> ApiResult {
    let cleared = state.reset(params.id.as_deref());
    Ok(Json(json!({ "status": "ok", "clearedCompetitions": cleared })).into_response())
}

pub async fn get_records_handler(
) -> Result<impl IntoResponse, (StatusCode, Json<serde_json::Value>)> {
    let file_path = "data/records.json";
    match read_json_file(file_path) {
        Ok(data) => Ok(Json(data)),
        Err(_) => Err((
            StatusCode::NOT_FOUND,
            Json(json!({"status": "error","message": "Something went wrong"})),
        )),
    }
}
