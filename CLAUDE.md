# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## What this is

`Mairie360_API` is the single business API of Mairie 360. It replaces `Core_API`, `Project_API`,
`Calendar_API`, `Message_API`, `ELearning_API` and `Compliance_API`: each of them becomes a module
served by one actix server, documented by one OpenAPI document and published as one image
(`ghcr.io/mairie360/mairie360-api`) and one contract package (`@mairie360/mairie360-api-openapi`).
Authentication is not one of them: the authentication API (`Auth_API`, image
`ghcr.io/mairie360/auth-api`) signs the agents in, signs and renews the session tokens and handles
password recovery; accounts, the sessions of a signed-in agent, second factors, passkeys, roles and
groups are served here (see "Authentication API" below).

The repo is a **Cargo workspace**. The root package `mairie360_api` is the server: `src/main.rs`,
the probes, the merged `endpoints/swagger.rs::ApiDoc` and the test stacks. Each module is a library
crate under `crates/<module>` (`core`, `project`, `calendar`, `message`, `elearning`,
`compliance`), added to `[workspace] members` and to the server's dependencies when it is taken
over. A module keeps the layout it had as an API (`src/endpoints/` mirroring the URL path,
`src/database/<resource>/<op>/view.rs`) and exposes a `config()` the server mounts and a utoipa
document the server nests. Until the modules land, `v1` is an empty scope.

Routes keep the paths they had in the former APIs, under `/api/v1`. Where two APIs used the same
path, the module route moves under a sub-path of its own domain: `GET /api/v1/search` is the one
global search and each module's search sits under its domain, `/api/v1/admin/users` is Core's, and
the chat routes Message mounted on the bare `/api/v1/` get their own segment. `/health`, `/ready`,
Swagger UI and `/api-docs/openapi.json` exist once, for the whole API.

The whole API connects to Postgres as one role, `mairie360_api` (Database's `api_roles.sql`), with
one connection pool (`DB_USER` / `DB_PASSWORD`): `src/modules.rs::ModuleStates::from_state` hands the
state of the server to every module, and the module's `endpoints::mount(cfg, Some(&state))` binds its
scopes to it. The role holds what the routes of the modules use and nothing else: the logs, the
audit trail and the tables of the compliance service stay out of reach, and so does what belongs to
authentication: it cannot read `users.password`, insert, delete or rotate a session (it only
revokes them), nor mark a security alert as sent. The role of the authentication API (`auth_api`)
is in turn refused every business table (`tests/mair_1233_modules_test.rs`, `db_role` tests of each
crate). A new query needs its grant on `mairie360_api` in Database's `api_grants.sql`; the compose
stacks pass `-Dmairie360_api_password` and `-Dauth_api_password` to Liquibase. `/ready` checks that
pool and Redis.

## Authentication API

`Auth_API` serves, under the paths and the contract they had here, every `/api/v1/auth/*` route
(`login`, `login/2fa`, `logout`, `forgot_password`, `reset_password`, `force_change_password`,
`confirm_email`, `jwks`, the passkey sign-in, and the enrolment at sign-in: `passkey/setup*`,
`2fa/setup`, `2fa/confirm`) and `POST /api/v1/sessions/refresh`. None of them is in the contract of
this API (`tests/mair_1239_authentication_split.rs`). Both services work on the same Postgres
database (each under its own role) and the same Redis, with the same key prefix (none in the
stacks): the tokens one writes are read by the other (invitation and e-mail change tokens written
here, session state and revocation list written by both). A batch of revoked sessions is published
through the lib's `jwt_manager::publish_revoked_sessions` (`core_api::session_revocation::publish_revoked_sessions`,
MAIR-1292): each write is retried before a `[CRITICAL]` log. A single session (logout, report) goes
through `publish_revoked_session`, one `mark_session_revoked` write without retry. When a revocation
never reaches Redis, a state the lib cached after reading Postgres is refused within 60 s, but the
active state written at sign-in or refresh (`publish_session_state`) stays accepted until its TTL,
up to 15 minutes.

- **What stays here**: the accounts and their administration, the other `/sessions/*` routes (list,
  history, logout by JWT, revoke, report), the account security routes (`/user/me/2fa/*`,
  `/user/me/passkeys/*`, `/user/me/password`, `/user/me/security-alert/*`) and the administration
  ones (policy, alerts, sessions and second factor of an agent). The invitation of a new account is
  still e-mailed from here.
- **What this API asks**: whether a password is the current one of an account, which it cannot
  check itself (no grant on the hash). `core_api::auth_client::PasswordCheck` calls
  `POST {AUTH_API_URL}/internal/v1/passwords/verify` with the header
  `X-Internal-Token: {INTERNAL_API_TOKEN}` for `POST /user/me/password`, the e-mail change of
  `PATCH /user/me/`, `POST /user/me/2fa/disable/` and the passkey registration
  `POST /user/me/passkeys/options/` (MAIR-1286: its body carries exactly one proof, `current_password`
  or a second-factor `code` checked here under the policy; `400` without, `422` when wrong (`403` stays the policy refusal), `503`
  when the password cannot be checked, so a session JWT alone never adds a passkey). An
  authentication API that does not answer is never read as a right password.
- **Configuration**: `AUTH_API_URL` (base URL of the authentication API inside the cluster) and
  `INTERNAL_API_TOKEN` (the service secret both hold, at least 32 characters) are **required**:
  `CoreModule::start()` refuses to start without them. This API holds no `JWT_PRIVATE_KEY` and
  signs no token; `TOTP_ENCRYPTION_KEY` and `WEBAUTHN_RP_*` must be those of the authentication
  API, which reads the factors enrolled here.
- **What left with it**: the e-mails of the stolen-session alerts (the sweep of the authentication
  API sends them, within a minute; this API only queues the alert) and the operations binary that
  invited the accounts without a password.
- **Stacks**: every compose file runs the published image as `auth`
  (`ghcr.io/mairie360/auth-api:${UPSTREAM_TAG:-dev}`, role `auth_api`, the key pair of the run)
  with its `auth-ready` sidecar, and the API waits for it. The runners sign in there: newman
  through `authBaseUrl`, k6 through `AUTH_URL`, the GDPR journeys through their `auth` target.

