# dummy-wca

This is a dummy WCA server that can be used for testing purposes. It is a Axum (Rust) app with a few endpoints.

This project was mainly created for testing the [FKMTime](https://github.com/FKMTime/FKMTime) project.

Besides the snapshot competitions in `data/`, it serves a [generated test competition](#generated-test-competition): invented people, results and schedule, starting on the day the server starts by default.

## Competitions page

Open `http://localhost:3000/` to see every competition the server knows (generated and snapshot) and to generate a new one: pick a name, start date, number of competitors, rooms, days, timezone, seed, scoretaking software, and rounds per event, then press **Generate**. The new competition is served straight away by every endpoint below. The delegate and organizer accounts manage it, and it shows up in their `managed_by_me` list.

Competitions made this way live in memory until the server restarts. Each one can be removed from the page. The one from the `GENERATED_*` settings stays and is still the one `GET /dummy/generated` returns. To get different settings, generate a new competition. Existing ones aren't edited.

The form posts `application/x-www-form-urlencoded` to `POST /dummy/competitions`, so a script can do the same:

```bash
curl -d 'name=Small Test Open&start_date=2026-11-14&competitors=20&event_333=2&event_pyram=1' localhost:3000/dummy/competitions
```

Fields not sent keep the defaults from [Settings](#settings). Events are `event_<id>=<rounds>`, and the id is the name plus the year, as below.

## Endpoints

### `GET /api/v0/competitions?q=query`

The WCA's public competition search. Lists every competition dummy-wca serves, generated and snapshot, whose id or name contains `q`, ignoring case, latest start first. No token needed. `per_page` caps the list (default and largest 25, as on the WCA); without `q` it lists them all up to that. Each entry has the fields of `GET /api/v0/competitions/:id`.

### `GET /api/v0/competitions?managed_by_me=true`

Returns a list of manageable competitions. Requires the `Authorization` header to be set to `Bearer <user-token>`. Every user has their own token.

For the generated competition's accounts, `start` and `end` filter like on the WCA: `start` keeps competitions ending on or after it, `end` keeps those starting on or before it. Both take a date or an ISO timestamp. Snapshot accounts always get their full list.

### `GET /api/v0/competitions/:id`

Returns the information of a competition. Like on the WCA, it includes `scoretaking_software`: `external`, `wca_live` or `internal`. Generated competitions take it from `GENERATED_SCORETAKING_SOFTWARE` or the page's form.

### `GET /api/v0/competitions/:id/results/:event_id`

An event's rounds, last round first, like the WCA's `event_results`. Public, no token needed.

```json
{
  "id": "333oh",
  "rounds": [
    { "id": 11, "roundTypeId": "f", "isH2hMock": false, "isLinked": false, "results": [] },
    { "id": 10, "roundTypeId": "1", "isH2hMock": false, "isLinked": false, "results": [] }
  ]
}
```

- `id` is the round's number in the competition: its position among the WCIF's rounds, counting from 1 in event order. It stays the same until a WCIF patch changes the events. For generated competitions it is also the `round_id` the live results API gives the same round. Unlike the WCA's database ids, it is unique only within one competition.
- `roundTypeId` is the WCA's: `1`, `2`, `3` and `f` for first, second, semi final and final, or `d`, `e`, `g` and `c` for the same with a cutoff. A head-to-head final is `f`.
- `isLinked` is `true` for the rounds of a dual round (the WCIF's `linkedRounds`). `isH2hMock` is always `false`: on the WCA it is a flag (default `false`) that staff set by hand on rounds whose head-to-head results go through its CSV import, not something every format `h` round has. dummy-wca has no import.
- `results` is always empty: dummy-wca has no posted results.
- Generated competitions answer from their WCIF with patches applied, snapshots from their `wcif_v2.json`, or `wcif.json` when they have no version 2 (version 1 has no `linkedRounds`, so `isLinked` is then always `false`).
- An unknown competition or event id gives 404 `{"error": ...}`. A WCA event the competition doesn't hold gives an empty `rounds`, as on the WCA. (The WCA itself fails with a 500 for an unknown event id.)

### `GET /api/v0/competitions/:id/wcif`

Returns the WCIF of a competition.

Requires the `Authorization` header to be set to `Bearer <token>`.

### `GET /api/v0/competitions/:id/wcif/version/2`

Returns the version 2 WCIF of a competition. For the generated competition, a request without a token gets the public WCIF, and a request with a token gets the private one (403 if the user can't manage the competition). Of the snapshots, only those with a `wcif_v2.json` have one.

### `PATCH /api/v0/competitions/:id/wcif`

Saves `persons` and replaces `schedule`, `events` and `extensions` in memory. Every later WCIF request for that competition includes them, until a restart or `POST /dummy/reset`. The body may also contain `id` and `formatVersion`, and assignments may point at groups in the same body's `schedule`. Anything else gives 400. An assignment to an activity that isn't in the schedule gives 422 `{"error": "Cannot create assignment for non-existent activity with id 12"}`, as on the WCA.

Like the WCA, persons are matched by `wcaUserId`, not `registrantId` (which is `null` for pending and deleted registrations), and only their `assignments`, `roles` and `extensions` are saved. A person matching nobody in the competition is skipped, so sending the WCIF's `persons` back unchanged works.

A `schedule` is checked as the WCA saves one, and the first problem refuses the whole PATCH:

- Every venue, room and activity needs the properties the WCA's JSON schema requires (an activity's `id`, `name`, `activityCode`, `startTime`, `endTime` and `childActivities`). Otherwise 400 `{"status": "Error while saving WCIF", "error": "The property '#/schedule/venues/0/rooms/0/activities/3' did not contain a required property of 'endTime'"}`.
- `startDate` and `numberOfDays` must be the competition's, or 422 `{"error": "Wrong start date for competition"}` (or `number of days`).
- Each activity, a parent before its groups, gets the WCA's validations. A failure answers 400 `{"status": "Error while saving WCIF", "error": "Validation failed: End time should be before parent's end_time"}`. They are: a group within its parent; the end not before the start (an activity may last no time at all); within the competition, which on the WCA runs from midnight at UTC+14 on the first day to midnight at UTC−12 after the last, whatever the venue's timezone; an id used once in its room; a known activity code (`other-` takes `registration`, `checkin`, `multi`, `breakfast`, `lunch`, `dinner`, `awards`, `unofficial`, `misc`, `tutorial`, `setup` or `teardown`), naming a round the competition has, with a group's event and round those of its parent.

The WCA finds an activity again by its id in the same room, and a group in the same parent. One that is left out, or moved to another room or parent, is deleted with everybody's assignments to it and its groups; in its new place it starts with none. Persons in the same PATCH are saved after the schedule, so the assignments they are sent with stand. To move a round to another room without losing them, send the `persons` along.

Requires the `Authorization` header to be set to `Bearer <token>` of a user who can manage the competition.

### `PUT /api/v0/competitions/wcif/check`

Answers as `PATCH` would for the competition in the body's `id`, and saves nothing, with one difference that the WCA has too: of a `schedule` it checks only the JSON schema, answering 400 with a list of errors (`["The property '#/schedule/...' did not contain a required property of 'endTime'"]`). A schedule the check accepts can still be refused by the `PATCH`.

Requires the `Authorization` header to be set to `Bearer <token>` of a user who can manage the competition.

### `GET /api/v0/competitions/:id/wcif/public`

Returns the public WCIF of a competition. Does not require any authentication.

### `GET /api/v0/me`

Returns the current user information. Requires the `Authorization` header to be set to `Bearer <user-token>`. Every user has their own token.

### `GET /oauth/authorize`

Redirects to the page that asks to choose the user. Choosing one sends the browser to `redirect_uri` with `code`, and with `state` if the request had one. The code carries the requested `scope` (`public` if none); an unknown scope gives 400, as on the WCA.

`redirect_uri` must be an http or https address, and one of `ALLOWED_RETURN_ADDRESSES` when that is set (see [Settings](#settings)). Anything else gives 400 `invalid_redirect_uri`.

There are two clients, as in the WCA's staging seed: `example-application-id` (confidential) and `example-application-id-public` (public, for apps that can't keep a secret).

Either client may use PKCE: send `code_challenge` with `code_challenge_method` `plain` or `S256`, and the code carries the challenge. As in the WCA's Doorkeeper, a challenge without one of those methods gives 400 `invalid_code_challenge_method`, and a method without a challenge is ignored.

### Pages of the WCA website

`/competitions/:id`, `/competitions/:id/edit`, `/competitions/:id/registrations/edit`, `/competitions/:id/live/rounds/:round_id` and `/persons/:wca_id` answer with a page saying that they exist only on the real WCA website, so links from an app don't end in an empty 404.

### `POST /oauth/token`

Takes a JSON or form-encoded body, and returns `access_token`, `refresh_token`, `expires_in`, `scope` and `created_at`, like the WCA's Doorkeeper.

`client_id` is one of the two clients above, and `client_secret` is `example-secret`. The public client may leave the secret out, but one it sends must be right.

- `grant_type=authorization_code` with `code`. A code from the authorize page grants the scopes that were requested; a hand-written `code-<WCA ID>` grants every scope.
- A code asked for with a `code_challenge` needs the matching `code_verifier` (for `S256`, the challenge is the verifier's SHA-256 in base64url without padding). Without one it gives 400 `invalid_request`; a wrong one gives 400 `invalid_grant`, and so does a `code_verifier` sent with a code that has no challenge, as on the WCA. dummy-wca's codes hold their challenge in plain sight (`code-<WCA ID>-<scopes>-<method>-<challenge>`), so this tests a client's PKCE, not the server's security.
- `grant_type=refresh_token` with `refresh_token` gives a new pair with the same scopes. Each refresh token works once; a second use gives 400 `invalid_grant`.

Tokens last `TOKEN_LIFETIME_SECONDS` (default 7200, the WCA's 2 hours); after that they get 401. Set it lower to test refreshing.

The fixed `token-<WCA ID>` tokens (see [Accounts](#accounts)) never expire and have every scope.

### `GET /api/v0/records`

Returns a list of records.

### `GET /api/v0/persons?q=query`

Returns a list of persons whose name or WCA ID contains the query, ignoring case.

### `GET /api/v0/persons/:wca_id`

Returns one person.

### `GET /api/v0/users/:id`

Returns the user with the given WCA ID.

### `GET /api/v0/users/search/:query`

Returns `{ "result": [...] }` with the users whose name or WCA ID contains the query, ignoring case.

### `/api/v1` endpoints

Like on the WCA, these need a signed-in user unless they say otherwise, answer errors as `{"error": ...}` (401 `Please log in` without a valid token), and serve the generated competitions only. Each controller (competitions, persons, registrations, scoretakers, live results) takes `API_RATE_LIMIT_PER_MINUTE` requests per minute per client IP (default 60, as on the WCA; 0 turns it off); after that it answers 429 with an empty body until the minute is over. The WCA doesn't limit its own internal network; dummy-wca limits everyone, so a client can test its 429 handling.

### `GET /api/v1/competitions/:id`

A competition's general information, as on the WCA's competition page: `id`, `name`, `short_name`, `status`, `information`, `website`, `contact`, `start_date`, `end_date`, `scoretaking_software`, `number_of_bookmarks`, `competitors_with_results_count`, `competition_series_ids`, `championship_types`, `tabs`, `events` (`event_ids`, `main_event_id`), `venues` (`[{"wcif_id", "name", "country_iso2", "timezone_id", "latitude_degrees", "longitude_degrees"}]`), `location` (`name`, `address`, `details`, `city`, `country_iso2`, `latitude_degrees`, `longitude_degrees`), `registration_info` (`opens_at`, `closes_at`, `competitor_limit`, `spots_left`, `waiting_list_count`, `on_the_spot_registration`, `extra_requirements`, `external_registration_page`, `event_change_deadline`, `waiting_list_deadline`, `guest_entry_status`, `competitor_can_cancel`, `fees` and `refund_policy`) and `organization_team`. Public, no token needed. Like `GET /api/v1/persons/:wca_id`, it serves snapshots as well as generated competitions, built from the same data as `GET /api/v0/competitions/:id` and the WCIF (with patches applied).

- `competitors_with_results_count` is `null` until results are posted, which only a snapshot recording `results_posted_at` can say. After that, it is the number of people with a result that has attempts in the WCIF.
- `organization_team` lists the delegates and organizers once each, ordered by name, as `{"id", "name", "url", "avatar", "roles"}`. `roles` holds `organizer`, `lead_organizer`, the delegate's `delegate`, `junior_delegate` or `trainee_delegate`, and `lead_delegate`. The generated competition's first delegate is its lead delegate, and its first organizer its lead organizer (on the WCA, only competitions in its pilot regions can have one). Snapshots record neither, so nobody in them has these two roles.
- `status` is `cancelled`, `results_posted`, `unconfirmed` (no `announced_at`), `results_pending` (over) or `announced`. dummy-wca has no `confirmed` or WCAT-`hidden` competitions, and none with posted results unless a snapshot recorded `results_posted_at`.
- `spots_left` is the competitor limit minus the accepted, competing registrations in the WCIF. `waiting_list_count` is 0, and `championship_types` and `tabs` are empty: dummy-wca has no waiting lists, championships or tabs.
- Snapshots were recorded before `scoretaking_software` and `competitor_can_cancel` existed, so they answer the WCA's defaults, `external` and `not_accepted`.
- `guest_entry_status` is `unclear`, `free` or `restricted`. Snapshots answer the one they recorded; generated competitions answer the WCA's default, `unclear`, here and in `GET /api/v0/competitions/:id`.

An unknown id gives the WCA's 404: `{"error": "Competition with id <id> not found", "data": {"model": "Competition", "id": "<id>"}}`. An unannounced competition answers the same, unless the caller manages it and their token has the `manage_competitions` scope.

### `GET /api/v1/persons/:wca_id`

A person's public profile, as on the WCA: `wca_id`, `name`, `gender`, `url`, `country_iso2`, `delegate_status`, `teams` (`[{"friendly_id", "status"}]`, `status` being `leader`, `senior_member` or `member`, and null for the board), `avatar` (`url`, `thumb_url`, `is_default`), `competition_count`, `medals`, `records`, `ranks_by_event` (official events with a single, each `{"single", "average"}` of `{best, world_rank, continent_rank, country_rank}`), `event_ids_with_results`, `completed_solves_count`, `championship_podium_results` and `previous_persons`. Public, no token needed. Unlike the rest of `/api/v1`, it serves the snapshot persons as well as the generated people, from the same data as `GET /api/v0/persons/:wca_id`, and matches the WCA ID regardless of case.

dummy-wca has no results, so the parts the WCA works out from them are empty or approximate:
- `completed_solves_count` is 0, `previous_persons` is empty, and `championship_podium_results` has an empty `world`, `continental`, `greater_china` and `national`.
- `event_ids_with_results` lists the events the person has a personal record in, in the WCA's event order, with retired events last. The WCA also lists events where the person never had a success.

An unknown WCA ID gives the WCA's 404: `{"error": "Couldn't find Person with [WHERE ...]", "data": {"model": "Person", "id": null}}`. The person results and records endpoints (`.../results`, `.../records`) aren't emulated.

### `PATCH /api/v1/registrations/:id`

Replaces a registration's events: `{"competing": {"event_ids": ["333", "pyram"]}}`. The id is the WCIF's `registration.wcaRegistrationId`, and later WCIFs show the new events, until a restart or `POST /dummy/reset`. Answers `{"status": "ok", "registration": {...}}`.

As on the WCA, the token needs the `manage_registrations` scope (else 403 `-2003`), and the user must manage the competition or own the registration (else 401 `-2003`). Competitors may edit until the competition starts (403 `-4001` after); managers may edit any time. Events must be held at the competition, and at most `GENERATED_EVENTS_PER_REGISTRATION_LIMIT` (managers too); otherwise 422 `-4004`. dummy-wca only changes `event_ids`: other registration fields give 400.

### `GET /api/v1/competitions/:id/scoretakers`

Lists the users who may enter results besides the managers, as `[{"user_id", "name"}]`. Any signed-in user may list them.

### `POST /api/v1/competitions/:id/scoretakers`

Adds the user in `{"user_id": ...}` (a no-op if they already are one) and answers `{"user_id", "name"}`. Needs a manager (403 `Organizer privileges required`). Scoretakers are kept until a restart or `POST /dummy/reset`.

### `DELETE /api/v1/competitions/:id/scoretakers/:user_id`

Removes a scoretaker and answers them, or `null` if they weren't one. Needs a manager.

### Live results: `/api/v1/competitions/:id/live/rounds`

dummy-wca emulates the WCA's integrated live results for the generated competitions. Rounds come from the WCIF (after patches): their format, cutoff and `participationRuleset` (who proceeds from the previous round). Results live in memory until a restart or `POST /dummy/reset`.

Every live endpoint but `GET .../rounds/:round_id` needs `scoretaking_software` to be `internal` (403 `Scoretaking software needs to be set to Internal`). Those that change something need a signed-in manager or scoretaker (403 `Score taking privileges required`). Unknown rounds, registrations and results give 404. Other live errors answer the WCA's numeric code, `{"error": -2000}`, listed in `src/live/error_codes.rs`.

| Endpoint | What it does |
|---|---|
| `GET /rounds/:round_id` | Public. The WCIF round with `round_id`, `competitors`, `results` (with `attempts` as `{value, attempt_number}`, `best`, `average`, `global_pos`, `advancing`, `advancing_questionable`, ...), `completed_competitors` and `state_hash`, which changes whenever a result does. Sent with `Cache-Control: public` and a weak `ETag` taken from `state_hash`. A request whose `If-None-Match` still matches gets an empty `304 Not Modified`. As on the WCA, competitor names and the WCIF part are not in the hash, so a change to only those keeps the old ETag. |
| `GET /rounds` | Public. `{"rounds": [...]}`, each with its `state` and counts. |
| `PUT /rounds/:round_id/open` | Opens a `ready` round: an empty result for everyone accepted for the event (first round) or everyone proceeding from the previous round, whose results get locked. 400 `-1000` if `pending`, `-1003`/`-1004`/`-1005` if `blocked` (by regulation 9m1/9m2/9m3), `-1001` if already open or locked, `-1002` if nobody proceeds to it. Answers `{"status": "ok", "rounds": [...]}`: the round, then the round it draws its competitors from (none for a first round), each as `GET /rounds` lists it, after the change. |
| `PUT /rounds/:round_id/clear` | Removes every attempt in an open round. 400 `-1006` if locked, `-2000` if not open. |
| `DELETE /rounds/:round_id/close` | Removes an open round's results, only if nobody has a complete result yet (else 400 `-1007`; `-1006` if locked, `-2000` if not open), and unlocks the previous round. Answers like `open`, with both rounds' new states. |
| `DELETE /rounds/:round_id/:registration_id` | Quits a competitor without attempts. With `advancing_ids` (query `advancing_ids[]=` or JSON body) in a later round, they must match who should proceed instead, or 400 `-2003` with `should_advance`; those then join the round. 400 `-2001` if the competitor has attempts, `-2002` for `advancing_ids` in a first round, `-2004` if, without `advancing_ids`, it would leave a later round with nobody (close the round instead). |
| `DELETE /rounds/:round_id/bulk_quit` | The same for `registration_ids`. |
| `GET /rounds/:round_id/next_if_quit?registration_id=` | Who would proceed in that competitor's place: nobody, one, or several when tied. |
| `GET /rounds/:round_id/addable_competitors` | Who may be added: anyone accepted (first round) or anyone from the previous round. |
| `PUT /rounds/:round_id/:registration_id` | Adds a competitor to an open or locked round. In a locked round the new result is locked and who proceeds doesn't change. 400 `-2000` in any other state. |
| `PUT /rounds/:round_id/:registration_id/clear` | Removes one competitor's attempts. |
| `POST` or `PATCH /rounds/:round_id` | `{"registration_id", "attempts": [{"value", "attempt_number"}]}`: replaces that competitor's whole attempt list. |
| `POST /rounds/:round_id/batch` | `{"results": [{"registration_id", "attempts"}]}`: the same for several competitors. One bad entry rejects the whole batch. |

Writes are checked, answered **202** `{"status": "ok"}`, and applied `LIVE_RESULT_DELAY_MS` later (default 500), in the order received, as the WCA's background jobs do. Read the round again to see them. They answer 422 when the round isn't open (`-2000`), the competitor isn't in it (`-3000`), or a value is 0 (`-3001`); in a batch the error also names the `registration_id`. Writes to a locked round are still applied, without changing who proceeds.

To watch the results, open `/dummy/competitions/:id/live` (not a WCA page; linked from the competitions page). It shows every round's state and the chosen round's results, with who proceeds highlighted, and refreshes every 5 seconds.

To test what a client does when a write is lost, `POST /dummy/competitions/:id/live/drop_next_write` (not a WCA endpoint) makes that competition's next accepted write answer 202 and never be applied. Each call drops one more write; `POST /dummy/reset` forgets them.

A round is `pending` until every result of the previous round is complete (all attempts, or the cutoff missed), `blocked` if the previous rounds had too few competitors for it under regulation 9m, `ready`, `open` once it has results, and `locked` once the next round opens. Who proceeds (`advancing`) follows the next round's `resultCondition` and the 75% rule (in a final, it marks the podium), and stops changing once the round is locked. Linked rounds, records, podiums and live updates over WebSockets aren't emulated.

Head-to-head rounds (format `h`) are listed and readable like any other, and the round before one marks who proceeds into the bracket. Once that round is done, the head-to-head round shows as `ready`, but opening it or quitting a competitor from it gives 400, in any state, `{"status": "head-to-head rounds can't be opened in live results"}`. That error is dummy-wca's own, so it has no WCA error code. So the round before it is never locked, and who proceeds from it can still change. This differs from the WCA, which would open the round and lock the one before: dummy-wca doesn't emulate head-to-head scoring, and the WCA never ranks a format `h` round's live results, so it keeps them out instead of guessing.

### `GET /dummy/generated`

Not a WCA endpoint. Returns the generated competition's current id, dates and settings, and the accounts that can sign in to it (with their `code-…` and `token-…`).

### `POST /dummy/reset`

Not a WCA endpoint. Clears saved patches, registration changes, scoretakers and live results for all competitions, or for one with `?id=<competition id>`.

## Generated test competition

The generated competition is invented from scratch: names, WCA IDs (about 15% newcomers have none), countries, birthdates, personal bests, registrations, rounds with time limits, cutoffs and advancement, a head-to-head final, a schedule with groups across rooms, and competitor, judge, scrambler and runner assignments for round 1. It is generated in a few milliseconds and cached.

The same settings always give the same data. Only the dates and the year in the id and name follow the start date, so `Dummy Cubing Open` is `DummyCubingOpen2026` in 2026 and `DummyCubingOpen2027` in 2027.

### Settings

Set these environment variables when starting the server (e.g. in `docker-compose`). Invalid values stop the server at startup with an explanation.

| Variable | Default | Meaning |
|---|---|---|
| `GENERATED_NAME` | `Dummy Cubing Open` | Name without the year. The id is its letters and digits plus the year. |
| `GENERATED_START_DATE` | today in the venue timezone, at server start | `YYYY-MM-DD`. Without it, the date is taken once when the server starts; restart it to move the competition to the new today. |
| `GENERATED_DAYS` | `2` | 1 to 4. |
| `GENERATED_COMPETITORS` | `60` | 2 to 1000 registrations; about 90% are accepted. |
| `GENERATED_EVENTS` | `333:3,222:2,444:2,666:1,333bf:1,333oh:2,clock:1,minx:1,pyram:2,skewb:1,sq1:1,444bf:1` | Events with their number of rounds (1 to 4). Rounds are dropped when there are too few competitors for them under the WCA Regulations. `333oh`'s final is head to head (see below). |
| `GENERATED_ROOMS` | `2` | 1 to 4. |
| `GENERATED_TIMEZONE` | `Europe/Warsaw` | Venue timezone; it also sets the host country and currency. Schedules keep their local times across DST changes. |
| `GENERATED_SEED` | `1` | Change it to get different people. |
| `GENERATED_SCORETAKING_SOFTWARE` | `internal` | `external`, `wca_live` or `internal`, as the WCA's `scoretaking_software`. The WCA's own default is `external`; this one defaults to `internal` so the generated competition can be scoretaken through the live results API. |
| `PORT` | `3000` | Port to listen on. |
| `TOKEN_LIFETIME_SECONDS` | `7200` | How long a token from `POST /oauth/token` lasts. |
| `ALLOWED_RETURN_ADDRESSES` | any http or https address | Comma-separated addresses `GET /oauth/authorize` may send the browser back to. `https://panel.example.com` allows every page of that site, `https://panel.example.com/auth/login` only that page. Set it on a server other people can reach. |
| `LIVE_RESULT_DELAY_MS` | `500` | How long after its 202 a live results write is applied. 0 applies it before answering. |
| `API_RATE_LIMIT_PER_MINUTE` | `60` | Requests per minute per client to each `/api/v1` controller. 0 turns the limit off. |
| `GENERATED_EVENTS_PER_REGISTRATION_LIMIT` | none | The most events one registration may have, enforced by `PATCH /api/v1/registrations/:id`. |

The defaults are chosen so that FKMTime can run its tests without any overrides. They include a head-to-head final, an Ao5 round without a cutoff, Ao5 and Mo3 rounds with cutoffs, Bo5 and Bo3 rounds with cumulative time limits, an event with three rounds, several groups per round, two rooms running a round at the same time, all four assignment codes (later rounds included), pending and deleted registrations, newcomers, and judges from the host country and from abroad. `default_competition_covers_what_fkmtime_uses` in `src/generator/tests.rs` pins this list.

### Head-to-head final

In every generated competition where 333oh has two or more rounds, its final (`333oh-r2` with the defaults) has WCIF format `h`, head to head, for [FKMTime's head-to-head rounds](https://github.com/FKMTime/FKMTime/blob/main/docs/specs/SPEC-001-head-to-head.md). Regulation 9b7 allows it only for the final of 333, 444, 333bf and 333oh; the generator uses it for 333oh only. The round before it advances by ranking, so the head-to-head round's `resultCondition` (in WCIF version 1, the round before's `advancementCondition.level`) says how big the bracket is: 12 with the defaults, and always a bracket size Article I allows (4, 8, 12 or 16; 333oh caps at 12), rounded down from the usual 75%. The round has no cutoff (only first rounds get one) and 333oh's per-attempt time limit, never a cumulative one. It is one group in one room, as FKMTime runs it, so its `scrambleSetCount` is 1. When 333oh has a single round, that round keeps the Ao5 format: dummy-wca makes the final head to head only when a round before it seeds the bracket (I1b), and doesn't generate seeding without one (I1c).

### "Today"

dummy-wca decides which day the competition starts, so a test setup should ask it instead of working it out itself:

1. `GET /dummy/generated` for the current `id` and dates.
2. `GET /api/v0/competitions/<id>/wcif/version/2` with `Authorization: Bearer token-2012VAQR01` (the delegate) for the private WCIF to seed from.

"Today" is the date in the venue timezone, not the server's, so a container running in UTC and a test machine in Poland agree. It is taken **once, when the server starts**, and doesn't change while it runs: a stack left up overnight keeps the competition a database was seeded from, and its id doesn't change on 1 January. Restart the container to move the competition to the new today (and reseed), or set `GENERATED_START_DATE` to pin it. `GET /dummy/generated` shows `startDatePinned` and `serverStartedAt`.

### Accounts

| Account | WCA ID | User id | Role |
|---|---|---|---|
| Delwyn Vaqrell | `2012VAQR01` | 9000001 | Delegate |
| Orla Yqvist | `2015YQVI01` | 9000002 | Organizer, not a delegate |
| Otis Kexwold | `2017KEXW01` | 9000003 | No rights to the competition |
| Ada Ulqarsen | `2011ULQA01` | 9000004 | WST member; can read every WCIF |

Sign in with `code-<WCA ID>` or the buttons on `/oauth/authorize`. Every generated person with a WCA ID is a user too (`/api/v0/me`, `/api/v0/users/:id`, `/api/v0/persons`).

### Patches are shared

dummy-wca has no sessions: everyone using one server, for example several FKMTime checkouts pointed at the same local container, shares its patches. One session's `PATCH .../wcif` shows up in every other session's WCIF, and `POST /dummy/reset` without an id clears everyone's patches. In tests:

- Reset only your competition: `POST /dummy/reset?id=<competition id>`.
- Prefer patching persons your test owns, and reset before (not only after) a test that patches.
- For full isolation, run your own container.

## Running

### Directly with cargo

Ensure you have Cargo installed. Then run the following command:

```bash
cargo run
```

Run the tests with `cargo test`.

## With docker

Ensure you have Docker installed. Then run the following command:

```bash
docker run -p 3000:3000 maxidragon/dummy-wca
```

With settings for the generated competition:

```bash
docker run -p 3000:3000 -e GENERATED_COMPETITORS=120 -e GENERATED_START_DATE=2026-11-14 maxidragon/dummy-wca
```

## Adding to docker-compose

If you have dev docker compose file you can add the following service:

```yaml
dummy_wca:
  container_name: dummy-wca
  restart: unless-stopped
  image: maxidragon/dummy-wca:latest
  ports:
    - "3000:3000"
```