Taking over a module: copy the API's `src/` (without `main.rs`) and `tests/` (without the
repo-level guards and `postman/`) into `crates/<module>`, keep its crate name (`project_api`), turn
its top-level `config()` functions into `scope()` functions mounted by `endpoints::mount`, move
the routes that collide, then add the crate to `[workspace] members`, the server's dependencies,
`ModuleStates`, `endpoints/v1/mod.rs`, the module list of `swagger.rs::ApiDoc`, both `Dockerfile`s
(one `COPY crates/<module>/Cargo.toml` line each) and every compose file. Its newman folders go
under one folder of `tests/postman/collection.json`, its k6 handlers into `load-test.js` and its
seeds into `init-test.sql` and `init-perf/<module>.sql`. `swagger.rs::merge_module` panics when two modules
document the same path or two different schemas under one name: rename, never ignore.

Modules taken over so far: **Project** (`crates/project`; its search moved from
`/api/v1/search` to `/api/v1/projects/search`) and **Calendar** (`crates/calendar`; its search moved to `/api/v1/calendar/search`, and `/calendar` is now a scope
holding the calendar view and that search).

**Message** (`crates/message`): every route it mounted on the bare `/api/v1/`
now sits under `/api/v1/chats/` (`/chats/`, `/chats/{chat_id}/…`, `/chats/direct/`, `/chats/unread/`,
`/chats/search`, `/chats/ws`). Its realtime side (the WebSocket connections of the instance, the
Redis relay between instances and the event listener) is started once by
`message_api::MessageModule::start`, called from `ModuleStates::from_state`; its scope carries both
the module's state and that realtime state. Because the WebSocket route is opened with values in
its query string, `main.rs` hides the query string from the request span (`hide_query` /
`restore_query`, `RedactedRootSpanBuilder`). `tests/websocket/journey.mjs` runs after newman in
the integration stack (`ws-journey`, profile `journey`), and `tests/mair_661_websocket_stacks.rs`
keeps the stacks covering the socket. **Attachments** (`/{chat_id}/attachments/`): files of
the messages in the bucket of the API (`messages/<chat>/<uuid>`, Database `message_attachments`). A
member signs a presigned `PUT` (`POST`, 25 MiB, allowlisted types), the browser sends the file, and
`POST /{chat_id}/messages/` names it in `attachment_ids` (pending upload of the author in this chat,
object present with the signed size, checked with a `HEAD`; a message with files may have an empty
`content`). Members download through a presigned `GET` (`GET /{attachment_id}/`,
`Content-Disposition: attachment` with an RFC 5987 name), never a pending file nor one of a deleted
message. `MessageModule::with_storage` gets the storage of the ELearning module (same bucket);
without it the routes answer `503` after the membership check.

**ELearning** (`crates/elearning`): `/api/v1/formations/**` is unchanged, its
search is `/api/v1/formations/search`, and its administration routes left `/api/v1/admin/` to Core:
they are `/api/v1/admin/elearning/{formations,stats,users}/…`, a scope mounted before Core's
`/admin`. `elearning_api::ElearningModule` holds the module's state and its file storage (crate
`crates/storage`, `object_storage::FileStorage`, shared with the attachments of the messages:
`S3_BUCKET`, `S3_REGION`, `S3_ENDPOINT`, `S3_ACCESS_KEY`, `S3_SECRET_KEY`, `S3_PRESIGN_TTL_SECS`:
required, the API refuses to start without them). Course files never transit through the API: an
administrator gets a presigned `PUT` URL from `POST /api/v1/admin/elearning/uploads/` (pdf / video,
type and size signed, key `formations/<type>/<uuid>/<name>`), the browser sends the file, and the
formation names the key as the content's `upload_key` (the API checks the object exists with a
`HEAD`). The stacks use throwaway credentials; the integration stack points the API at a fake S3
(`s3mock`) so that the collection uploads and reads a real file. Its `AdminMiddleware` reads the state of the application, so
`tests/routing_test.rs` gives one. A k6 module may export `readBudgets` / `writeBudgets` for the operations that need a
budget of their own.
Written reviews (MAIR-1433): `GET` / `POST /api/v1/formations/{formation_id}/reviews/` read and publish the
optional `course_ratings.comment` next to the rating (same rules as the rating: enrolled `403`, completed
`409`; reading needs the enrolment); the review's id is its author's account id, and the author name is read from
`users`.

**Core** (`crates/core`): users, the sessions of a signed-in agent, roles, groups, resource access
and their administration (the sign-in routes live in the authentication API, see above). The
erasure of an account (`POST /api/v1/admin/users/{userId}/erase`) is run by the compliance service of
the instance (`Compliance_API`): the route checks the request (`fn_erasure_refusal`, read-only, so a
refused or unknown account never reaches the service and keeps its Resend contact), then
`core_api::compliance_client::ComplianceErasure` calls `POST {COMPLIANCE_API_URL}/api/v1/erasures/{id}`
with `X-Internal-Token: {COMPLIANCE_API_TOKEN}`; the service runs Resend, `anonymize_user()`, S3, Redis
and the backup key, and this API publishes to the revocation list the sessions `anonymize_user()`
closed. `200` once the account is anonymized (`pending_steps` lists the steps outside the database the
service still retries), `202` while an earlier step blocks the anonymization, `502` when the service
does not answer. Both variables are **required** (`CoreModule::start()` refuses to start without
them); every stack runs the published `ghcr.io/mairie360/compliance-api:${UPSTREAM_TAG:-dev}` as
`compliance` (role `compliance_api`, scheduled scan off) with its `compliance-ready` sidecar, and
`test_secrets.sh` generates the secret both get (`tests/mair_1314_compliance_stacks.rs`). The cargo
tests stand for the service with `tests/common/compliance.rs`. The
routes of the module keep their paths (`/sessions`, `/user`, `/groups`, `/roles`, `/ressources`, `/admin`); its
search is `/api/v1/user/search`. `core_api::CoreModule::start` only reads its configuration
(e-mails through Resend, `AUTH_API_URL` / `INTERNAL_API_TOKEN`, `COMPLIANCE_API_URL` /
`COMPLIANCE_API_TOKEN`, `RATE_LIMIT_ENABLED`,
`TOTP_ENCRYPTION_KEY`, `WEBAUTHN_RP_ID` / `WEBAUTHN_RP_ORIGIN`) and registers its own types in the
application; it starts no background task. Every route of the module is behind the JWT gate.

- **Groups**: `GET /api/v1/groups/` answers the caller's own groups, whatever their role; `GET /api/v1/admin/groups/`
  (MAIR-1508) lists every group of the platform and is refused (`403`) to anyone but an administrator, the mayor
  included. An administrator then manages any group through `/api/v1/groups/{group_id}/…` without being a member
  (`read_all` / `update_all` on `groups`).
- **Session check**: every module trusts the lib's `JwtMiddleware`, which reads the state of the
  session in Redis and asks the database only when Redis has no answer (key missing or Redis down).
  The server does not wrap Core's former `session_guard` (a database check on every request); the
  guard and its tests are still in the crate, unused by the server.
- **Rate limits**: see "Rate limiting" below; the password and second-factor routes also keep the
  limits Core applies itself per user (`core_api::rate_limit`).
- **Stacks**: a fake Resend (WireMock, `tests/fake-resend/`) and the authentication API (`auth`)
  in every stack, and in the integration stack a `jwt-signer` (`tests/postman/jwt-signer.js`)
  that signs the JWTs the `Core` folder of the collection forges for the accounts it creates; that
  folder carries its own pre-request script. The journeys of that folder that need a real session
  sign in on the authentication API (`{{authBaseUrl}}`): only the steps a later request depends on,
  the sign-in routes themselves are tested by the collection of `Auth_API`. k6: `k6/core.js`
  signs its throwaway accounts in on `AUTH_URL` and declares two `coverageSets` (the GDPR exports
  at a low rate, the second-factor policy alone at the end), which `load-test.js` keeps out of the
  reads and writes. `tests/k6_coverage_test.rs` fails in `cargo test` when an operation of the
  contract has no k6 handler, or two.

**Notification** (`crates/notification`, epic MAIR-1392): the notifications of the agents (table
`notifications`, Database MAIR-1393), under `/api/v1/notifications/`: the paginated list (newest
first, `limit` 1-100, cursor `before`), the unread count, consuming one or all (a consumed
notification is deleted) and the stream `/notifications/ws` (one frame per new notification or new
count, the same socket code as the chats: crate `crates/realtime_delivery`, shared with Message, and
a Redis relay on the channel `<role>:notifications`, so a notification written on one pod reaches a
socket held by another). A client that reconnects reads the list again: the stream carries nothing
missed.

- **Every action that notifies goes through `notification::emit`** (or `emit_all`), never an
  `INSERT INTO notifications` of its own: `emit(tx, input)` runs in the transaction of the action
  (a rolled-back action leaves no notification), never notifies the author, skips an archived or
  suspended account and a type the recipient turned off (`user_notification_settings`), and
  decides whether the notification is e-mailed. It answers an `Emitted` (`#[must_use]`) that the
  handler hands to `notification::publish(hub, emitted)` **after** the commit, for the stream.
  Types and their targets (`NotificationInput::*`): `mention` (Message, post and edit of a
  message), `task_assigned` (Project, creation of a task and change of its assignee),
  `event_invited` (Calendar, creation of an event and added participant), `training_reminder`
  (ELearning, `POST …/reminders/`), `login_alert` (written by the module itself from the
  stolen-session alerts the authentication API queues, every `NOTIFICATION_ALERT_INTERVAL_SECONDS`,
  default 15; never e-mailed: the authentication API sends its own e-mail). A target carries ids
  and a title, never a body; `notification::model::link_path` is the link of each kind (the BFF
  builds the same ones). A new type: a variant of `NotificationType`, its constructor, its sentence
  and link, its e-mail template, the `CHECK` of the table in Database, and the BFF and front.
- **E-mails** (MAIR-1397): the mailer of the module sends the `pending` notifications, one e-mail
  each (templates `notification-mention`, `notification-task-assigned`, `notification-event-invited`,
  `notification-training-reminder`: the type names are hyphenated; `login_alert` is never e-mailed) or, with `email_frequency` `hourly` / `daily`, one digest
  (`notification-digest`) of those not consumed meanwhile; a refused e-mail is retried
  `MAX_ATTEMPTS` times, then left `failed`. It needs `APP_PUBLIC_URL` (base of the links, the front)
  and the Resend configuration; without them it does not start and says so. The templates must be
  published in Resend before a deployment. `NOTIFICATION_EMAIL_INTERVAL_SECONDS` (default 30).
  Resend inserts the variables unescaped in the HTML: `<` and `>` are removed from every one of them
  when they are handed to Resend (`NotificationEmail::variables()`, and `AccountEmails::send` for the
  e-mails of Core), never escaped, `SUMMARY` being the subject too (MAIR-1509).
- **Purge**: every hour, `fn_purge_notifications()` deletes the read ones and those past 90 days.
- Tests: `crates/notification/tests/notifications.rs` (emit, routes, stream, two pods, e-mails,
  purge, sign-in alerts) and `tests/mair_1396_notification_types.rs` (one notification per type
  through the real routes of each module).

**ZAP and k6 run one module at a time**, to keep the memory of a run low. `tests/modules.json`
maps each module (`server` for the probes and the global search, `core`, `project`, `calendar`,
`message`, `elearning`, `notification`) to its path prefixes, the longest prefix winning.

- `tests/modules.json` is the only list of modules: `scripts/modules.sh` (sourced by both scripts)
  reads its keys in file order and picks the modules of a run: `TEST_MODULES` (commas or spaces,
  `all` = every module), else the script's own `SECURITY_MODULES` / `PERF_MODULES` (kept for local
  use), else every module; an unknown name fails before anything is built.
  `scripts/test-modules.sh <zap|k6>` prints the same list, one per line (MAIR-1406): the staging
  promotion of mairie360/CICD runs one ZAP and one k6 job per module with `TEST_MODULES=<module>`.
- `security_test.sh` loops over the modules: a fresh stack (`down -v` before and after)
  per module and a ZAP scan of the contract narrowed to it (`tests/zap/scan_module.sh` and
  `module_spec.py`, mounted in the ZAP container; the coverage hook reads the same narrowed file).
- `performance_test.sh` loops the same way: a fresh stack seeded with
  `init-test.sql` and `init-perf/<module>.sql`, then k6 with `K6_MODULE=<module>`, which keeps the
  handlers, fixtures and scenarios of that module and checks the coverage against its operations.
  Without `K6_MODULE` k6 runs every module together (stress runs by hand).
- A script fails when one module fails, and names the failed modules at the end.
- `tests/mair_1233_module_runs.rs` checks that every path of the contract belongs to one module,
  that each module has its seed, and that a k6 file only handles routes of its module;
  `tests/mair_1406_parallel_module_gates.rs` checks the list of `test-modules.sh`, the selection
  and, with a stub `docker`, that `TEST_MODULES=<module>` starts exactly that module. Adding a
  module: a line in `tests/modules.json`, `init-perf/<module>.sql` and `k6/<module>.js`.

**Rate limiting** (`src/rate_limit.rs`): there is no budget shared by every route. A caller (the
user, or the address of an anonymous caller) has one budget **per route**, a route being a method
and a path whose ids are replaced by `{}` (`GET /api/v1/projects/{}/tasks/{}/`). Every route gets
the default budget (`RATE_LIMIT_PER_SECOND`, default 20, bursts of `RATE_LIMIT_BURST`, default 50;
`0` disables the limiter, which the load, scan and replay stacks do), and `ROUTE_BUDGETS` gives a
route a budget of its own when its needs differ (costly or sensitive routes are tighter, searches
somewhat tighter, the chat routes the fronts poll looser): add a line there with the reason;
`tests/mair_1233_modules_test.rs` refuses a budget whose route is not in the contract. The contract
documents the `429` on every protected operation that does not document its own.

**Global search** (`src/endpoints/v1/search.rs`): `GET /api/v1/search` asks the search of every
module at once (`<module>::endpoints::v1::search::endpoint::search_items`, each on the state of its
module), merges the items (titles starting with the term first, then the most recent) and bounds
the whole answer by `limit`. A module that cannot search does not fail the others: the answer is
still `200` and `failed_modules` names it, so the client can tell the list is partial; only when
every module fails is the answer `500`. Each module keeps its own search under its domain.

The contract is merged as JSON (`swagger.rs::ApiDoc::openapi()` returns a `serde_json::Value`): a
schema two modules define differently under one name is renamed after its module in each of them
(`MessageUser`, `ProjectUser`) and every `$ref` follows; schemas that are identical or unique keep
their name.

Every former API documented a `global_search` operation and `GlobalSearch*` schemas of its own
shape: a module names them after itself in the merged contract (`#[schema(as = CalendarSearchItem)]`,
`operation_id = "search_calendar"`); `tests/mair_1233_modules_test.rs` refuses a duplicate
`operationId`.

Shared test accounts (`init-test.sql`): user 1 Admin, users 2 and 3 plain `User`, user 4
`Responsable` (`jwt_responsable` in newman, `RESPONSABLE_ID` in k6). A module whose former API
seeded the same ids with other roles is remapped to these when it is taken over (Calendar's
Responsable was user 3). The k6 handlers live in `k6/<module>.js` and are composed by
`load-test.js`; the GDPR marker, journey and erase steps of a module are appended to the shared
`gdpr-*.yaml` files.

## PDF documents (epic MAIR-1263)

The PDF documents (today the training attestation of `crates/elearning`, `certificate/mod.rs`)
are rendered by `crates/documents` from Typst templates (Typst `=0.15.1`, pinned: the templates
and `document-check` depend on it). The templates live in `mairie360/Templates` (docs there:
`docs/en/templates.md`, `docs/fr/modeles.md`), are published as one archive
`templates/bundle.tar.gz` to the bucket of each environment, and the API reads it:

- `documents::DocumentEngine` loads the bundle at startup (`STARTUP_LOAD_TIMEOUT`, 15 s), keeps
  it in memory and refreshes it every `DOCUMENT_TEMPLATES_REFRESH_SECS` (300, at least 10), only
  when the ETag changed. Never a bucket read per request. Each template of a new bundle is checked
  (example against schema, compilation of the example and of the API's sample data, the
  `Contract` of the module); a refused template keeps the previous one, a failed refresh keeps
  everything.
- Fallback: `crates/documents/embedded/` is a copy of the templates built into the binary; the
  API starts with it and serves it while the bucket has no valid version (no `503`). Keep it in
  step with `mairie360/Templates` when a template change matters before a publication.
- Data are checked against `schema.json` before every render; a mismatch is a `500` logged with
  the JSON pointers only, never the values (MAIR-290). Values are text in the template, never
  Typst code; a template reads only its bundle (no package, no `today()`).
- Settings: `DOCUMENT_TEMPLATES_BUCKET` (unset: embedded copy only), `_ACCESS_KEY` / `_SECRET_KEY`
  (read-only key, required with a bucket: the API refuses to start without them),
  `_ENDPOINT` / `_REGION` (default `S3_ENDPOINT` / `S3_REGION`), `_OBJECT`, `_REFRESH_SECS`.
  Deploiment sets them (`global.templatesBucket`); the integration stack seeds the bundle into
  `s3mock` (`templates-seed`, built by `integration_test.sh`) and newman checks that the
  attestation comes from it (PDF creator `Mairie 360 - template attestation <version>`).
- A new document: a `documents::Contract` (name + sample data) in its module, listed in
  `src/documents.rs::contracts()`, its embedded copy, and the template in `mairie360/Templates`.
- `mairie360-api document-check <dir|archive> [--out dir]` (`src/document_check.rs`, a
  subcommand of the API binary so that Typst ships once) runs the same checks on a folder or an
  archive and writes previews; the CI of `mairie360/Templates` and its `scripts/preview.sh` run it
  from the image, so a template is checked with the API's Typst and contracts.

## Commands

Same aliases as the siblings (`.cargo/config.toml`): `cargo lint_check`, `cargo lint_fix`,
`cargo check_code` (clippy `-D warnings`), `cargo test` (Docker + GHCR pull access, testcontainers
via `mairie360_api_lib::test_setup::queries_setup::get_shared_db`), `cargo cov_test` (60 % line
gate, only `main.rs` and `lib.rs` excluded: handlers and validation count, test them), `cargo open_api`
(OpenAPI JSON on stdout).

Tests run the code as the API's own Postgres role, like in staging (MAIR-556). `get_shared_db()` hands back the
**superuser** URL of the shared testcontainer, for fixtures only (creating, seeding, granting a probe table); the
code under test (`AppState`, query views) connects with `tests/common::api_db_url()`, i.e. the lib's
`get_shared_db_as(API_DB_ROLE)` (`http_setup::test_app_state_as` for endpoint tests). A query outside the grants of
Database's `api_grants.sql` then fails the test with `permission denied` (SQLSTATE `42501`): add the grant there,
never connect the code under test as the superuser. `tests/db_role_test.rs` checks the role is the one in use, not
a superuser, and is refused a table it is not granted (pick one for the new API's role). The compose stacks connect
the API as its role too, and the authentication API as `auth_api` (`-D<role>_password` passed to
Liquibase for both); postgres, liquibase and the seeder keep the superuser.

Tests run in parallel (MAIR-1002): there is no `#[serial]`. The tests share the seeded database of
`get_shared_db()` and keep to rows of their own (unique markers). A test that depends on, or changes, what the
others see (a count of administrators, the whole `users` table, a sequence reset, a migration over every account)
takes a database of its own with `mairie360_api_lib::test_setup::isolated::isolated_db()`: a copy of the seeded
template (about 0.2 s), dropped when the guard is dropped, whose URLs are `db.url()` (superuser, fixtures) and
`db.url_as("<role>")`. `isolated_redis()` gives a Redis client with its own key prefix on one container shared by
the process. Only a test that sets a process environment variable keeps `#[serial(<group>)]`. The dependencies are
compiled with `opt-level = 3` (`[profile.dev.package."*"]`): the code of the crate stays in debug, which is what the
coverage measures, while argon2 and the TLS stack no longer dominate the run.

`tests/queries/mod.rs` is empty on purpose (MAIR-533): the `integration_test` binary has no test until the API gets its
first query view, and each view then adds a `mod <name>;` there with a test against the database. An empty binary proves
nothing; `routing_test.rs` fails when the contract has no operation, so a scaffold without routes cannot pass silently.

Access denials are tested, not assumed (MAIR-419): `tests/auth_gate_test.rs` checks the JWT gate in front of
`/api` (no token, forged, expired, malformed, unknown or archived account, percent-encoded path; an HS256 token or one without Core's audience since MAIR-680). The lib answers
`401` for a bad token and `404` for a well-signed token naming an unknown or archived account. Every new endpoint
adds its own negative tests next to the positive ones: non-admin on an admin route, another user reading /
modifying / deleting the resource, an id in the body that differs from the id in the URL.

End-to-end harnesses (what CI runs on `main` after the dev release; each spins up its own stack from a
standalone compose file, so env/image changes must be mirrored in all of them): `./integration_test.sh`
(`docker-compose-integration.yml`, newman replaying `tests/postman/collection.json` with
`tests/postman/environment.json`), `./security_test.sh` (ZAP), `./performance_test.sh` (k6). The
collection is a Postman v2.1 export; `integration_test.sh` signs its EdDSA JWTs with the run's key
(`test_secrets.sh`, the Postman sandbox cannot sign EdDSA) and the compose file passes them with `--env-var`:
`jwt_admin` for the seeded Admin, `jwt_agent` for user 2 from `init-test.sql`, plus `jwt_forged` (the `kid` of
the run, another key) and `jwt_expired`; the pre-request script only forges `jwt_hs256`, which must be refused (MAIR-680).
A new API only adds requests for its endpoints. `baseUrl` (this API) and `authBaseUrl` (the authentication API of
the stack) are overridden with `--env-var` by the compose file; the committed defaults target `localhost:3000`
and `localhost:3007`.

Split of the tests (MAIR-262), the same in every API: `cargo test` (unit and handler tests) validates the code,
newman validates that the running image works. A generated API's collection holds, for **every operation of its
spec**, the success case and one case per documented `400` / `401` / `403` / `404` / `409` / `412`, chained in
business journeys; `429` / `500` / `502` / `503` stay in the handler tests. Three collection-level scripts, kept
identical in every API collection (copy them from here or from a sibling, never fork them), back it:

- the collection pre-request loads `/api-docs/openapi.json` once, and the collection test checks every answer
  against it: documented operation, documented status, content type, and the JSON body against the response schema
  (`$ref`s inlined). A request opts out with `pm.variables.set('openapi_contract', 'skip')`, saying why: here, the
  `Auth` requests check the JWT gate on the bare `/api/v1/` scope, which documents no operation. **A generated API
  points them at one of its operations and drops the opt-out**. Here the script also leaves out every request sent
  to `authBaseUrl` (`sentToAuth`): the authentication API answers them, under its own contract, so they neither
  fail the check nor count in the coverage;
- `Every secured operation refuses a missing JWT` replays every `jwt`-secured operation of the spec without a token
  and expects a documented `401 text/plain`;
- `OpenAPI coverage`, the last request, fails when an operation has no success case or a documented status above was
  never answered, and when an entry of the collection variable `openapi_coverage_exceptions` (`"METHOD /path STATUS":
  "reason"`, `2xx` for the success) is no longer needed.

So a new endpoint fails the integration stack until the collection tests it.

**Pull request smoke (MAIR-1440).** `SMOKE=1 ./integration_test.sh` plays only the folders of `SMOKE_FOLDERS` (`Service`, the missing-JWT check, `Auth`, `Project`): newman gets them as `--folder` through `NEWMAN_FOLDER_ARGS` in `docker-compose-integration.yml`, and the WebSocket journey and the closing `OpenAPI coverage` request (which fails unless the whole collection ran) are left out. CICD's `pr_smoke` input (`Integration smoke` job of `APIs_cicd.yml`, from CICD v6.3.0) runs it on pull requests with an empty `IMAGE_REF`, so the script builds the PR's image. A smoke folder must set no variable another folder reads: `tests/mair_1440_pr_smoke.rs` checks it. Adding a folder to the subset means adding its name to `SMOKE_FOLDERS`. `endpoints::config` registers a
`PathConfig`: a path id that does not parse answers `400 text/plain` `Invalid path: ids are integers.` (actix answers
`404`), and `endpoints::headers::default_headers()` gives `text/plain; charset=utf-8` to the plain-text answers that
set no content type.

In those three stacks the API service is `image: ${IMAGE_REF}` (no `build:` block): CI sets `IMAGE_REF` to the
published `ghcr.io/mairie360/mairie360-api:dev-<sha>` image, and the scripts build `mairie360-api:local` from
`development.Dockerfile` when it is empty. That image is distroless (no shell, no curl), so readiness is a
`mairie360-ready` sidecar polling `/ready` that dependent services wait on (`service_completed_successfully`). Every
stack sets `API_DOCS_ENABLED=true` (shared `x-common-env` anchor): without it the API serves neither Swagger UI nor
`/api-docs/openapi.json`, which newman, ZAP and k6 read.

The ZAP scan is authenticated and blocking: `security-scan` waits for the `seeder`, injects `ADMIN_JWT`
(`sub=1`, an EdDSA token `security_test.sh` signs with the run's key, see `test_secrets.sh`) on every request
and fails on any alert not set to `IGNORE` / `OUTOFSCOPE` in `.zap/rules.tsv` (no `-I`; the file is the same in
every API). `-O http://<service>:<port>` is required, the spec's `servers` being unreachable from the ZAP
container. ZAP fuzzes every field from the spec examples, so an example that does not deserialize or a `500`
(value too long for its column, NUL byte, unmapped constraint violation) fails the job: fix the example or validate
the input, don't silence the alert. Do not reject `<` / `>` in free text to please ZAP (MAIR-426): a value echoed
in a JSON body served with `nosniff` is not an XSS, escaping is the front's job. If ZAP reports such a reflection,
set that rule to `IGNORE` in `.zap/rules.tsv` with the reason, in every API.

Both the ZAP and k6 stacks carry the OpenAPI coverage gate (MAIR-194) from mairie360/CICD `tests/`, available
as `cicd-repo/` (checked out by CI, cloned by the scripts at the pinned `cicd_version` otherwise, override with
`CICD_VERSION`; gitignored). ZAP runs with `--hook zap_hooks.py` and fails when an operation of the served spec was
never reached, or when an operation requiring `jwt` only got 401/403. The auth rule relies on the spec:
`endpoints/swagger.rs::SecurityAddon` declares the `jwt` bearer scheme (the name every API uses) at the top level
and marks every operation outside `/api/` public (`security: []`), mirroring `main.rs`.

Session tokens: the authentication API signs them with its Ed25519 key (`EdDSA`, `kid` = RFC 7638
thumbprint, `iss` `mairie360-core`, `aud` `mairie360`) and every module here checks them with the lib. This API
only needs `JWT_PUBLIC_KEY` (the public key, several `PUBLIC KEY` blocks during a rotation, `\n`-escaped line breaks
accepted): nothing signs a token at runtime, so it gets no `JWT_PRIVATE_KEY`; there is no `JWT_SECRET` and every
HS256 token is refused. The lib refuses to start with its committed test key. The `cargo test` tests sign their
tokens with the lib's test key pair (`tests/session_tokens/`).

- Every stack, the dev one included, takes its secrets from the shell: the `*_test.sh` scripts source
  `test_secrets.sh`, which generates per run a fresh key pair (the private key goes to the `auth` service alone),
  a `TOTP_ENCRYPTION_KEY` and an `INTERNAL_API_TOKEN` (both given to the two services), and signs the runners'
  tokens (`sign_jwt <sub> <role> <ttl> [key]`, `sign_jwt_file` for k6, whose WebCrypto cannot sign Ed25519: one Node process signs the whole file, MAIR-1489, so `node` is needed beside `openssl`). For
  the dev stack, `source ./test_secrets.sh` before `docker compose up --watch`. Nothing is committed: run the
  scripts rather than `docker compose up` on the test files.

`load-test.js` is built on `coverage.js`: one handler per operation (`"METHOD /path"`), k6 aborts at init
otherwise; the spec it reads is the one served by the image under test, saved into the `openapi-spec` volume by
`mairie360-ready`. Same shape as the five APIs (MAIR-195): the spec is split by HTTP method into a `reads` scenario
(GET, ramp up to 20 VUs, against fixtures created in `setup()` and removed in `teardown()`) and a `writes` scenario
(every other method, 2 VUs, each handler creating what it needs through `fixture()` and deleting it afterwards, so
handlers are order-independent; the Core fixtures that need a session sign in on the authentication API,
`AUTH_URL`), one `p(95)` threshold per `op` tag (200 ms reads, 500 ms writes) and
`http_req_failed < 1%`. k6 waits for the `seeder`, which runs with `ON_ERROR_STOP`. `load-test.js` sets `systemTags` without `url` and `name` (they carry path ids: 100 000+ series, 6 to 7 GiB, a k6 that
took CPU from the API on the shared 4 CPUs and made the p95 thresholds flaky); a threshold selects on `op` or `scenario`,
never on `url` / `name`. **Adding an endpoint = adding
its handler in `load-test.js`** (`readHandlers` or `writeHandlers`), nothing to do for ZAP. Seed in `init-test.sql`
the rows the spec's path examples point at (ZAP builds its requests from them) and only what the API cannot create.

Every leaf handler is mounted as `#[get("/")]` (etc.) inside its segment scope, so its URL ends with `/`: its
`#[utoipa::path]` must say `path = "/"` when the parent `doc.rs` nests it without a trailing slash, otherwise the
spec documents a URL actix answers `404` to. `tests/routing_test.rs` checks every published operation against the
mounted routes and catches it.


Personal data stays out of the logs (MAIR-290): `request_log::request_logger()` replaces actix's
`Logger::default()` (whose `%r` logs the query string), and a log describes an error by its type and
context, never by the value it received. `gdpr_marker_test.sh` (`gdpr-marker.yaml` +
`docker-compose-gdpr-marker.yml`, engine in mairie360/CICD `tests/gdpr/marker`, run by CICD's
`gdpr_marker` job on the staging image) plays a journey with a marker user and fails when one of its
values reaches a container log: each module replaces the two placeholder steps with its own flows,
deliberate errors included. The marker opens its session on the authentication API (`targets:` /
`target: auth` on the step): only the steps that give it a session, the sign-in errors are played by
the journey of `Auth_API`.
## Feature flags (MAIR-1461)

A feature can ship in the image without being switched on: images are promoted from dev to prod
without a rebuild, so the flags are read **at startup** from `FEATURE_FLAGS` (the lib's
`mairie360_api_lib::features`). `main.rs` builds `FeatureFlags::from_env()` once, logs the enabled
flags and registers them as `web::Data<FeatureFlags>` on the whole application, so every module
sees them without going through `ModuleStates`.

- Value: comma-separated flag names, or `*` for every flag; unset or empty = every flag off.
  Deploiment sets `*` in dev and staging and the validated list in prod; every compose stack sets
  `FEATURE_FLAGS: "*"` on the `mairie360` service (`tests/mair_1461_feature_flags.rs` checks it).
- Gating a route: wrap the feature's scope or resource with
  `mairie360_api_lib::features::feature_gate("<flag>")`, **inside** the `/api` scope (in the
  module's `scope()` / `mount`), e.g. `web::scope("/reports").wrap(feature_gate("monthly-reports"))`.
  While the flag is off it answers before the handler with exactly what actix answers for a path
  no route matches (an empty `404`, completed by `default_headers()` like any other); the JWT gate
  runs first, so a disabled feature cannot be told from a path the API does not serve (`401`
  without a valid token, the same `404` with one). A handler that only changes its behaviour reads
  `web::Data<FeatureFlags>` and asks `is_enabled("<flag>")`.
- A flag name is lowercase kebab-case and named after the feature, never a ticket number
  (`feature_gate` panics on an invalid name when the app is built), and it must be declared in
  Deploiment's `features.yaml`, or prod never turns it on.
- The routes of a disabled feature stay in the OpenAPI document; remove the flag (and the gate)
  once the feature is validated everywhere.

## Layout

- `src/main.rs` starts logs and traces with the lib's `init_telemetry`, builds `AppState` from `REDIS_URL` +
  `DB_*` (the Postgres URL goes through `database::pg_url::build_pg_url`, which percent-encodes user, password and database name), serves Swagger UI at
  `/swagger-ui/` and the spec at `/api-docs/openapi.json` (the ZAP scan target) only when `API_DOCS_ENABLED=true`
  (never in production: consumers use the published package), mounts the public probes and
  `endpoints::config` under `/api` wrapped in the lib's `JwtMiddleware` and, inside it, in `rate_limit_middleware` (per user: `RATE_LIMIT_PER_SECOND`, default 20, `0` disables it, `RATE_LIMIT_BURST`, default 50, `429` with `Retry-After`, counters per pod; the ZAP, k6 and GDPR stacks disable it; `RateLimitAddon` in `swagger.rs` documents the `429`). On a `429` the lib logs the limiter key at `warn` (`User(<internal id>)`, or the address of an anonymous caller): kept on purpose, a pseudonymous id lets operations spot who loops; logs are internal and short-lived.
- `src/endpoints/health.rs`: `GET /health` is the liveness probe (always `200 OK`, no dependency checked, so a
  Postgres outage does not restart every pod); `GET /ready` is the readiness probe (`SELECT 1` through
  `database::ping` and a Redis read, 2 s timeout each, `503 not ready: <deps>` otherwise). Point Kubernetes'
  `livenessProbe` at the first and `readinessProbe` at the second. At startup `main.rs` waits for Postgres
  (`health::wait_for_postgres`, 10 tries about 30 s in all) and exits with an error when it never answers: the lib
  would otherwise start without a pool and answer `500` to everything (MAIR-423). Since `mairie360_api_lib` 3.0
`AppState::new` itself panics when Postgres stays unreachable for `DB_CONNECT_TIMEOUT` seconds, so a state cannot
be built on an unreachable database (`tests/health_test.rs::startup_refuses_an_unreachable_postgres`). Redis stays optional at startup
  (the cache degrades to Postgres), `/ready` still reports it.
- `src/endpoints/` mirrors the URL path: each node has `mod.rs` (`config()`), and leaves have
  `endpoint.rs` (handler + `trigger_*` + error enum implementing `ResponseError` and
  `From<ApiLibError>`), `view.rs` (DTOs, private fields + getters) and `doc.rs` (utoipa), nested
  up to `endpoints/swagger.rs::ApiDoc` (prefix `/api/v1`).
- `src/endpoints/validation.rs`: request views with text fields implement `Validate` (length matching the
  Postgres column, no control character; `<`, `>` and `&` are legitimate text) and handlers extract them with
  `ValidatedJson` / `ValidatedQuery` instead of `web::Json` / `web::Query`, which answer `400` naming the field.
  Map the lib's `DbError::ForeignKeyViolation` / `UniqueViolation` to `4xx`, never `500`: call
  `endpoints::db_error::classify_db_error("<resource>/<op>", &e)` and map each `DbFailure` (`NotFound`, `Conflict`,
  `InvalidReference`, `Internal`) to a variant of the handler's error enum. Never `.map_err(|_| ...)`: the
  helper logs the cause, `Internal` at `error` (MAIR-421).
- Logs go through `tracing`, set up by the lib's `init_telemetry` (see "Logs and observability" below), which
  also carries actix's request log. No `println!` / `eprintln!` in new code. Responses carry
  `X-Content-Type-Options: nosniff` (`DefaultHeaders` in `main.rs`).
- Ids: path and body ids are `u64` in the API and `INT4` in Postgres. Convert with the lib's `id_to_sql` /
  `id_from_sql` (or `i32::try_from` answering `400`), never `as i32`: `2^32 + 1` would wrap to `1` and alias
  another row (MAIR-422). `lib.rs` and `main.rs` deny `clippy::cast_possible_truncation`, `cast_possible_wrap`
  and `cast_sign_loss`, so `cargo check_code` refuses the cast; do not silence them.
- Lists are bounded (MAIR-425): a list route takes `endpoints::pagination::PageParams` (`limit` 1-500, default
  100, `offset`) and runs `LIMIT` / `OFFSET` from `page()`, answering the page plus `total`; a feed that grows
  forever (messages, history) pages by cursor instead; a time-range query caps the width of the range. Rate
  limiting is not done per API: every call comes from a BFF, so a per-IP limit here would throttle all users at
  once. It belongs to the ingress / BFF layer.
- `src/database/<resource>/<op>/view.rs`: query views implementing `ApiRequestDto`, run through
  `state.get_smart_db()`. `fetch_one`/`fetch_all` SQL must return one JSON column
  (`SELECT to_jsonb(t) FROM (...) t`).
- A write spanning several queries, and an access check followed by the action it guards, runs in one
  transaction (MAIR-420): `let mut tx = state.get_smart_db().begin().await?;`, the queries on `tx`, then
  `tx.commit().await?`. An early `?` drops `tx` and rolls back what already ran; never compensate by hand with a
  `DELETE` whose error is ignored. A single CTE statement is fine too. `tests/transaction_test.rs` is the example.

## Skeleton served by the lib (MAIR-1245)

The template code this API shared with the authentication API now lives in `mairie360_api_lib`;
the modules keep thin re-exports so that call sites and tests do not change. In the server:
`endpoints::headers::default_headers` (lib `headers`, also re-exported by every `crates/<module>`),
`database::pg_url::build_pg_url` (the API keeps `api_pg_url` and its `SESSION_OPTIONS`),
`database::ping::PingQueryView`, `request_log::request_logger` and the whole of
`endpoints::validation`. In `crates/core` (the copies it shared with Auth_API): `endpoints::db_error`
(lib `database::db_failure`), `database::ids`, `passwords`, `client_ip`, `endpoints::ready`'s
`PingQueryView` and the generic part of `endpoints::validation`. A change to one of them goes to
API_lib. The server's own `endpoints::db_error::classify_db_error` and the other modules'
`validation.rs` still differ from the lib and stay local.

## Logs and observability (MAIR-503)

Logs and traces come from `mairie360_api_lib::logging::telemetry` (feature `otel`), shared by every API: `main.rs`
only calls `init_telemetry("mairie360-api")` first
thing and keeps the guard until exit. Read the lib for the details.

- Logs on stdout in the format of every API: coloured text (`RUST_LOG`, default `info`), one JSON object per line
  with `LOG_FORMAT=json`. The request root span is hidden from them (it holds the client address and query string).
- Traces over OTLP/HTTP, opt-in: nothing is exported unless `OTEL_EXPORTER_OTLP_ENDPOINT` (or
  `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT`) is set, `OTEL_SDK_DISABLED=true` forces it off, a failing exporter is
  logged and never stops the API. The endpoint is an agent relaying to Scaleway Cockpit (OTel Collector or Grafana
  Alloy, e.g. `http://alloy:4318`); `OTEL_SERVICE_NAME` defaults to the name given to `init_telemetry`. The
  commented block of `docker-compose.yml` shows the variables.
- `main.rs` wraps the app in the lib's `TracingLogger` next to the request log (`middleware::Logger`, kept), so
  requests refused by `JwtMiddleware` get a span too. Root spans are named `<METHOD> <route pattern>` and continue
  an incoming `traceparent`. The SQL appears as span **events** (`db.statement` with `$n` placeholders, never the
  values). The lib's `Redact` drops `http.client_ip` and the query string before export: build test providers with
  `telemetry::tracer_provider`, never `SdkTracerProvider::builder()`.
- Never add `opentelemetry*` / `tracing-actix-web` / `tracing-opentelemetry` to `Cargo.toml`: use the lib's
  re-exports (`telemetry::opentelemetry`, `telemetry::opentelemetry_sdk`), its versions are coupled.
  `tracing-subscriber` is only a dev-dependency, for the test subscriber.
- `tests/telemetry_test.rs` asserts the span of a request through `TracingLogger` and the JWT gate (status, route,
  continued trace id, no query string, no client address) and of a `401`. A new API points it at one of its routes
  and also checks the SQL events (see Project API's `tests/endpoints/telemetry.rs`); the redaction of logs and spans
  is tested in the lib.

## CI and Renovate

`.github/workflows/cicd.yml` calls `mairie360/CICD` `APIs_cicd.yml` on pull requests (lint, build, tests) and
on pushes to `main` (plus releases and the three stacks). Its `integration_tests`,
`integration_and_security` and `performance_isolated` jobs run the three `*_test.sh` scripts with
`IMAGE_REF` set to the `dev-<sha>` image published by `release-dev`; no Postman variable or secret is needed. `renovate.json` is the standard
configuration of the APIs (org preset plus the `cicd_version` custom manager).

`auto-approve.yml` calls the reusable auto-approval of mairie360/CICD (same tag on `uses:` and `cicd_version`), which approves a Renovate PR only while Renovate alone wrote and pushed it and takes the approval back after any other push; `pull-requests: write` only (`tests/mair_685_auto_approve.rs`). Both `Dockerfile`s pin their base
images by digest (`tests/dockerfile_test.rs` enforces it) and build with `--locked`; the production one builds
the dependencies in their own cached layer first (MAIR-427). Every advisory ignored in `.cargo/audit.toml` carries
a comment saying why it does not apply and when to drop it: no bare ignore, and a patched version is taken with
`cargo update -p <crate>` rather than ignored.

## Pull request reviewers

Every PR requests a review from the whole team, minus its author: `CarolinHugo`, `LAURETbenjamin`, `MathTek` and `Quentintnrl` (`gh pr create … --reviewer CarolinHugo,LAURETbenjamin,MathTek`). `.github/CODEOWNERS` makes GitHub request them automatically as well.

## Postgres pool settings (MAIR-565)

`mairie360_api_lib`'s `Database` (since 3.4.0) reads three optional env vars through `DbPoolConfig::from_env`:
`DB_POOL_MIN_CONNECTIONS` (default 1, sqlx's was 0: the API keeps one connection open, so the first request after a
pause no longer reconnects), `DB_POOL_MAX_CONNECTIONS` (default 10) and `DB_POOL_IDLE_TIMEOUT_SECS` (default 600). An
invalid value falls back to its default with a `warn!`. Per-instance values are set by the `Deploiment` chart
(`APIs.dbPool`); the compose stacks set none and use the defaults. Nothing to wire here: the lib does it.
