# Identity and privacy

> An account here is pseudonymous, not anonymous. The server can tell that the
> same subject came back, and it never asks who that subject is. It cannot
> promise that nobody could work that out: what a subject studies, when, and
> what they choose to keep is stored under that id, and the machinery in front
> of the server sees network addresses.

The design goal is that the server never needs to know who a subject is. The
client holds the secret: a passkey, whose private key never leaves the person's
authenticator. The server asks for nothing that names a person (no name, email,
phone number or biometric), and holds what it needs to recognise a returning
subject, to keep one client from starving another, and to run the study
features that subject turns on. The code is built so that nothing it stores or
logs names a person.

The owner's deployment: on their home network, the owner is the only person
who signs in, and this server is their own store, as private as their phone
(paulgsc/some-ui#2174). Nothing below is relaxed for it, since anything on that
network can reach the box, and what "What is still exposed" lists is unchanged.
What served strangers rather than the owner is being removed. #510 closed
sign-up once the owner's account exists and made that account the operator and
the mailbox's subject with no id copied from a log line ("The owner's account").
Invariant 17's sharing choice is gone (paulgsc/some-ui#2182, HF8): a paired
phone sends everything it keeps, and home refuses nothing as stopped. What #510
left to the owner's decision is said where it applies: the unauthenticated
surfaces (`tabs`, `mood_events`, `/utter`; "What is still exposed"), and whether
an account deletion should first make a durable copy (invariants 9 and 22).

That is a statement about what the code asks for. It is not a promise about
what people choose to send it (a kept shelf item or a captured page can say
anything), and it says nothing about what sits outside this process: the
reverse proxy, the container log driver, the push services and the passkey
provider. "What is still exposed" lists each, stated rather than assumed.

This document says who owns identity in `file_host`, lists the invariants that
hold, names where each one is enforced and what it does *not* prove, and ends
with what is still exposed.

---

## Who owns "who is calling"

There are four handles on a request. Exactly one of them is an identity.

| Handle | What it is | Identity? |
|---|---|---|
| `subject::SubjectId` | The subject a request acts for. Decided in one place, the extractor in `subject.rs`, from the request's session: a passkey sign-in's cookie, or a paired phone's bearer token. | **Yes, the only one.** |
| `net::PeerKey` | A keyed, daily-rotating hash of the peer's address. Used by the rate limiter for fairness, and named in log lines. | No |
| `net::AdmissionKey` | The same keyed hash over a secret that lives as long as the process. Used for WebSocket admission accounting and as the HTTP rate limiter's key, so neither resets at midnight. **Never logged.** | No |
| `ws_connection::ClientId` | `probe:` / `proxy:<PeerKey>` / `direct:<PeerKey>`. Groups WebSocket connections for metric labels. | No |

Until #372 there were three identities and none had an owner. The rate limiter
keyed on the raw IP. The WebSocket layer built its own `ClientId` from IP plus a
user-agent hash, and believed a client-supplied `X-Client-ID` header, which it
labelled `auth`. Nothing authenticated that header, and no client sent it.

### The `PeerKey`

`net.rs` is the only code that sees a peer address:

- **Keyed.** The digest is `SHA-256(secret || address)`, where `secret` is 32
  random bytes that exist only in this process's memory. The IPv4 space is small
  enough to hash exhaustively, so an unkeyed hash would just be the address with
  extra steps.
- **Rotated daily, to a fresh secret.** At each UTC day boundary the secret is
  replaced with new random bytes, not derived from the old ones. Once a day's
  secret is dropped, nothing can recompute that day's keys, including a later
  memory dump of the process. A key in yesterday's logs can no longer be tied to
  an address.
- **A second, process-stable key for accounting that outlives a day.** A
  WebSocket held open across midnight keeps its admission permit. If the next
  connection from the same address were counted under the new day's
  `PeerKey`, it would get a fresh per-client allowance, and a client could
  stack connections up to the global limit by outlasting rotations. So
  `ConnectionGuard` counts under an `AdmissionKey` instead. Because it doesn't
  rotate, it would link a client across days if it ever reached a log line,
  so it can't: it has no `Display`, its `Debug` is redacted, and
  `ConnectionGuard` logs no client key at all. It lives only in memory, and is
  gone with the process.
- **Not an identity.** The first `X-Forwarded-For` hop is client-controlled.
  Forging it buys a caller a different fairness bucket and nothing else, which is
  only acceptable because nothing treats a `PeerKey` as "who".
- **Behind a trusted proxy, the address it forwarded.** On home every client
  reaches `file_host` through Caddy, so the socket's peer is Caddy for all of
  them. `net::Peer` keys a request from a peer listed in `TRUSTED_PROXIES` by
  the nearest `X-Forwarded-For` hop that is not itself a trusted proxy, walking
  from the right (each proxy appends what it heard from, so only the hops ours
  added are believed); from any other peer, by the peer, header ignored. A hop
  that does not parse falls back to the proxy, never to a fresh key. The
  forwarded address goes through the same keyed hash and never leaves `net.rs`.
  Whoever is trusted can name any bucket, so home trusts one address, not a
  range: `TRUSTED_PROXIES=gateway`, this container's default gateway, which is
  where the host's processes (Caddy among them) reach its published port from.
  Another container on the shared network, or a LAN host, is its own address,
  header ignored. An IPv6 address is keyed by its /64, so one device cannot
  rotate into fresh buckets. The `/ws` route's own `ClientId` label still
  reads the first hop from anyone, as before; it groups metrics, not buckets.

### The seam

`SubjectId::from_request_parts` is where a request's session becomes a subject,
whether the session arrived as the cookie or as a paired phone's
`Authorization: Bearer`, and a request without a live session is refused with
`401`. There is no fallback subject. Passkey auth changed that one function body; no subject-scoped
handler, repository or route path changed with it.

---

## Passkey auth

A passkey is the only way in. There is no email, password, magic link, social
login or recovery code, so there is no contact detail or shared secret to store,
leak or recover with. Losing every copy of every passkey loses the account; that
is the cost of holding nothing that could recover it.

Passkey sign-in is on unless `AUTH_ENABLED=false`, and while it is on, the
server refuses to start without `WEBAUTHN_RP_ID` and `WEBAUTHN_ORIGINS`. It
used to boot without them and log a warning, so the only symptom was every
sign-in failing with "Passkey sign-in isn't set up on this server yet".
`AUTH_ENABLED=false` runs with nobody able to sign in: every ceremony answers
`503` and every subject-scoped route `401`.

### What an account is

| Stored | Where | What it is |
|---|---|---|
| Subject id | `account.subject_id` | `subject-` and 32 random hex digits, minted by `subject.rs`. The key of every per-person row. |
| User handle | `account.user_handle` | The WebAuthn `user.id`: 16 random bytes. The only thing an authenticator returns on a sign-in that names no account. |
| Pairing scope | `account.pairing_scope` | 16 random bytes, set when the account's first phone pairs and never changed, answered on `/auth/pairing/finish` as `account` ("Pairing a phone"). Neither a time nor derived from the subject id or the user handle. |
| Passkeys | `passkey` | Credential id, public key, signature counter and backup flags. At most 16 per account. |
| Sessions | `auth_session` | SHA-256 of each session token (a paired phone's over a fixed prefix too), its subject, when it expires, and its `kind` (`browser` or `phone`). A phone's row also holds a random `pairing_id`, the UTC day it paired (`paired_on`), and the name the owner typed for it, if any (`label`). At most 32 browser sessions and 16 paired phones per account. |
| Desk | `desk_session` | SHA-256 of the desk's token over a prefix of its own, its subject and when it expires. One per account. No day it paired, no last-used time and no name ("Pairing the desk"). |

Nothing records when an account or a passkey was made or last used, or when
any session was last used. The one creation time stored is the day a phone
paired ("Pairing a phone"). The per-day cap on new accounts is counted in
memory for the same reason.

Every new account gets a random subject id, the owner's included.

### The owner's account

**The owner's account is the only account, when exactly one exists**
(`auth::owner`). It is not in the id, not in the environment and not in a log
line. It is the operator ("Who is an operator") and whose copy the Jobs mailbox
poller keeps (invariant 19), read from the `account` table at each use: the
owner registers after the box boots and is served without a restart, and
deleting the account un-owns the box the same moment. "The only account"
rather than "the first" because the auth tables keep no timeline (invariant
10): nothing records which account came first, SQLite's rowid is no order to
lean on, and defining the owner this way adds no column and no state outside
`account`, so it reads the same after a restart, a restored backup or a
`VACUUM`. It holds because sign-up closes once an account exists ("Who can make
an account"). A deployment that opens sign-up (`AUTH_OPEN_SIGNUP`) has no owner
by itself, and names its operator and mailbox subject in `OPERATOR_SUBJECTS`
and `MAILBOX_SUBJECT`, which override the owner's account whenever set.

The rows written before auth existed carry the placeholder subject
`subject-local`. The one-time claim that let a new account take them over
(`AUTH_LEGACY_CLAIM_TOKEN`, `/auth#claim=<token>`) was retired with #510, as
nothing still needed it: no account holds that subject, and those rows stay as
they are, under a subject nobody can sign in as, until the owner decides about
them.

### The ceremonies

Every ceremony is `…/start` then `…/finish`, with the challenge held in memory
between them (`auth::ceremony`: at most 10,000 open, five minutes each, taken
once).

- **Create an account** (`/auth/register/*`). Options ask for
  `attestation: "none"`, a discoverable credential (`residentKey: "required"`)
  and user verification. `user.name` and `user.displayName` are the fixed
  string `Some UI`, so no name travels to the authenticator or anything that
  syncs it.
- **Sign in** (`/auth/sign-in/*`). The options name no account
  (`allowCredentials` is empty). The browser lists the passkeys it holds for the
  site; the chosen one returns its user handle, which finds the account.
- **Add a passkey** (`/auth/passkeys/*`), signed in, for a device outside the
  first passkey's sync ecosystem.
- **Leave.** `/auth/sign-out` ends this session, `/auth/sign-out-everywhere`
  ends all of them, and `DELETE /auth/account` deletes the subject's rows from
  every table in `subject::SUBJECT_SCOPED_TABLES`, in one transaction. The
  deletion first waits for every write already in flight for a subject, and
  holds new ones off until it commits (`auth::DeletionLock`, held by
  `SubjectId` for the whole request and by the waker around each write). So a write resolved
  before the deletion is deleted with the rest, and one after it finds no
  session. Nothing in the subject tables references `account`, so the lock is
  what stops a write outliving its account.

### What deleting an account erases

`DELETE /auth/account` deletes the subject's rows from every table in
`subject::SUBJECT_SCOPED_TABLES`. Said to the person, those tables fall into
these kinds, and the Account screen (paulgsc/some-ui,
`apps/www/src/lib/auth/account-erases.ts`) names each one, and what stays,
above the button that deletes (invariant 22):

| Kind | Tables |
|---|---|
| Study sessions, and a receipt for each one the owner deleted: which and when, no more (invariant 45) | `sessions`, `session_deletion` |
| Saved shelf items | `learner_shelf` |
| Reminders and progress | `activity_outcome`, `engagement_charge`, `engagement_gate`, `intervention_log`, `presence_leases`, `push_subscriptions` |
| aph | `aph_entry`, `aph_settings` |
| The Jobs record | `jobs_event` |
| Telling the phone a morning run is in, or a reply waits | `jobs_notice_device`, `jobs_notice_sent` |
| Mailbox files home holds | `mailbox_item`, `mailbox_archive`, `mailbox_archive_answer` |
| Filed with home for the mailbox | `mailbox_outgoing`, `mailbox_handed`, `mailbox_transcript`, `mailbox_spoken`, `mailbox_leetype_log` |
| LeetType sessions | `leetype_session_event` |
| Studio's time log and friction reports | `studio_sitting_event`, `studio_friction` |
| Studio's ideas, their marks and the lists they pick from | `idea_revision`, `idea_answer`, `idea_furnishing`, `idea_set_aside`, `idea_list_mark` |
| Studio's finished videos, queued to be made | `studio_video_queued` |
| Korean's word sets and reading records | `korean_entry` |
| What the phone noted around each study session: its stops and why, how it was opened after, and the owner's answers at its end | `session_note` |
| Written reflections | `written_reflection` |
| Clock's records: what the owner told Clock, the shifts, events and notes they gave it, the plans it made, the tunes the owner decided, the modes they set, the routine steps they marked done or skipped, their answers to the changes Clock proposed, the next alarm their phone's clock will ring, which apps they had in front and for how long, the practices Clock offered them and when, and each version of their tree of modes, with the names they gave each | `clock_record` |
| Drama prompts | `drama_prompt` |
| Notes on the feeds' episodes | `episode_note` |
| Conversation essays' records: topics, points, podcast versions, flags, the green light, emotion notes and preview approvals | `conversation_event` |
| What home handed its render worker of each conversation version (the podcast, the video), with its feed and voice | `conversation_render` |
| A receipt for each conversation version withdrawn because a take it plays was deleted | `conversation_render_withdrawal` |
| Each YouTube link recorded for a conversation episode | `conversation_render_link` |
| A receipt for each step of a conversation episode let go | `conversation_render_deletion` |
| Hunches no Korean phrase did, as the owner typed or said them on KPLAY's shop | `phrase_hunch` |
| Voice notes, game bites included | `voice_note`, `voice_note_audio`, `voice_transcript`, `voice_transcript_word`, `voice_transcript_verdict`, `voice_note_attention`, `voice_note_hear_again_supersedes`, `voice_note_meaning`, `game_bite`, `bite_match`, `bite_mapping`, `studio_take_on_drive`, `voice_note_set_aside`, `voice_note_about`, `studio_take_move`, `voice_note_deletion`, `stage_want`, `voice_note_fast_track` |
| What the phone noted beside a soundbite or a LeetType spoken answer | `study_note` |
| Rust Rounds' rounds, weeks sent, card-era log, work spans and the work their desk measured | `rust_round`, `rust_week_sent`, `rust_week_draft`, `rust_week_final`, `rust_week_paste`, `rust_round_log`, `rust_work_span_event`, `rust_desk_stretch` |
| The account's paired desk | `desk_session` |
| The interview week: what the owner sent of each week (or of a real job step's mock session, paulgsc/some-ui#3844), a draft until its deadline and final at it | `interview_week_draft`, `interview_week_final` |
| Quickfire: every pick the owner made on a card (paulgsc/some-ui#4472) | `quickfire_pick` |
| Each time the owner marked a reading on home's web app read or saved, or took that back (paulgsc/some-ui#4684, #4692) | `reading_mark` |
| Rust Rounds' essay videos: their links and what was let go (their files on the drive go too: invariant 23) | `rust_essay_video_link`, `rust_essay_video_deletion` |
| A week of mock interview's essay videos: the same, for its essay (IW6; invariant 23) | `interview_essay_video_link`, `interview_essay_video_deletion` |
| Cards essays withdrawn because a take their spoken cards played was deleted: which, and that take's id (a public essay and its link are no one's and stay; invariant 23) | `cards_essay_video_deletion` |
| Cards essays of the owner's own: each `YouTube` link recorded for one, and which went and why (the essay itself goes with `mailbox_item`, its files on the drive by the tidy after; invariant 23) | `cards_essay_own_link`, `cards_essay_own_deletion` |
| How each recording ended | `app_event` |
| Each week's engagement report, as written for its video, and that video's links and what was let go (its files on the drive go too: invariant 34) | `report_week`, `report_video_link`, `report_video_deletion` |
| Sign-in | `account`, `passkey`, `auth_session` |
| How each paired phone last said it is running | `phone_running` |

A file home archived out of the mailbox goes with the account, and the person
is told so: once the mailbox has let a file go, `mailbox_archive` holds the
only copy of its bytes (invariant 21). What deleting does not reach is under
"What is still exposed", in "What deleting an account does not reach".

**What stays of Rust Rounds.** A round goes with the account, but each
program it held stays (`rust_round_source`), with what rustc did with it
(`rust_round_run`) and each time the runner was lost holding it
(`rust_round_drop`): a tutor's code and its output, shared by every round
or week that holds the same bytes, naming no one (invariant 28). Their times stay
too. `rust_round_source.queued_at` is when the first round holding the
program reached home (for a week kept before home could read it, the
first mailbox pass after the upgrade), so it still dates the deleted
account's first such round, to the millisecond, for whoever holds the database; `recorded_at` and
`dropped_at` date the pass that recorded it, a minute or so later. None is
served. The Account screen says the programs and what rustc printed stay.

### The session

A session is 32 random bytes, base64url in a `__Host-session` cookie:
`Path=/`, `HttpOnly`, `Secure`, `SameSite=Strict`. Only its SHA-256 is stored,
so a copy of the database opens no session. It lasts `AUTH_SESSION_DAYS` (30)
and slides: `GET /auth/session` past the halfway point renews it to a full term.
Renewal changes state, so it is held to the origin check below even though it
is a GET. A sibling page embedding the URL as an image learns nothing and
extends nothing.

`SameSite=Strict` keeps the cookie off cross-*site* requests, but a page on a
sibling subdomain is same-site, and its form posts carry the cookie. So every
state-changing, cookie-authenticated request is also held to an origin check
(`auth::csrf`, applied in `SubjectId`'s extractor and by `/auth/sign-out`):
`Sec-Fetch-Site: same-origin` passes, and otherwise the `Origin` must be in
`ALLOWED_ORIGINS` or `WEBAUTHN_ORIGINS`, or the request is refused with `403`.

The app reaches `file_host` through its own origin's `/api/file-host` proxy,
or in development on its published port: same-site but cross-origin, so the
app's transport sends `credentials: "include"` and the modules it calls use
the credentialed CORS allowlist. A session is created only if its account
still exists, in the same statement, so a sign-in racing an account deletion
gets no session rather than an orphan one.

### Pairing a phone

The Android app serves its pages from `https://localhost`, another site, so it
can neither hold the `SameSite=Strict` cookie nor run a passkey ceremony for
this relying party. It gets a session another way (`auth::pairing`):

1. A signed-in browser calls `POST /auth/pairing/start` and is shown a code:
   8 characters of Crockford base32 (40 bits), open for ten minutes. Asking
   again replaces the account's open code.
2. The person types it on the phone, which sends it to
   `POST /auth/pairing/finish` and is answered
   `{ token, expiresAt, phoneId, account }`.
3. The phone sends that token as `Authorization: Bearer`. A browser never
   attaches that header on its own, so it is no ambient credential.

A code is held in memory only, found by its SHA-256 and taken once, like a
ceremony; a restart drops the open ones, and so do account deletion and
sign-out everywhere. Both run under the exclusive hold against deletion,
and redeeming a code holds it from taking the code to making the session, so
a pairing in flight lands wholly before them (and is ended) or after them
(and finds no code). The phone's digest is taken over a fixed prefix and the
token (`SessionToken::hash`), so a phone's token sent as a cookie, or a
browser's sent as a bearer, finds no session.

**A phone's row says it is one** (some-ui#3092; the owner, 2026-11-17: "yes,
keep phone pairings past 32 and list them"). Until then no column said a
session was a phone's, and the per-account cap of 32 ended the session
closest to expiring on the 33rd sign-in, a phone's included, so a phone could
find home had forgotten it for no reason it could tell. Now `auth_session`
carries `kind` (`phone`), a random `pairing_id`, and `paired_on`, the UTC
day it paired (migration `20261117000100_add_pairing_to_auth_session`, which
supersedes, for phones only, the "deliberately absent" note in
`20260927000200_create_passkey_auth`; invariant 10). So:

- **The browser cap never ends a phone.** It counts and trims browser
  sessions only. A phone ends with `/auth/sign-out` sent with its token
  (unpairing), with `/auth/sign-out-everywhere`, when its owner signs it out
  from a browser (`DELETE /auth/phones/:id`), with the account, or when it
  expires. It expires and slides like any session: 30 days, renewed to a full
  term by `GET /auth/session` past halfway, with no cookie set (C492).
- **Phones have their own cap, 16, and a pairing past it is refused**
  (`409`), never evicted, like a passkey (C491): the code is used up, and the
  owner signs a phone out first. Rows per account stay bounded.
- **The owner lists them.** `GET /auth/phones`, a browser's passkey session
  only, answers each phone's `phoneId` (the `pairing_id`, base64url; random,
  never derived from the token or its hash), `pairedOn`, `renewedAt`,
  `expiresAt` and, once the phone has told, `running` (invariant 44). No token or hash is ever returned. `/auth/pairing/finish`
  answers the same `phoneId`, so the phone can show its own (C496).
- **Every phone an account pairs learns the same `account`**
  (paulgsc/some-ui#3197, C751). `/auth/pairing/finish` also answers
  `account`, the base64url of the account's `pairing_scope`: 16 random bytes
  set the first time a phone pairs with the account and the same for every
  pairing after (migration `20261119000400_add_pairing_scope_to_account`).
  A phone keeps what it knows home holds under it, so pairing again with the
  same account, after a reinstall whose backup leaves the pairing out, keeps
  that knowledge, and another home or another account starts fresh. It is
  random, never derived from the subject id or the user handle (invariant
  5's `SubjectId` stays inside home; invariant 8's user handle never leaves
  it), it names no person or device (invariant 7), and it goes with the
  account row (invariant 9). It is no credential: it opens nothing, and
  every request still needs the phone's token.
- **The owner names each phone** (the owner, 2026-11-17: "yes, let me name
  each phone too"). The name is only what the owner typed: an optional
  `label` sent with `/auth/pairing/finish` while pairing, or set later with
  `PATCH /auth/phones/:id` `{ label }` (a browser's passkey session only;
  `null` clears it, as does a blank name; a body without `label` is
  refused) (C498). It is trimmed, at most 40 characters, and refused
  (`422`) if it holds a control or line-separator character, a bidi mark,
  embedding, override or isolate, or a zero-width space: each could make one
  name read as another. The zero-width joiner and non-joiner stay allowed,
  since emoji and scripts such as Persian need them in ordinary words.
  The server cannot tell a typed name from one the phone filled in, so on
  `/auth/pairing/finish` "only what the owner typed" is a promise the phone
  app keeps: it never prefills a name. Nothing is read off the device to
  suggest or fill one: a `User-Agent` is barred (invariant 3)
  and a device model would break invariant 7. Whatever the owner types is
  free text, so it may say more than a random id would; "What is still
  exposed" covers what free text can hold.
- **No last-seen time is stored** (C493). `renewedAt` is `expiresAt` less the
  session term as it is set now, never later than now: when the session last
  started or slid. If `AUTH_SESSION_DAYS` has changed since, it is off by
  the difference. The phone was used
  then at least, and may have been used since, by up to half a term. Kept to
  the day (C494), `paired_on` says when a phone joined, not when it is used.
- **A phone paired before rows said so** reads as a browser row until its
  bearer token is next read, by any route; it is then marked a phone, with a
  fresh `pairing_id` and no day (`pairedOn: null`), once (C495). How the
  token arrives is still what decides it: only a bearer read marks a row.
  Until that read, such a phone is not yet spared: the browser cap can still
  end it. Tagging is not held to the cap of 16 (those rows came from under
  the old cap of 32), so an account can be over 16 for a while, and is
  refused a new pairing until it is back under.

A phone's token acts on the account's study data and nothing that would
outlive or widen it: adding a passkey, pairing another phone, deleting the
account and the operator routes take a browser's passkey session only
(`subject::BrowserSubject`), and answer a bearer token `403`. The token sits
in the phone's app storage, easier to lift than an `HttpOnly` cookie, so a
stolen one must not be able to plant a passkey that outlives sign-out
everywhere.

The origin check (`auth::csrf`) runs on every state-changing request before
its session is read, the phone's included. The phone passes it by sending
none of `Origin` and `Sec-Fetch-Site`: it calls these routes over native
HTTP, never a WebView `fetch` from `https://localhost`. Redeeming a code goes
further and refuses any request that carries either header, so a code is
redeemed by a native client, never by the page that asked for it.

The phone's live game day (`GET /ws/game-week`, `websocket::game_live`) is a
WebSocket from the app's page, which cannot set `Authorization` on one. The
page offers its token as a subprotocol instead (`Sec-WebSocket-Protocol:
game-week.v1, bearer.<token>`), and home reads that as the bearer header it
stands for, over the same digest, so only a phone's token opens it, a
browser's cookie is `403` and none `401`. A browser sets that header only on
a WebSocket handshake the page itself opens, so it is no more ambient than
`Authorization`. Home answers `game-week.v1` alone, never echoing the token;
the header value is marked sensitive and reaches no log line or span
(invariant 8). The socket keeps no `SubjectId` (which would hold off
deletion for as long as it is open): it looks the session up again every
minute and closes with `4401` once it has ended, so unpairing, signing out
everywhere or deleting the account closes it within a minute. Nothing the
phone says on it (its mode, the game, its watching flags, its UTC offset) is
stored or logged; it decides one offer of public game data.

Which routes one of the owner's phones used, other than to read, is told to
their others on a second such socket (`GET /ws/moved`, `websocket::moved`;
paulgsc/some-ui#4277), opened the same way (`moved.v1, bearer.<token>`), by the
same phones, and closed within a minute of an unpairing by the same look. That
is every `POST`, `PUT`, `PATCH` and `DELETE` a paired phone sends, for which
home looks up whose it is and answers 2xx, whether or not it keeps anything: a
record written, and also a phrase looked up (`POST /phrases/lookup`) or a
phone's report of itself (`PUT /phone/running`). A phone signing itself out
(`POST /auth/sign-out`) is not told of. The rest is told within about a second, so
another phone that listens learns that one is in use, and for what. It
carries the route's name alone (`PUT /clock/records/:id`), never an id, a query
or contents, nor which phone it was, and goes only to phones of the same
account. A batch names its items' routes instead, for those home kept. While it is open, home holds the account's
subject id and the phone's token in memory, for that and nothing else, and no
hold on deletion. Neither is logged, nor which routes were told; nothing is
stored.

A game's moment log (`GET /games/:id/moments`, `routes::games`) is the same
public game data as a list: every play home kept of a game, as the scenarios
it was. It holds nothing of the person and keeps no take, but it is a
`Paired` phone's all the same, as the socket is (no session is `401`, a
browser's cookie session `403`), so home answers nothing to a client that is
not the owner's phone. Nothing of the request is stored or logged. The
chosen teams' seasons (`GET /games/schedule`, the same module) are held to
the same: public game data, but which teams it lists is the owner's
game-teams setting, so only the owner's paired phone reads it.

That is not a defence against script running on the app's own origin (an
XSS). Such script can start a pairing with the cookie and hand the code to a
native client of its own, which redeems it. It gains nothing it lacked:
with the cookie it can already start a passkey registration and answer it
with a key pair it made itself (registration asks for no attestation), a
passkey that outlives every session. Script on the app's origin is account
takeover, pairing or not; keeping it off that origin is the app's job (its
content security policy), not this route's.

### Pairing the desk

The owner works Rust Rounds' exercises on one machine of theirs, the desk
(paulgsc/some-ui#4659, #4660). It reads the week from home and tells home
what was worked, so it needs a session, and it gets one that does only that.

1. A signed-in browser asks for a code (`POST /auth/desk/start`), as for a
   phone. It pairs the desk and no phone, and a phone's pairs no desk: a
   program running at the desk could read what is typed there, and must not
   get a phone's session by it.
2. The person types it at the desk, which sends it to
   `POST /auth/desk/finish` and is answered `{ token, expiresAt }`. As with a
   phone, a request from a page is refused and a code is taken once.
3. The desk sends the token as `Authorization: Desk`.

**What it opens** is `routes::rust_desk`: list the owner's weeks, read one as
`rust_round_repo::desk::view` lists its fields, and add a stretch of work.
**Nothing else opens to it,** by how it is carried and not by a list of
refusals: every other route finds its session through
`SessionToken::from_headers`, which reads a cookie or a bearer token and never
this. Its digest has a prefix of its own and its row a table of its own, so the
same token sent as a cookie or a bearer token finds no session either, on this
build or an older one. `subject::Desk` is no `SubjectId`, and gives none.

**One desk an account.** Pairing again replaces it. It ends when a signed-in
browser unpairs it (`DELETE /auth/desk`), with `/auth/sign-out-everywhere`,
with the account, or when it expires: a phone's term, slid at most once a day.
The desk itself can't end it: `/auth/sign-out` finds no session in its token.
A build from before the table signs out everywhere without ending it; unpair
it once this build is back.

**What a stolen one could do.** The token is in a file of the owner's on the
desk, and the exercises compile and run there as the owner, so an exercise's
program could read it. With it, until it is unpaired, someone who can reach
home could read the weeks and add false stretches of work to them, up to the
most a week holds, after which the owner's own for that week are refused. They
could read no take, no answer sent, and nothing the phone holds.

*Enforced by* `auth::cookie`'s `a_desks_token_is_no_session_to_any_other_route`
and `handlers::rust_desk`'s `the_desks_session_and_every_other_are_apart` and
`every_way_a_desks_session_ends`, and `auth::pairing`'s
`a_code_pairs_only_what_it_was_asked_for`.

### Who can make an account

The owner, once. Account creation is open while the box has no account and
closes once it has one: `POST /auth/register/start` and `…/finish` answer `403`
with code `signup_closed`, and the check and the insert are one statement under
an immediate transaction (`auth_repo::Admission`), so two first registrations
racing cannot both land. Sign-in stays open. `AUTH_OPEN_SIGNUP` opens creation
for a product; then anyone who can reach the server can make an account, the
per-client rate limiter on `/api/v1` bounds one client, and
`AUTH_NEW_ACCOUNTS_PER_DAY` (100) bounds the server, which also covers a client
forging `X-Forwarded-For` to get fresh rate-limit buckets. An account with
nothing in it costs a few hundred bytes.

### Who is an operator

The owner's account ("The owner's account"), or, with `OPERATOR_SUBJECTS` set,
a subject listed there and nobody else. The operator routes
(`/curriculum/operator/*`) rewrite what everyone is served, and
`/admin/settings/*` set the levers home follows while it runs (invariant 37).
`auth::operator::Operator` extracts a `SubjectId` first, so the `401`, the
origin check and the hold against deletion are the same as on any
subject-scoped route, then answers `403` unless the subject is the only account
(the list unset) or on the list (the list set). With the list unset and several
accounts, nobody is an operator, and the refusal's log line says so.

The subject id is never returned to the browser. `GET /auth/session` answers
only `{ expiresAt }`: page script has never needed a stable id that follows the
account across devices, and handing it one for a one-time setup step would be a
new exposure. The owner's box needs no id anywhere: its one account is the
operator. A deployment that sets `OPERATOR_SUBJECTS` finds an id as before: a
refused subject is logged by id at `info`, and the operator, who configures the
server and reads its log, copies it from there. Subject ids are random and name
nobody; the nudge waker logs them already.

### Conventions

- **Auth is its own context.** Its state is an `AuthContext` whose extractor is
  bounded on `AuthContext: FromRef<S>` only, and the auth routes' builder asks
  for nothing else. It does not ask for the whole `AppState`, because
  `AppState::build` connects to NATS and a handler that takes the whole state
  cannot be tested through the router. The auth tests drive the real routes with
  a pool and this context. Existing handlers are not migrated.
- **Secrets are wrapped.** A session token is held in `redacted::Redacted`,
  whose `Debug` prints `[redacted]` and which has no `Display`. A stored
  passkey's `Debug` prints no credential id.
- **The WebAuthn library logs only warnings.** It records whole credentials in
  its own debug- and trace-level spans, so `auth::loggable` caps it at `WARN`
  in `main`'s subscriber, whatever `RUST_LOG` says.

---

## Privacy invariants

Each invariant names where it is enforced. An invariant that is enforced
nowhere is marked as such and belongs to review.

1. **No column is built to hold who a person is, and every table has an
   owner.** No column is named for an address, a contact detail or a
   fingerprint, and every table is classified, in writing, as subject-scoped or
   not. A new table fails the test until someone decides which it is and says
   why.
   *Enforced by* `file_host::privacy`'s
   `the_migrated_schema_has_no_identifying_column_names_and_every_table_is_classified`,
   against the schema the migrations actually produce.
   *What it proves:* names and ownership, nothing about values. It accepts a
   `body` that holds an email address and a `tab_title` that holds a person's
   name, and it says nothing about what several columns reveal together. What a
   column's contents can say is under "What is still exposed".

2. **The peer's address never leaves `net.rs`, and never reaches a log line
   `file_host` writes.**
   *Enforced by* `clippy.toml`'s `disallowed-types` (`axum::extract::ConnectInfo`),
   through `lint.yml`'s clippy ratchet: `net::Peer` is the one `#[allow]`. Also by
   `file_host::privacy`'s capturing-layer tests. They record every field of every
   event and span on the rate limiter's rejection path and on WebSocket
   admission, the two paths that logged an address before #372, and on
   `ConnectionGuard`'s permit accounting, and fail if an address, or the
   process-stable admission key, appears anywhere in them.
   *What it proves:* those three paths, under the test's own subscriber. It does
   not cover the reverse proxy in front of `file_host`, Docker's log driver, or
   any collector: see "What is still exposed".

3. **Fingerprinting headers are named only in `net.rs`,** other than as a
   write that puts one on a request: how tests prove they're ignored, and how
   home names its own fixed user agent on a request it sends (the snips
   pickup to GitHub's API), which reads nothing of a person's.
   These are `User-Agent`, `X-Forwarded-For`, `X-Real-IP`, `Forwarded` and the
   CDN variants. The check matches any mention rather than a list of read
   methods, because every such list turned out to have another way through.
   *Enforced by* `scripts/check_privacy.py`, whose `--self-test` also runs in CI.
   Clippy cannot express this one, because its `disallowed-*` lints match paths,
   never arguments.

4. **Nothing a client asserts about itself becomes an identity.**
   *Enforced by* the same script, which puts `X-Client-ID` on its list, and by a
   test in `websocket::connection`.

5. **Only `subject.rs` can mint a `SubjectId`.**
   *Enforced by* `compile_fail` doctests on the type, next to one doctest that
   compiles, so a `compile_fail` can only be failing on the constructor and not
   on a wrong path.

6. **Every `#[instrument]` names what it skips, and a handler never records
   request content.** Without `skip`/`skip_all`, tracing records every
   argument as a span field, at the default `info` level, and the
   OpenTelemetry layer exports those fields too. `skip(state)` alone is not
   enough on a handler that takes a body: `Json(payload)` is recorded. So an
   extractor that carries request content (`Json`, `Form`, `Bytes`,
   `Multipart`, `Query`, `Path`) must be skipped itself, with `skip_all` or by
   its binding, and a value worth recording is named in `fields(...)`.
   *Enforced by* `scripts/check_instrument_skip.py`. It reads the attribute
   and the signature that follows it. It does not read what `fields(...)`
   records or what a handler passes to `info!`, which belongs to review.

7. **Passkeys reveal no person and no device.** WebAuthn `attestation: "none"`,
   since anything else reveals the authenticator model, and whatever attestation
   and transports a client sends anyway are dropped before storage. The WebAuthn
   `user.id` is 16 random bytes, and `user.name` is a fixed string. No email or
   other contact detail is required to hold an account; none can be given.
   *Enforced by* `handlers::auth`'s tests
   `registration_options_ask_for_nothing_identifying` and
   `a_stored_passkey_keeps_no_attestation_and_no_transports`, which run a real
   ceremony with a software authenticator that sends `packed` attestation.

8. **No secret is stored or logged in the clear.** The database holds a
   session token's SHA-256 (a phone's and the desk's, each over a fixed prefix
   of its own), never the
   token, and a pairing code is never
   stored at all: it lives in memory under its SHA-256 until it is taken or
   expires. No session token, pairing code, credential id or user handle
   reaches a log line or span field, at any level the production subscriber
   lets through.
   *Enforced by* the `auth_session.token_hash` column (invariant 10's column
   test) and `handlers::auth`'s `no_secret_reaches_a_log_line`, which captures
   every field of a sign-up, a sign-in, a refused sign-in and a phone's
   pairing through `auth::loggable`. A companion test proves that filter is
   needed.

9. **An account takes all its rows with it.** Deleting an account deletes the
   subject's rows from every subject-scoped table, including a row a request
   that was already running when the deletion began writes.
   *Enforced by* `subject::SUBJECT_SCOPED_TABLES` being both the list
   `DELETE /auth/account` walks and the list invariant 1's schema test holds
   every table with a `subject_id` to, and by
   `deleting_an_account_removes_its_rows_from_every_subject_scoped_table_and_nobody_elses`.
   In-flight writes are covered by one rule: **every writer of subject-scoped
   rows holds `auth::DeletionLock` across its check that the subject still
   exists and its write.** A deletion, or a sign-out everywhere, holds it
   exclusively for its one transaction. There are eight such writers today:
   - requests, through `SubjectId`, which takes the lock before looking up
     the session and holds it for the whole request
     (`a_write_already_in_flight_does_not_outlive_the_account_it_was_for`);
   - the nudge waker, through `actuate::unless_deleted`, which takes the lock
     around one re-check of the subject's `engagement_gate` row and one write
     (`a_write_for_a_deleted_subject_is_skipped_and_waits_out_a_deletion`).
     It wraps the writes that check nothing a deletion removes: the
     provisioned `sessions` draft, and a charge save. It never holds the lock
     across a push delivery, so a deletion waits for writes, not for a pass.
     The claim and its log entry need no wrapper: they share a transaction
     with an `UPDATE engagement_gate … WHERE subject_id = ?`.
   - redeeming a pairing code (`/auth/pairing/finish`, and the desk's
     `/auth/desk/finish`), which acts for no
     `SubjectId` and so takes the hold itself, from taking the code to
     making the session; sign-out everywhere takes the exclusive
     hold too, so neither leaves a session or a code behind it.
   - the Jobs mailbox poller (`mailbox::pass`), which takes the lock around
     each file it keeps and each answer it records, and writes each in a
     statement that checks the
     subject's `account` row (`nothing_is_written_for_a_deleted_subject`,
     `a_write_waits_out_a_deletion_in_flight`). It never holds the lock
     across a request to the mailbox (invariant 19).
   - the Jobs notice (`jobs_notice`), which takes the lock around each
     record of a morning run told and each phone it forgets.
   - the engagement report's writer (`report_weeks`), which takes the lock,
     then a connection, around keeping each week, in one statement that
     checks the subject's `account` row (`app_event_repo::report::keep`;
     `no_owner_writes_nothing_and_a_week_no_longer_the_owners_leaves_the_drive`).
   - the cards essays' pass, which takes the lock around writing which of the
     subject's notes its held-back essays wait on (`cards_essays::pass::want`,
     `stage_want`), in one statement per note that checks the subject still
     holds it (`stage_repo::replace`;
     `an_unknown_waiter_is_refused_and_an_unknown_item_is_not_wanted`).
     Its receipts of an owner's own essay (`cards_essay_own_deletion`) are
     written without the lock. The tidy, which writes some, holds the feeds'
     folders by then, and a phone's request takes this lock first and those
     second, so taking it there could stop both and the deletion. Each,
     wherever the pass writes it, is in a `BEGIN
     IMMEDIATE` transaction that first reads the essay through
     `cards_essay_own`, which has only accounts that exist, so none is written
     for a deleted one
     (`an_account_gone_before_its_essays_receipt_leaves_none_and_ends_no_pass`).
     The receipt a pass writes for a deleted take, of a public cards essay or of
     a Rust Rounds or mock interview essay, has neither the lock nor that check
     yet (paulgsc/server#1815).
   - the conversation renders' pass (`conversation_renders::pass`, PDG2 d2),
     which takes the lock around keeping each step it gave
     (`conversation_render`) and each version it withdrew
     (`conversation_render_withdrawal`), in a statement that checks the subject's
     `account` row, and around writing a podcast's `heard` back to the
     record, in a `BEGIN IMMEDIATE` transaction that checks it first. It
     writes a step's files before that hold, so an account deleted between
     the two leaves them on the drive until its next pass (a minute), which
     takes out every input whose row is gone, and a deleted account's
     renders, work and worker logs, before it gives anything
     (`nothing_is_given_or_heard_for_a_deleted_account_and_its_inputs_go`,
     `a_write_for_an_account_gone_since_the_read_keeps_nothing`).

   A new writer of subject-scoped rows outside a request must do the same,
   or its rows can outlive a deleted account. Every hold is short, so a
   deletion stays well inside the HTTP timeout.

   In the owner's deployment the only account is the owner's ("The owner's
   account"), so this deletion is of the owner's whole record, and home keeps
   no copy beyond its backups. Since 2026-11-28 (C1620) the backup is
   Litestream's replica on home's own disk (`${STORAGE}/litestream`,
   `infra/compose/litestream.yml`), which every migrating run requires
   caught up first (`file_host::migrate`, AS16 #563): a snapshot of the
   whole database a day, and every transaction between, each snapshot
   deleted at the first pass (daily at 00:00 UTC, and as Litestream starts)
   that finds it older than the retention (`infra/litestream/litestream.yml`,
   a discard site; 3 days, the owner's, C1623, set as 71 hours since
   2026-12-23: "yes, delete old backup copies after 71 hours"). That is the
   third daily pass after it was taken, or the fourth for one taken more than
   an hour after its own pass, as after a restart. The transactions written
   between it and the next snapshot go when that next one does. So a deleted
   account's rows are gone from the replica within 4 days of their deletion,
   and a day more for each snapshot that was late or missed. The exception, a
   snapshot Litestream was stopped while writing, never ages out, so the ones
   a stop leaves are removed as it next starts, or, if that fails, at a later
   start (`infra/litestream/start.sh`, a discard site, #1675; the owner,
   2026-12-23: "yes, delete the half-finished backup copies"). Since #1664 the
   newest snapshot and what follows it are also on home's other disk
   (docs/database-copy.md; the owner, 2026-12-23: "yes, set up the second copy
   on the other disk"). An older copy there goes after the same 71 hours, once a
   newer one is proven to restore and to hold every row it does of the
   account's records; the last two proven stay however old. While
   that can't be shown it stays, or is set aside until a person lets it go, and
   the owner is told of both. Deleting an account takes its recordings with no
   receipt, so the copies from before it are set aside, and its rows are gone
   from there once those are let go. Of the copies the
   server took of the whole database before that, to `backups/` (the newest 5
   kept, the owner's count, 2026-11-10), the owner keeps the newest and removes the
   other four by hand once the first deploy with Litestream has succeeded
   (2026-11-28); no run on home copies or prunes any more, so the one kept
   stays until the owner removes it. Whether it should first make a durable copy, or stay as it is on
   the owner's explicit call, waits on the owner (#510; paulgsc/some-ui's
   "Never lose the record"). Until then the claim stands as written, and the
   code does what it says.

10. **The auth tables keep no timeline.** `account`, `passkey` and
    `auth_session` (and `desk_session`) hold exactly the columns listed under
    "What an account is":
    no last-seen or last-used time, and no creation time but one: the UTC
    day a phone paired (`auth_session.paired_on`), which the owner chose
    on 2026-11-17 ("yes, keep phone pairings past 32 and list them",
    some-ui#3092) so they can tell their phones apart. A day, phones only;
    a browser session has none. A phone's `label` is a name the owner
    typed, not a time. A session's expiry is the one instant
    stored. That absence is why the owner's account is defined as the
    only account and not the first ("The owner's account"): nothing says
    which came first. Whether a last-used time per passkey and session would
    serve one admin as a security feature (#510 raised it) is the owner's
    call; until made, no such column exists.
    *Enforced by* `file_host::privacy`'s
    `the_auth_tables_hold_exactly_their_listed_columns`. A new column there
    fails it until someone decides what it tells the server and says why.

11. **The learner shelf holds content only** (#387). `learner_shelf` is one
    of the six subject-scoped places that store something the learner wrote
    rather than something the server observed (the aph and Jobs records, the
    LeetType session log, the Korean record and Studio's log, invariants 15,
    16, 18, 25 and 26, are the others; the Jobs record also holds what the
    owner's own Jobs routine read in their mail of an application, marked
    so, invariant 16): items
    they generated and chose to keep (`PUT /shelf/:activity/:key`,
    docs/study-nudge.md, "Learner shelf").
    A row is the subject, the activity, the item's key, its content hash, when
    it was kept, and the body verbatim: what storing and listing it needs, and
    no survey, flag, outcome, title or anything derived from play. It is
    capped at 20 items per activity, readable only by its own subject, written
    only when the learner asks, and deleted with the account like every other
    subject-scoped table.
    *Enforced by* `learner_shelf_repo`'s
    `the_table_holds_exactly_its_described_columns`, which fails on a new
    column until someone decides what it tells the server and says why, and
    by `handlers::shelf`'s `one_subject_can_neither_list_read_nor_delete_anothers_items`.

12. **Account deletion holds across a rollback.** `schema::drift` accepts a
    database ahead of the binary, so an image rollback runs a binary whose
    `SUBJECT_SCOPED_TABLES` predates newer tables. Every binary that serves
    `DELETE /auth/account` deletes the `account` row, so every subject-scoped
    table created after account deletion shipped (#395) also carries a trigger
    `AFTER DELETE ON account` that deletes the subject's rows. `learner_shelf`
    is the first (#398). A new subject-scoped table adds its own trigger, in
    the migration that creates it, and drops it first in the down migration
    (`game_bite`'s is `game_bite_leaves_with_account`). A migration that
    rebuilds a table (SQLite cannot alter a CHECK) drops that table's trigger
    first and recreates it word for word once the rebuilt table holds its
    name again, as `20261028000100_add_game_bite_to_voice_note` does for
    `voice_note`.
    *Enforced by* `file_host::privacy`'s
    `every_table_newer_than_account_deletion_leaves_with_the_account`, which
    fails on a subject-scoped table outside the #395 list with no such
    trigger.

13. **HTTP spans name a route, not a URL.** tower-http's default span records
    the whole URI at DEBUG, query string included. `TraceLayer` is built with
    `trace::RouteSpan`, which records the method and the matched route
    template (`/api/v1/tabs/:tab_id`), or one fixed word for a request no route
    matched, and nothing else from the request. A query string or a free-text
    path segment never reaches a span, and so never reaches the log or the
    OpenTelemetry exporter.
    *Enforced by* `file_host::trace`'s
    `a_request_span_names_the_route_and_never_the_query_or_a_path_segment`, with
    `the_default_span_this_replaces_records_the_whole_uri` as the control that
    keeps it from passing vacuously. *It proves* the span this layer builds. It
    does not cover a handler that logs its own arguments (invariant 6).

14. **A push endpoint is never logged; the log names a recognised push
    service, or `other`.** An endpoint is a per-browser address, and
    `validate()` accepts any `https://` host, so even its host can be the
    client's own choice (a device-specific name, a token in a subdomain).
    `PushSubscription::service()` therefore returns one of a fixed set of
    labels for the browsers' own providers (`fcm.googleapis.com`,
    `updates.push.services.mozilla.com`, `web.push.apple.com`,
    `notify.windows.com`) and the word `other` for everything else, lookalikes
    included. That says which provider answered when it is one of those, which
    is what a log line and a failure need, and nothing the client chose. The
    HTTP client's own connection logs name the host and port of every outbound
    connection at debug and trace level, a push endpoint's included, so
    `auth::loggable` keeps `hyper_util::client` and `reqwest` below `warn` out
    of the log whatever `RUST_LOG` asks for, as it already does for
    `webauthn_rs`. `ReqwestTransport` strips the URL from its errors with
    `reqwest::Error::without_url`, because a transport error's text names the
    URL it failed on and `SendOutcome::Transport` is logged. A push service's
    own words are not logged either: the waker logs `SendOutcome::log_detail()`
    (a status, a number of seconds, or text this process produced), never the
    outcome's `Debug`, because `Rejected`, `ServiceError` and `RateLimited`
    hold a response body and a `Retry-After` that a provider may fill with the
    URI or token it was sent.
    *Enforced by* `waker`'s
    `no_push_endpoint_reaches_a_log_line_whatever_the_delivery_outcome`, which
    makes one device time out, one refuse the connection, one accept and three
    answer 400, 503 and 429 with the request line quoted in the body and the
    `Retry-After`, and fails if any endpoint, its host or its per-browser path
    appears in anything captured; and by `push_kit`'s tests of
    `PushSubscription::service` (a device-specific host and lookalikes are
    `other`) and of `SendOutcome::log_detail`; the same test runs under the
    production filter, and a control test shows the HTTP client's connection
    log does name the host without it. *It proves* the waker's delivery paths. The subscribe route's
    single log line names the service by the same method, and is covered by
    review.

15. **The aph record is append-only, and holds what the owner logged.**
    `aph_entry` and `aph_settings` keep the owner's aph log once the phone is
    paired (paulgsc/some-ui `packages/ui/aph`): every
    revision of every entry and of the settings, never updated (a trigger
    aborts an `UPDATE`) and never deleted but with the account. A revision is
    the entry as the phone wrote it, checked and re-serialised (the figures,
    labels and note, and whether the owner removed it from the log), the day
    and checkpoint and whether it stands plain (the columns the one-plain-figure
    check reads), and when it was written. Removing an entry is one more
    revision: the earlier ones stay. It is
    written only by `PUT /aph/entries/:id`, `PUT /aph/settings` and
    `POST /sync/aph/batch` (entries, each as its own route), readable
    only by its own subject, and deleted with the account by both the sweep
    and the migration's triggers (invariant 12).
    *Enforced by* `aph_repo`'s `the_tables_hold_exactly_their_described_columns`
    and `every_change_is_a_new_revision_and_every_old_one_stays` (an
    `UPDATE` is refused), `the_record_leaves_with_the_account`, and
    `handlers::aph`'s `refusals_name_their_fields_and_records_stay_apart`.

16. **The Jobs record is append-only, and holds what the owner recorded,
    and what their own Jobs routine read in their mail of their
    applications and what came of them.**
    `jobs_event` keeps the owner's Jobs log once the phone is paired
    (paulgsc/some-ui `apps/www/src/lib/jobs`): every event,
    as the phone recorded it, checked and re-serialised (picks taken, passed
    or archived and why, postings read, why the owner fits one taken, how
    applying went, outcomes, postings found by hand (and, when the owner
    gives them, where each is and the day its page says it went up, or that
    the page shows none), what the owner answered of an outcome that
    waits on them, and each file shared with the routine and which days'
    picks it said were left untouched), when the phone recorded it and when it
    reached home. An answer (`answered`, call C1955) names an
    outcome, or a reply waiting on the owner from mail, the record holds, of
    its own subject, by id
    (`jobs_repo::put_event` refuses `outcomeId` otherwise), and says
    `scheduled`, `done`, `go`, `no-go` or `later`: a `later` says nothing
    beside itself, and counts only while the ask has no other answer, in
    whatever order they were given or arrive (paulgsc/some-ui#4550); a
    `no-go` always says why (`interview` or `assessment`,
    "I expect I won't do well at it", `role`, `company`, `pay`, `timing`,
    `other`) and may name the voice notes that say it aloud, by the phone's
    ids; a `go` may say how ready; and any but a `later` may carry the
    owner's own words. Why a next step is declined is kept as data about the owner (the
    owner, 2026-12-09, close paraphrase,
    https://github.com/paulgsc/some-ui/issues/3789#issuecomment-7538081218:
    "we are also studying me. I'm a first-class artifact. So what I say,
    especially when I reject a follow-up on a next step, is very important:
    why?"); only the phone writes one. An outcome may be answered again:
    every answer is kept, since a changed mind (a `go`, then a `no-go`) is
    itself the data the owner asked to keep, and the newest that is no
    `later` stands, by the rule the phone is to read them by (home applies none). An answer to a withdrawn outcome is kept, and means
    nothing while the outcome stays withdrawn. Beside those, and only as `outcome` events
    marked `"source": "mail"`, the outcomes the owner's Jobs routine read in
    their mail and put to the Jobs mailbox's `outcome` folder
    (`some-ui.job-outcome/1`; the owner, 2026-12-08,
    https://github.com/paulgsc/some-ui/issues/3789#issuecomment-7531555673:
    "that routine needs to update the mailbox, then home needs to pull from
    the mailbox. So it updates the job record."; call C1907). And, only as
    `applied` events, which always say `"source": "mail"`, the applications
    the routine read in their mail (a confirmation that they applied, through
    Indeed or anywhere, to a posting the phone may never have picked), put to
    the same folder as `some-ui.job-application/1` (the owner, 2026-12-09,
    close paraphrase,
    https://github.com/paulgsc/some-ui/issues/3789#issuecomment-7537938911:
    "Indeed will automatically generate the email confirming the
    application. So we need that routine to read that and do the
    reconciliation, to do the data entry, to add that one there. And yes, it
    scans for all jobs, regardless of whether they're on home or not."; call
    C1950). No digest's pick is behind an application, so it says the
    posting's company, title and place (each as the mail said it, 1 to 200
    characters) and the board applied through, and its fingerprint must be
    theirs (`jobs_repo::fingerprint`, `@some-ui/job-desk`'s, part for part).
    And, only as `mail-waiting` events, also `"source": "mail"`, a reply the
    routine read that waits on the owner (a reply, a screen, an interview or
    an offer, never a rejection or a view) but matches no application: put
    to the same folder as `some-ui.job-waiting/1`, named by its company
    alone, and recorded as it is kept, so it waits on the owner, not on an
    application (call C1953). And, only as `step-settled` events, also
    `"source": "mail"`, how a next step the owner left owed past its day
    settled, as the routine found it in their mail (JOBMAIL-ACT, the owner,
    2026-12-10, on #3789: "if I haven't confirmed in the APK that I've done
    it, that's the first gate … that routine on the deadline will also look
    at the email"): put to the same folder as `some-ui.job-step/1`,
    `step-<outcomeId>.json`, under the id `step-<outcomeId>` (one step, one
    settlement), naming the reply whose step it is by its id, never matched
    to another, with the day it fell due and how it settled from closed sets
    (`scheduled` with a `booking` or an `invite` and maybe the day booked,
    `done` with `completed`, or `lapsed`), and no word of any email; recorded
    as it is kept, `at` the instant home kept it, since the file says none.
    What the owner answers of the step on the phone (`answered`) stands over
    it, as the phone reads them. And, only as `step-booking` events, also
    `"source": "mail"`, what one message says of an appointment an ask led to
    (paulgsc/some-ui#4550): put to the same folder as
    `some-ui.job-booking/1`, under the id `booking-<outcomeId>-<message>`
    (one a message, so a move or a cancellation is an event beside the
    first, never over it), `at` the instant Gmail took the message in, to
    the second: `cancelled`, or `booked` with the appointment, its day, time
    and zone, how they meet (`video`, `phone` or `in-person`), the link that
    joins it and the place, each as the email gives it or `null`. Those are
    the email's own facts; they reach the owner's own phones and no log. One whose values do not read is refused whole, since
    half of one would stay half for good. Home serves every one; the one
    with the latest `at` stands, of two the greater `id`, as the phone reads
    them. And, only as `going-on` events, also `"source": "mail"`, news that
    an application goes on, asking nothing (paulgsc/some-ui#4607, call C3099):
    put to the same folder as `some-ui.job-going-on/1`, `going-on-<id>.json`,
    naming the application by its fingerprint, the day and the instant the
    message was sent, and no word of the email. It is no outcome: it opens no
    ask and closes none, tells no phone anything, and is in no index and no
    count but that of all a record holds. It is recorded as it is kept, its
    application home or not, and the phone shows it on that application's own
    page alone. Each outcome is recorded only against an application the record
    holds (a `taken` event with its fingerprint, or an `applied` one,
    `jobs_repo::applied_to`), never matched to another (one
    whose application has not reached home yet is kept and waits for it,
    recorded with the application when that is read in mail,
    `mailbox::pass::keep_mail_read`, or else on the first passes of a later
    process, `mailbox::pass::record_waiting_outcomes`). Each, application,
    outcome, waiting reply or application going on, is recorded under
    the id the routine gave it, one per message, so a re-read writes nothing
    and a second file of one message is kept, never recorded, and counted
    once (call C1954): one under an id the record holds as another event, or
    a waiting reply, or an application going on, whose message's outcome waits
    under its id; an application whose message's outcome waits under its id is
    recorded, and that outcome is then never recorded, counted once. So the mail
    check never files a later reading of a message under an id it has used, but
    under the next of its own (`-a2` to `-a9`): an ask filed under the id of an
    application going on would be told to no one. A note is the routine's few
    words, never the message's text; and each passes the same checks as the
    phone's (`jobs_repo::parse_event`). The owner takes an outcome back as any
    outcome, with `outcome-withdrawn`. Nothing
    announces one: it is appended, and only the record shows it. An event is never updated
    (a trigger aborts an `UPDATE`) or replaced (a different body under a held
    id is a `409`), and never deleted but with the account. It names voice
    notes by the phone's ids only, and holds no audio: a note's audio, once
    the phone sends it home, is `voice_note_audio`'s (invariant 23). It is
    written only by
    `PUT /jobs/events/:id` and `POST /sync/jobs/batch` (each event as that
    route), which refuse a new event that says where it came from (one held
    already, sent back unchanged, is `unchanged`), and by the
    `mailbox` poller (`mailbox::pass`, its `keep_mail_read` and
    `record_waiting_outcomes`) for a mail application, outcome, waiting
    reply, step settled, booking or application going on alone
    (`jobs_repo::Writer`), readable only by its own subject (`GET /jobs`,
    and `GET /jobs?source=mail` for what mail said alone; an event this
    build of home can't read, as after a rollback, is left out of the answer,
    named by its id in `unread`, and kept as it was), and deleted with
    the account by both the sweep and the migration's trigger (invariant 12).
    The one figure that leaves it in aggregate is Applying's debrief friction
    (`jobs_repo::debrief_frictions`, 1 to 5 only): its count and median over
    28 days, the median unsaid below 5, in the subject's own weekly read and
    `report_week`, and so in its drive file, the report's video and the
    published walkthrough made from it (the owner's C861, paulgsc/some-ui
    WALK5; `report_week`'s own paragraph, below). No pick, company, chip
    or word goes with it.
    *Enforced by* `jobs_repo`'s `the_table_holds_exactly_its_described_columns`,
    `an_event_is_stored_once_and_never_replaced`,
    `the_record_leaves_with_the_account`,
    `an_outcome_from_mail_says_so_and_no_other_source_is_one`,
    `an_application_from_mail_names_its_posting_and_always_says_mail`,
    `only_the_mail_writer_says_an_outcome_came_from_mail`,
    `only_the_mail_writer_records_an_application_from_mail`,
    `a_fingerprint_is_made_as_the_job_desk_makes_it`,
    `a_reply_waiting_from_mail_asks_only_what_waits_on_the_owner`,
    `a_reply_waiting_from_mail_is_the_mail_writers_and_can_be_answered`,
    `an_answer_says_why_with_a_no_go_and_how_ready_only_with_a_go`,
    `an_answer_names_an_outcome_the_record_holds`,
    `a_later_says_nothing_more_and_only_a_no_go_is_said_aloud`,
    `a_later_is_kept_beside_any_other_answer_in_either_order`,
    `a_booking_carries_its_whole_appointment_or_none`,
    `a_booking_is_the_mail_writers_alone`,
    `a_going_on_says_its_application_and_its_day_alone`,
    `a_going_on_is_the_mail_writers_alone_and_asks_nothing`,
    `a_shares_untouched_days_are_kept_as_sent`,
    `handlers::jobs`'s `refusals_name_their_fields_and_records_stay_apart`
    and `the_phone_reads_what_home_recorded_from_mail_and_cannot_write_it`,
    and `mailbox::pass`'s
    `an_outcome_read_in_mail_is_recorded_once_as_the_records_outcome`,
    `each_booking_in_mail_is_an_event_of_its_own_whatever_order_it_comes_in`,
    `a_booking_that_does_not_read_is_refused_whole`,
    `news_that_an_application_goes_on_is_recorded_at_once_and_is_no_outcome`,
    `news_under_a_waiting_outcomes_id_leaves_the_outcome_waiting`,
    `news_that_does_not_read_is_refused_whole`,
    `an_ask_read_after_the_news_is_recorded_under_an_id_of_its_own_alone`,
    `an_outcome_that_does_not_read_is_refused_and_one_with_no_application_waits_for_it`,
    `waiting_outcomes_are_recorded_a_batch_a_pass`,
    `the_sweep_skips_a_held_outcome_it_no_longer_takes`,
    `an_id_the_record_holds_otherwise_is_kept_unrecorded_and_counted_once`,
    `an_application_read_in_mail_is_recorded_and_its_replies_match_it`,
    `the_sweep_records_an_outcome_whose_application_was_read_in_mail`,
    `an_application_that_does_not_read_is_refused_and_one_under_a_held_id_kept`
    and `a_reply_waiting_on_the_owner_is_recorded_as_it_is_kept`.

17. *Retired (2026-10-31).* It held home's record of what each paired phone
    chose to keep sending (`sharing_choice`, one row per change of a choice,
    none per item) and home's `409 sharing_stopped` refusal of the aph, Jobs,
    voice-note and Korean writes a phone sent after its person stopped them.
    The owner retired the choice itself (paulgsc/some-ui#2182, HF8; decision
    D3 on paulgsc/some-ui#2174: no per-domain switch, and no consent log told
    to home or enforced by home): home is the owner's own store, as private
    as the phone, so a paired phone sends everything it keeps once paired.
    `/sharing` and its handlers, `sharing_repo` and every check went, and
    `20261031000400_drop_sharing_choice` drops the table, its rows with it.

18. **The LeetType session log is append-only, holds what the owner played,
    and holds no soundbite.** `leetype_session_event` keeps the phone's
    LeetType session log once the phone sends a finished session home
    (paulgsc/some-ui `packages/ui/leetype/src/lib/leetype/session-log`): every
    event of the session, as the phone recorded it, checked and re-serialised
    (the session file started and in which form, each pick and how many
    milliseconds it took, the readings placed, opened, saved or read, the
    rounds parked, returned and confirmed, how each spoken answer was given,
    for how many seconds and whether it was strong, which round a take's
    rubric was shown for (`rubric-shown`: the file, the round and the take,
    by name only), and how the session ended), its type, when the phone
    recorded it and when it reached home.
    What was said or typed in a spoken answer, and what it was marked against
    (`ticks`, `prompt`, `rubric`, `typed`), is never here: an event carrying
    any of them is a `422` naming the field, and nothing of it is stored.
    Since paulgsc/some-ui#2180 (HF5) the answer goes home on its own, as a
    note in `study_note` and its take as a voice note (invariants 23 and 30),
    so this table, and the file the mailbox carries from it, still hold none
    of it. An event is never updated (a trigger aborts an
    `UPDATE`) or replaced (a different body under an id its session holds is
    a `409`), and never deleted but with the account. It is written only by
    `PUT /leetype/sessions/:session/events/:id`, readable only by its own
    subject (`GET /leetype/sessions` and `GET /leetype/sessions/:session/events`,
    and counted by `GET /subjects/me/kept`, invariant 33)
    and by the `mailbox` poller for its subject (the owner's account unless
    `MAILBOX_SUBJECT` names another, `mailbox::pass_subject`), and deleted
    with the account by both the sweep and the migration's
    trigger (invariant 12). Its events also leave home in one file per
    session, for the mailbox's `leetype-log` folder, where the owner's weekly
    review reads it (invariant 19; paulgsc/some-ui#2027): every event home
    holds of the session, as `GET /leetype/sessions/:session/events` serves
    them, with the session file it started. That file is rebuilt from this
    table, never from a request, so it carries no soundbite either.
    **Every session home holds is finished:** the phone sends a session only
    once it ended or another session started after it (paulgsc/some-ui
    `apps/www/src/lib/home-link/send.ts`, `logGoing`, which sends only
    `finishedSessions`), so home applies no rule of its own beyond waiting
    out a send in flight. The poller files a session's log once its newest
    event has been home for 15 minutes (`mailbox::SETTLE`), and again,
    as `.r<n>`, only once an event of it arrives after that copy. A session
    it cannot file is recorded as refused, and is decided again the same way;
    its events stay here, whatever the mailbox copy came to. Which
    events arrived after is read by rowid against `mailbox_leetype_log`'s
    high-water mark, which relies on one property of this table: a new
    event's rowid is above every rowid its subject already holds. Account
    deletion keeps it, because it takes the subject's log rows too; only
    `VACUUM` breaks it (it may renumber a table with no INTEGER PRIMARY KEY),
    so nothing runs `VACUUM` on home's database, and one would need the mark
    rebuilt first. A phone
    that sent a session before it was finished would break the first
    assumption; a change to `logGoing` is checked against this line.
    The corpus-wide `leetype_round` holds nothing of it.
    *Enforced by* `leetype_log_repo`'s `the_table_holds_exactly_its_described_columns`,
    `an_event_is_stored_once_and_never_replaced`,
    `the_record_leaves_with_the_account` and, for the soundbites,
    `a_soundbite_is_refused_by_name`, `a_shown_rubric_comes_home_as_ids_alone`
    and `a_refused_event_writes_nothing`, and `handlers::leetype_log`'s
    `refusals_name_their_fields_and_records_stay_apart` and
    `a_shown_rubric_reads_back_as_sent_in_serdes_key_order`;
    for the file that leaves, `mailbox::pass`'s
    `a_sessions_log_is_filed_and_handed_with_what_home_holds_and_no_soundbite`
    and `a_session_still_arriving_waits_a_poll_interval_and_holds_back_the_ones_after_it`.
    *Not enforced:* that the phone sends only finished sessions, which is
    some-ui's `finishedSessions` and its tests; and that nothing runs
    `VACUUM`, which review keeps.

19. **Home's copy of the Jobs mailbox is append-only, each table has one
    writer, and it holds JSON files, never audio.** The mailbox (paulgsc/some-ui
    `apps/mailbox`) is a Cloudflare Worker where the owner's cloud routine
    and home leave each other files. For one subject, the owner's account
    unless `MAILBOX_SUBJECT` names another (`mailbox::pass_subject`),
    `file_host`'s `mailbox` poller reads only its `brief` folder (the
    routine's daily job digests, and the build-journal session's lists of
    the Studio takes Drive holds, `drive-takes-<stamp>.json`, SHA-256s and
    when it looked, nothing else; paulgsc/some-ui#2401, the owner's route a;
    and the Jobs brief routine's briefs and prep plans for jobs that wait on
    the owner, `job-brief-<outcomeId>.json` and `job-prep-<outcomeId>.json`,
    `-r<n>` on for a correction, `some-ui.job-brief/4`, `/3` or `/2`: the next
    step's facts, and the job, the company and the fit researched on the
    web, each point citing a web source or the résumé evidence it restates;
    a `/3` step may carry a reply ready in the owner's mail app, the address
    the reply came from, a subject and a body the pass wrote, the owner's
    own mail, kept verbatim with the deck and logged nowhere; a `/4` deck
    (paulgsc/some-ui#4550) opens with the exact request: one unbroken excerpt
    of the email of at most 300 characters, or none (the owner's decision C,
    C3081), the attachments' names and never the files, the days, times,
    place and pages the email gives, the address a reply goes to and a link
    that opens the message in Gmail, and then the application as it was
    saved; kept only when
    it reads as one under its own name, `jobs_repo::brief`, and refused as
    `not_a_brief` otherwise, as is a retired `/1` deck or prep plan;
    paulgsc/some-ui#3789, JOBMAIL-BRIEF, JOBMAIL-STEP and JOBMAIL-ACT),
    its `scene` and `drama` folders (the
    reflections routine's word sets and dramas) and its `run` folder (a
    record of what each routine's runs found and added, which the phone
    shows as when the routine last ran and, for the jobs routine, what this
    morning's run couldn't do; owner, 2026-10-24) and its `leetype` folder
    (the routine's LeetType session files, `some-ui.leetype-session/1`;
    paulgsc/some-ui#2026) and its `picked` folder (the routine's answer to a
    Studio take's pickup, `some-ui.take-picked/1`: the take's id, its ready
    move's number and the issue it was filed as; paulgsc/some-ui#2875,
    CONVEYOR3) and its `outcome` folder (what the Jobs routine read in the
    owner's mail of their applications, told apart by `schema`: an
    application, `some-ui.job-application/1` (the posting's fingerprint,
    company, title, place and board), what came of one,
    `some-ui.job-outcome/1` (the posting's fingerprint and the outcome), and
    a reply waiting on the owner that matches no application,
    `some-ui.job-waiting/1` (the company and what it asks); each also the
    message's id, the day and instant it was sent and the routine's few
    words; and how a step the owner left owed past its day settled,
    `some-ui.job-step/1` (the reply's id, the day it fell due, and how it
    settled from closed sets, no words; JOBMAIL-ACT); and what a message says
    of an appointment, `some-ui.job-booking/1` (the ask's id, when the
    message was sent, and the appointment or that it is off;
    paulgsc/some-ui#4550); and that an application goes on,
    `some-ui.job-going-on/1` (the posting's fingerprint, and the day and
    instant the message was sent; paulgsc/some-ui#4607);
    paulgsc/some-ui#3789, invariant 16),
    `mailbox::pass::READS`, and puts only to
    `decisions`, `scout`, `opened`, `transcript` (what home heard in a voice
    note, as text, for the routines to read instead of transcribing;
    paulgsc/server#463), `spoken` (the same of a note said with Speak,
    invariant 23; paulgsc/some-ui#4724), `leetype-log` (how each finished LeetType session
    went, invariant 18; paulgsc/some-ui#2027), `index` (home's bookkeeping
    for the Jobs routine and for the reflections routine, computed from
    these tables, with `voice_note`'s, and kept in none of them;
    paulgsc/server#509), `reflection` (each written reflection home
    keeps, as the routine's minimum, invariant 29; paulgsc/some-ui#2178),
    `prompt` (each drama prompt home keeps, as the routine's minimum,
    invariant 31; paulgsc/some-ui#2179; and each Rust Rounds ask, with
    the paste a `try` ask names, invariant 31; paulgsc/server#1584), `feedback` (each note on the
    call's or Playoff Delta's episodes home keeps, invariant 38;
    paulgsc/some-ui#2745, paulgsc/server#985) and
    `pickup` (each Studio take the owner moved to `ready-for-pickup`, once
    heard: its labels and what home heard, never the move's comment and never
    audio; paulgsc/some-ui#2875, CONVEYOR3) and `snips` (each capture's list
    of snips, its `manifest.json` without whitespace: records of screens of
    the app on sample data, never a picture and nothing of a person; put
    after the snips pickup's pass, from bundles it checked whole, the newest
    captures' included, C2540; paulgsc/server#1082).
    The poller also holds one connection open to the mailbox's bell
    (`mailbox::bell`, paulgsc/server#500), outbound like every request it
    makes, with the same `MAILBOX_TOKEN` in its `Authorization` header and
    never in the URL. On it, home reads only a ring, `{"ring":"<folder>"}`,
    which names a folder and nothing of a file, and sends only `ping`. A
    ring, a (re)connect's catch-up (no sooner than 15 minutes after the last
    pass), a file home files for the mailbox, and the
    backstop timer (hourly while the bell is held, `mailbox::INTERVAL`, and
    every 15 minutes while it isn't, `mailbox::UNHELD`) each run the same pass, one at a
    time, so what the poller reads and writes is the same whatever woke it.
    Nothing here listens on a port.
    - `mailbox_item`, written only by the poller: each file it kept from
      those seven folders, its bytes as the mailbox held them (they must
      match the listing's SHA-256 and parse as JSON), its hash, size and
      sequence number, and when home read it. Read only by
      `GET /jobs/digests` and `GET /jobs/briefs` (`brief`'s digests, and its
      briefs and prep plans, the latter in the order they arrived after the
      one the phone last got, from the first without one), `GET /jobs/runs` (the jobs routine's
      `run-jobs-*` records in `run`), `GET /routine/files` (`scene`,
      `drama` and the reflections routine's `run-reflections-*` records in
      `run`; a run record of a routine home does not know is kept, served by
      no route and counted once, `mailbox_repo::Routine`) and `GET /leetype/session-files`
      and `GET /leetype/session-files/:name` (`leetype`, invariant 27), and
      `GET /rust-weeks/:id/replies` (`brief`'s answers to the caller's
      `reading` asks, invariant 31), each for its own subject, and by
      the arrival notice's pass (`jobs_notice`), which reads the same
      `run-jobs-*` records for the poller's subject (invariant 24), and by
      the poller's Jobs index (`mailbox::index`), which reads `brief`: its
      digests, and the decisions and scouts files only Drive held that the
      routine put back there once, by name, and `outcome`, the outcomes and
      applications the mail pass read, and takes when home last took in one of
      those (`jobs_as_of`) from them alone, so a list of Drive's takes
      arriving moves no index; and by its reflections index
      (`mailbox::index::reflections`), which reads `scene` and `drama`; and
      by `PUT /voice-notes/:id` (`voice_repo::on_drive::match_take`), which,
      when it stores a `studio` note, reads its own subject's lists of
      Drive's takes in `brief` (`drive-takes-*`) made no earlier than a day
      before the note was recorded, and only their `at` and SHA-256s (the
      owner's decision on paulgsc/some-ui#2416, approved 2026-11-01). A
      list of Drive's takes is read by the poller from the bytes it is
      keeping, in the transaction that keeps it, and again by that route,
      in the transaction that stores a take it names: each `studio` voice
      note home holds whose SHA-256 it names is recorded in
      `studio_take_on_drive` (invariant 23), and nothing else of it is kept
      beyond the file itself. An answer to a pickup is read by the poller
      from the bytes it is keeping, in the transaction that keeps it: the
      take it names moves to `picked-up` with its issue
      (`voice_repo::conveyor::pick_up`, invariant 23) only while the take's
      newest move is still the ready move it names by number, and nothing
      else of it is kept beyond the file itself. An application read in mail
      is read by the poller from the bytes it is keeping, in the transaction
      that keeps it: it is recorded in `jobs_event` as an `applied` event
      with `"source": "mail"` (invariant 16), and in that transaction the
      outcomes kept and waiting on its posting are read back from
      `mailbox_item` and recorded (`ITEMS_PER_PASS` of them). A reply waiting
      on the owner is read the same way and recorded as a `mail-waiting`
      event at once, how a step settled as a `step-settled` event, what a
      message says of an appointment as a `step-booking` event, and that an
      application goes on as a `going-on` event. An outcome read
      in mail is read the same way: it is recorded in `jobs_event` as an
      `outcome` event with `"source": "mail"` when the record holds its
      application. Otherwise it waits, kept, until an application read in
      mail records it, or a later process's first
      passes read it back from `mailbox_item` once the record holds its
      application, and record it then (`record_waiting_outcomes`,
      `ITEMS_PER_PASS` a pass; a head batch no build takes any more holds
      back those behind it, latent, paulgsc/server#1414).
    - `mailbox_outgoing`, written only by `PUT /jobs/files/:name`,
      `PUT /routine/opened`, `PUT /routine/reflections/:id`,
      `PUT /routine/prompts/:stamp`, `PUT /rust-weeks/:id/pastes/:at` (the
      paste a held `try` ask names, invariant 31), `PUT /feeds/:feed/notes/:id` and the
      poller's `file_transcripts`, `file_pickups` and `file_leetype_logs`: a
      decisions or scouts file the phone filed, which of the routine's
      lessons it opened, a written reflection, a drama prompt, a Rust Rounds
      ask or the paste a `try` ask names, a note on an episode, a transcript, a Studio take's pickup, or a LeetType session's
      log, its bytes, hash and when.
      The jobs route files a decisions or scouts file as the phone sent it,
      a voice note it names by the phone's id included (paulgsc/server#508;
      until then it refused one, which only routed the owner through Drive):
      an id is text, the note's audio is `voice_note_audio`'s (invariant
      23), and what home heard in it reaches the routine as the transcript
      below, under that id. Nothing in the file points at audio, and
      sending to home is the default (paulgsc/some-ui#2174). The routine
      route builds its file itself, as
      `opened-<stamp>.json`: `<folder>/<name>` of each lesson (`scene` or
      `drama` and a mailbox name), at most 100 told by the phone, then those
      of the last 30 days any earlier list of the subject's names, since the
      routine reads the newest list alone and each phone tells only its own;
      and home's time, nothing
      else (owner, 2026-10-24: the routine keeps three lessons not opened).
      `GET /routine/files` answers which of the files it lists any of these
      lists names, as `opened`, so each of the owner's phones marks what
      either opened (HS5, paulgsc/some-ui#4050). Any session of the caller's
      own reads it, a browser's too: `opened` is names only.
      The reflections route files each written reflection it keeps for the
      first time (invariant 29), in the transaction that keeps it, as
      `reflection-<id>.json` in `some-ui.reflection/1`: the reflection's id,
      the session it is about, when it was written and the typed line, and
      nothing else (paulgsc/some-ui#2174, decision D2: the routine's
      minimum). A reflection sent again files nothing.
      The prompts route files each drama prompt it keeps for the first time
      (invariant 31), in the transaction that keeps it, as
      `drama-<stamp>.prompt.json` in `some-ui.drama-prompt/1`: the prompt's
      stamp and its markdown, and nothing else (the same decision D2;
      paulgsc/some-ui#2179). Its scene notes are named in it by id only;
      what home heard in each goes as its transcript. A prompt sent again
      files nothing. Under a `rust-` stamp the same route files the Rust
      Rounds ask as `<stamp>.prompt.json` in `some-ui.rust-ask/1`
      (its stamp, `ask`, `due` and `ref`), and, for a `try` ask whose paste
      home holds, `<stamp>.paste.json` in `some-ui.rust-paste/1` (the
      stamp, the ref and the paste's text); a paste that arrives after its
      ask is filed by `PUT /rust-weeks/:id/pastes/:at` (invariant 31,
      paulgsc/server#1584).
      The episode notes route files each note on the call's or Playoff
      Delta's episodes it keeps for the first time (invariant 38; a note on
      any other feed is filed nowhere, paulgsc/server#985), in the transaction that keeps it, as
      `feedback-<id>.json` in `some-ui.episode-note/1`: the note's id, feed,
      episode, moment, categories, the voice note id of its take or `null`,
      and when it was written, and nothing else (not when it reached home).
      Its take is named by id only; what home heard in it goes as its
      transcript. A note sent again files nothing.
      The poller files each `voice_transcript` row that heard something
      (a silence and a failure only as below) of a note said for `reflection`, `jobs`,
      `scene`, `studio`, `rust-round` (a Rust Rounds tutor reads what was
      said on each card; paulgsc/some-ui#2237), `interview` (the interview
      week's routine reads each answer and read; paulgsc/some-ui#2932) or
      `quickfire` (Quickfire's routine reads the reasons; paulgsc/some-ui#4472), the
      kinds a routine reads and
      the mailbox's `transcript` folder takes (never a game bite, a
      grammar-lens take or a LeetType spoken answer; paulgsc/some-ui#2180; nor
      a hunch, a day said for Clock or a reason for letting an ask pass;
      a note said with Speak, a `soundbite`, by the wing it was begun in,
      below),
      and never of a note but a Jobs note the owner set aside before it was
      filed (`voice_note_set_aside`, invariant 23, read again in the
      transaction that files it). Each carries home's verdict on it
      (`voice_transcript_verdict`, paulgsc/server#908); and one of any of
      these kinds home found silent, or every attempt failed on
      while no model has heard it, is filed too, with no text, no words and
      no language beside its `nothing_said` or `failed` verdict, so no
      routine waits for words that never come (paulgsc/server#1669; a silence
      kept before verdicts were is filed as `nothing_said`, and none is stored). All as `transcript-<note>-<n>.json` in
      `some-ui.voice-transcript/1`: the note's id, what it was said for and
      which one, when it was recorded, the text, its language and model, and
      when home heard it. That is text; nothing in it points at audio, and the
      mailbox refuses a body that carries audio or a Drive link.
      The poller files a pickup for each Studio take on the conveyor whose
      newest move put it at `ready-for-pickup` and whose newest transcript
      that heard something holds text, as `pickup-<note>-<seq>.json` in
      `some-ui.take-pickup/1`, `<seq>` being that ready move's number: the
      take's id and `ref`, that text, its labels (`[]` for none) and the
      ready move's `at` and number. Never the move's comment (the owner,
      call C296, 2026-11-13: "labels go, the per-move comment stays home"),
      nothing else of the take, and nothing that points at audio. It reads
      the take again in the transaction that files, and builds a pickup
      once: a name already filed is never built again, so a later transcript
      changes no byte the routine was handed.
      The poller files each finished LeetType session's log as
      `log-<session>.json`, then `log-<session>.r<n>.json` for a later copy,
      in `some-ui.leetype-log/1`: the session, the session file it started,
      and every event `leetype_session_event` holds of it (invariant 18),
      which holds no soundbite (`ticks`, `prompt`, `rubric`, `typed`) and no
      audio.
      The poller puts the Jobs index as `index-jobs-<stamp>.json` in
      `some-ui.routine-index/1` (paulgsc/server#509, HF7), computed from this
      invariant's own tables and the ids of the Jobs notes the owner deleted
      (`voice_note_deletion`), which it waits for no more unless a transcript
      was filed first (#1702), and nothing else: the digests in `mailbox_item`,
      the decisions and scouts files and Jobs notes' transcripts in
      `mailbox_outgoing` that the mailbox took, and the decisions and scouts
      files only Drive held that the routine put back in `brief` once
      (`mailbox_item`; the mailbox's MB2 backfill, which it takes only under a
      name dated before 2026-11-04, paulgsc/some-ui#2393), and the outcomes and
      applications the mail pass read (`mailbox_item`, folder `outcome`). The index is a view of those records, not a record
      (owner, 2026-10-31,
      https://github.com/paulgsc/server/issues/509#issuecomment-6547096403):
      no table here holds it, not `mailbox_outgoing`, `mailbox_handed` or
      `mailbox_archive`, so it adds no writer to any of them, and what the
      poller remembers of the last one (what it was computed from) is in
      memory (`mailbox::index::LastIndex`). The mailbox keeps only the latest
      per routine. It carries only what the
      routine needs to know what to read: the day it was computed and the
      last day its queue holds before an open pick lapses, when home last took in
      what it counts, the names of the files it counted (and which of them
      came from the backfill) and of those that did not read, the open and lapsed picks (each one's digest day, id, track,
      fingerprint, title, company and, while open, its posting's link) and
      each track's free slots, the files no digest has read with the event
      and scout ids in them already taken in, each voice note still waited
      on by its file name, the phone's id for it and its newest transcript's
      name and hash, the fingerprints already picked or named, and
      `applications` (paulgsc/some-ui#4295; the owner's yes of 2026-12-23), so
      no routine needs a decisions file the mailbox has archived: for the last
      150 days, each pick taken (its digest day, id, fingerprint, company,
      title and place, the decision that stands and what its debrief said came
      of it), each outcome recorded on the phone and the answer that stands
      for each next step; for good, the id of each outcome read from mail that
      was taken back; and how the scores did, as counts by track and tenth,
      with no job named. No file's body beyond those fields, no note's words,
      no reason for a no, and nothing that is or
      points at audio; the mailbox refuses a body that carries audio or a
      Drive link. It is put only when something it counts has arrived, the
      owner has deleted a Jobs note or an open pick has lapsed since the last one the mailbox answered, never
      for the day turning alone, so an idle pass puts none.
      The poller puts the reflections index as
      `index-reflections-<stamp>.json` in the same schema, a view of the same
      kind (the same decision), computed from this invariant's own tables and
      `voice_note`'s metadata, the ids of the reflection and scene notes the
      owner deleted (`voice_note_deletion`) and nothing else: the scenes and dramas in
      `mailbox_item`, and there too each record of the routine's own runs that
      names the groups Drive answered, by their bases and the `asOf` of the index
      the run read
      (paulgsc/some-ui#4415); the written reflections, drama prompts and lists of
      opened lessons in `mailbox_outgoing` that the mailbox took and home
      has not archived (`mailbox_archive`), which are what
      `written_reflection` and `drama_prompt` keep as the routine may read
      it (invariants 29 and 31), so it reads neither of those tables; each
      reflection or scene note's id, what it was said for and which one, and
      when it was recorded and home took it (`voice_note`, never
      `voice_note_audio`), but for
      a note the owner set aside (`voice_note_set_aside`, invariant 23),
      which it counts no longer and a prompt naming it, or one deleted, waits
      on no longer; and those notes' transcripts in `mailbox_outgoing` that the
      mailbox took, each read only for whether it has words. It
      carries only what the routine needs to know what to read: when home
      last took in what it counts and the first moment still to come at
      which it would say something else (`validUntil`), the names of the
      files that did not read, the bases the scenes answer and the prompts
      the dramas answer, every word id the scenes' decks use with its
      dictionary form, the latest three scenes' names, bases, folder names,
      levels and genres, how many of the routine's lessons wait unopened and
      which, by `<folder>/<name>`, and the name of the list of opened
      lessons it went by, each group of reflections, written or spoken, no
      scene answers and no run says Drive did (its base, session id, day, its written reflections'
      names, when the newest was written or said and whether two hours have
      passed since) and each drama prompt
      no drama answers (its name and stamp), each with the ids of its voice
      notes (and, for a prompt, their file names), each note's newest
      transcript's name and hash, and whether it still waits on one, since
      when and until when. No reflection's, prompt's or transcript's words
      (a prompt is read only for the line that names its notes by id), and
      nothing that is or points at audio; the mailbox refuses a body that
      carries audio or a Drive link. It is put only when something it counts
      has arrived or left, or a moment it carries has passed, since the last
      one the mailbox answered (a group's two hours, a note's two-day wait, a
      lesson leaving the unopened window), so an idle pass puts none.
      The poller puts the weekly call's index as `index-call-<stamp>.json` in
      the same schema, a view of the same kind (paulgsc/some-ui#2635, ST36),
      computed from `call_week` alone: every week of the call home holds, by
      its first and last day and the SHA-256 of the bytes home keeps, newest
      first, and when home last took one. `call_week` is not subject-scoped
      (the weeks say what merged in two public repositories, read from
      `paulgsc/testing` by `call_weeks`), so the index is the same whichever
      subject the pass is for. No week's words. It is put only when home has
      taken a week since the last one the mailbox answered, so an idle pass
      puts none, and none at all before home holds a week.
      The poller puts the phones' index as `index-phones-<stamp>.json` in the
      same schema (paulgsc/some-ui#4345; the owner, 2026-12-24, asked whether
      home may "post that small status note (versions and counts only) to the
      online mailbox": "yes"), read from `phone_running`, `auth_session` and
      `voice_note`: the commit home runs, each paired phone's build under a
      number (1, 2, ...) and never its name or pairing id, and, by what a
      recording is said for, how many home holds, wait and were refused.
      Nothing else a phone tells (invariant 44). It is put only when it would
      say something the last one the mailbox answered did not, so an idle pass
      puts none, and none at all before a phone has told.
    - `mailbox_transcript`, written only by the poller, in the transaction
      that files the transcript: which transcript (note and model) it filed
      and the number `n` its name carries, decided once as the note's next,
      so a better model's transcript goes under a new name and none is filed
      twice.
    - `mailbox_leetype_log`, written only by the poller, in the transaction
      that reads the session's events and decides it: which session,
      `through`, the largest `leetype_session_event` rowid the decision
      covered (the high-water mark a pass reads above, so an idle pass reads
      two index probes and no history, invariant 18), and either the number
      `n` its filed log's name carries, decided once as the session's next,
      or, for a session the poller cannot file (an event that does not read
      back, no `started` event, a body over the mailbox's 1 MiB), `refused`
      and why. A refusal is recorded, so the mark moves past it and no run of
      refusals holds back the sessions after it; nothing of it goes to
      `mailbox_outgoing`, and the session's events stay in
      `leetype_session_event`: only the mailbox copy is skipped, until an
      event of it arrives and it is decided again.
    - `mailbox_handed`, written only by the poller: one row each time it
      handed a filed file over and heard an answer, final but for `refused`
      (the mailbox's own words), which is handed again
      (`mailbox_repo::REFUSED_TRIES`, paulgsc/some-ui#3508). A file that can
      never be taken as it is (a bad name, a body over the ceiling) is
      `unfit`, and final (server#1172).
    - `mailbox_archive`, written only by the poller with the archive token
      (invariant 21): each file it archived from any folder, its bytes as the
      mailbox held them (they must match the listing's SHA-256), its hash,
      size, sequence number, when it was first put and when home stored it.
      Read only by the poller, to put a file back when the routine asks, to
      ask again for a file of the six kinds below whose ask heard no
      answer, and, by name and when it was stored only, for the reflections
      index to leave out a reflection, prompt or list of opened lessons home
      archived.
    - `mailbox_archive_answer`, written only by the poller with the archive
      token (invariant 21): the mailbox's answer each time home asked it to
      drop a written reflection, a drama prompt, a note on an episode, a
      pickup or its answer, or a Quickfire key home
      holds in `mailbox_archive` (`archived`,
      `unchanged`, `mismatch`, `refused` or `gone`), and when. Any answer is
      final, as a hand-off's is.

    No row of the seven is updated (each table's trigger aborts an
    `UPDATE`), replaced (other bytes under a held or filed name are refused,
    and nothing writes `INSERT OR REPLACE`, which SQLite runs no `UPDATE`
    trigger for) or deleted but with the account, by the sweep and the
    migration's triggers (invariant 12). Every write holds
    `auth::DeletionLock` (invariant 9): the route through `SubjectId`, the
    poller around each write. The poller's token (`MAILBOX_TOKEN`) is held in a
    `mailbox_kit::Token`, which prints `[redacted]` and has no `Display`; it
    reaches no log line, and neither does the mailbox's URL or a file's body
    (errors are logged by kind, and the transport strips the URL from its
    errors). No audio is stored in them: home holds audio only in
    `voice_note_audio` (invariant 23), and the mailbox never carries it.
    *Enforced by* `mailbox_repo`'s `the_tables_hold_exactly_their_described_columns`,
    `a_held_name_is_not_kept_twice`, `a_filed_name_is_not_filed_twice`,
    `no_row_is_ever_updated`, `nothing_is_kept_for_a_subject_with_no_account`,
    `the_copy_leaves_with_the_account`,
    `transcripts_wait_to_be_filed_oldest_first`,
    `each_transcript_of_a_note_takes_the_next_number_once`,
    `a_session_is_due_again_only_once_an_event_of_it_arrives_after_its_log`,
    `a_refused_session_moves_the_mark_and_is_due_again_only_with_a_new_event`,
    `the_due_query_reads_only_what_arrived_after_the_mark`,
    `the_jobs_index_counts_what_the_mailbox_took_and_its_time_is_the_newest_of_those`,
    `the_reflections_index_counts_what_the_mailbox_took_and_its_time_is_the_newest_of_those`,
    `the_jobs_index_counts_the_mail_pass_outcomes_and_applications_alone`
    and `a_note_set_aside_leaves_what_the_routines_read`;
    `mailbox::index::applications`'s
    `the_lists_go_back_a_hundred_and_fifty_days_and_no_further`,
    `none_of_the_owners_words_are_sent_nor_why_they_said_no` and
    `an_entry_the_mailbox_would_refuse_is_left_out_and_its_file_named`;
    `mailbox::index`'s
    `the_same_rows_give_the_same_bytes_in_a_fixed_order`,
    `a_waiting_note_carries_its_id_and_its_newest_transcript_and_a_done_one_is_gone`,
    `valid_through_is_the_day_before_the_first_open_pick_lapses` and
    `a_backfilled_file_counts_as_the_phones_and_says_where_it_came_from`;
    `mailbox::index::reflections`'s
    `written_reflections_group_by_session_and_los_angeles_day` (which also
    finds no reflection's words in the index),
    `a_prompts_notes_are_the_ones_it_names_in_the_order_said` (no prompt's
    words), `a_groups_unheard_note_waits_two_days_from_its_newest_put_then_is_missed`
    and `the_same_rows_give_the_same_bytes_until_valid_until`;
    `mailbox::pass`'s
    `a_sha_mismatch_is_not_kept`, `a_non_json_body_is_not_kept`,
    `nothing_is_written_for_a_deleted_subject`,
    `a_conflict_or_a_refusal_is_final_and_not_handed_again`,
    `a_filed_file_is_handed_over_as_filed`,
    `a_filed_reflection_is_handed_to_its_folder_as_text`,
    `a_filed_prompt_is_handed_to_its_folder_as_text`,
    `a_transcript_is_filed_and_handed_once_as_text_and_a_better_models_under_a_new_name`,
    `no_transcript_is_filed_for_a_deleted_subject`,
    `no_transcript_text_or_mailbox_url_reaches_a_log_line`,
    `the_routines_session_files_are_kept_and_a_bad_one_refused_and_counted`,
    `a_sessions_log_is_filed_and_handed_with_what_home_holds_and_no_soundbite`,
    `a_session_that_cannot_be_filed_is_refused_and_the_next_still_goes`,
    `refusals_never_hold_back_a_later_session_and_a_refused_one_is_retried_with_new_events`,
    `no_leetype_log_is_filed_for_a_deleted_subject`,
    `the_index_is_put_on_the_day_a_pick_lapses_and_on_no_other_quiet_day`,
    `the_jobs_index_is_put_when_what_it_counts_moves_and_only_then` (which
    also finds no index row in any table), `a_file_the_mailbox_turned_down_is_not_counted`,
    `a_backfilled_file_in_brief_is_counted_and_said_to_be_backfilled` and
    `a_brief_is_kept_only_when_it_reads_as_one`, `jobs_repo::brief`'s
    `the_job_desks_samples_read_under_their_own_names` and
    `a_file_off_the_schema_is_refused`, `mailbox_repo`'s
    `briefs_after_answers_briefs_and_preps_in_arrival_order`, and
    `handlers::jobs`'s `briefs_are_served_verbatim_in_arrival_order_a_page_at_a_time`, and its fake
    transport, which fails a `GET` of anything but the folders home reads and
    a `PUT` of anything but `decisions`, `scout`, `opened`, `transcript`,
    `leetype-log`, `index`, `reflection`, `prompt` or `feedback`; `mailbox_kit`'s
    `the_token_never_appears_in_a_debug_or_an_error`; `handlers::routine`'s
    `files_answer_the_callers_own_scenes_and_dramas_newest_first`; and
    `handlers::jobs`'s `digests_answers_only_the_callers_own` and
    `files_take_a_file_that_names_a_voice_note`; and `handlers::routine`'s
    `a_written_reflection_is_kept_once_and_filed_once_as_text` and
    `a_drama_prompt_is_kept_once_and_filed_once_as_text`; and
    `handlers::episode_notes`'
    `a_note_is_kept_once_and_filed_once_for_the_mailbox`.
    *Not enforced:* that nothing else writes these tables, which a
    `git grep -n 'mailbox_item\|mailbox_outgoing\|mailbox_handed\|mailbox_archive\|mailbox_transcript\|mailbox_spoken\|mailbox_leetype_log' -- '*.rs'`
    shows today and review keeps; and what a digest or a session file says,
    which is the routine's.

20. *Retired (2026-10-23).* It held home's D1 usage collector to one
    Cloudflare analytics read that kept nothing but gauges. The collector was
    removed: Cloudflare's own D1 Metrics page shows the same numbers, and
    home no longer asks Cloudflare anything.

21. **Home archives a mailbox file only once it holds the bytes, and puts
    back only those bytes.** The mailbox is where the routine and home meet,
    not the record (owner, 2026-10-23). With `MAILBOX_ARCHIVE_TOKEN` (the
    Worker's `archive` role, a token apart from `MAILBOX_TOKEN`), each pass
    of `file_host`'s `mailbox` poller takes the files live in any folder for
    long enough, at most `ITEMS_PER_PASS` of them, in every folder but six
    (`mailbox::pass::ARCHIVES`): `spoken`, below; `index`, a view home computes again; `outcome`,
    read in mail, which stays live in the mailbox until archiving it is
    decided; `snips`, which home keeps no copy of (paulgsc/some-ui C946); and
    the deploy relay's `deploy` and `deployed`, which are envctl's, not
    `file_host`'s. Long
    enough is 30 days, the mailbox's own floor, for what the owner said or
    wrote (`transcript`, `spoken`, `reflection`, `prompt`, `pickup` and
    its answer in `picked`; the owner, 2026-12-23, paulgsc/server#850), and
    `MAILBOX_ARCHIVE_DAYS`, at least that, for the rest, a note on an episode
    among them while home can't tell whether the routine filed it (paulgsc/server#1713)
    (`mailbox::pass::days_live`), each with an hour more, so that a difference under
    an hour between the two clocks has the mailbox refuse none for good. A note
    said with Speak, in `spoken`, goes sooner: once every run it is for has
    told the mailbox that it read it (`readAt` in the listing; the owner,
    2027-01-01, paulgsc/some-ui C3223). That folder has a walk of its own
    (`mailbox::pass::walk_spoken`), its asks included, of at most as many
    files, made only when one is owed: the mailbox rang, the process started,
    a walk stopped short, or a day has passed and a note may still be there
    (`SpokenWalked`, in memory). One that leaves unread at its age is counted
    apart (`aged_unread`). For each it reads the bytes, checks them
    against the listing's size and SHA-256, and stores them in
    `mailbox_archive`, committed, under the deletion hold. Only then does it
    ask the mailbox to archive the file, naming that SHA-256 in `If-Match`,
    so the mailbox drops nothing but the bytes home holds. A file home could
    not store (other bytes already under its name, no account) is never asked
    for, and neither is a file from a folder home reads (`brief`, `scene`,
    `drama`, `run`, `leetype`, `picked`) that `mailbox_item` does not hold, so the phone never loses one
    to the archive. A written reflection, a drama prompt, a note on
    an episode or a pickup is archived the same way, with two differences that keep a pass
    with nothing to do from asking anything of its folder: the poller lists
    `reflection`, `prompt`, `feedback` or `pickup` only once a file it filed
    there has been taken (or already held) by the mailbox for its folder's wait and is not in `mailbox_archive`
    (`mailbox_repo::filed_due`, which reads home's own tables), and it never
    lists the asks for one (`mailbox::pass::ASKS`), since the routine cannot
    ask any of them back (paulgsc/some-ui `apps/mailbox`, `ASKED`); a
    pickup's answer, in `picked`, goes only once the mailbox has let its
    pickup go (`mailbox_repo::picked_due`, `pickup_gone`), so the routine
    never finds a take without its answer. A Quickfire key
    (`quickfire-key`) is home's to file or read in no other way, so its
    folder is listed only while a set home has held for the wait has a key
    not archived (`mailbox_repo::quickfire_keys_due`), and not again until a
    walk could find more than the last did
    (`mailbox::pass::KeysWalked`, in memory). The others' words are
    `written_reflection`'s, `drama_prompt`'s and `episode_note`'s in any case
    (invariants 29, 31 and 38). Storing one makes it due no more, so a
    listing would never find it again: the poller records the mailbox's
    answer to each ask to archive one (`mailbox_archive_answer`), and one it
    stored whose ask
    heard no answer (it never reached the mailbox, its answer was lost, or
    home restarted between the two) is asked for again by its name and the
    SHA-256 home holds, without listing the folder
    (`mailbox_repo::unanswered_archives`, home's own tables again), until
    the mailbox answers; one it had already dropped answers `unchanged`. When the routine asks for an archived file again, the poller puts
    back the bytes `mailbox_archive` holds for it, and the mailbox takes only
    the bytes it archived. One kind it declines: words said with Speak that are
    to stay home since (`kept_home`, invariant 23), whose ask stays open. Nothing here deletes: an archived file's bytes
    are home's, and the mailbox keeps a row about it for good. Deleting the
    account deletes `mailbox_archive` with the rest (invariant 12), and an
    archived file then exists nowhere: the mailbox kept only its row.
    **The one exception is home's index** (owner, 2026-10-31,
    https://github.com/paulgsc/server/issues/509#issuecomment-6547096403):
    the archive copies records, and a view home recomputes from records it
    keeps is not one. The Jobs index and the reflections index (invariant
    19) are such views: the mailbox keeps only the latest per routine and
    drops the one before in the write that takes the new one, home neither
    archives one nor answers an ask for one, and the routine cannot ask (its
    `ask` rights leave `index` out).
    Nothing is lost by that: every record the index was computed from is in
    this invariant's tables, and the next pass computes the same bytes from
    them. The weekly call's index and the phones' are such views too, of
    records home keeps elsewhere: `call_week` and `call_week_revision`, and
    `phone_running`, `auth_session` and `voice_note` (with the commit home
    runs).
    *Enforced by* `mailbox::pass`'s
    `archiving_walks_every_folder_but_the_index_and_what_is_never_archived`,
    `the_owners_words_leave_after_thirty_days_and_nothing_else_does`,
    `a_transcript_goes_after_thirty_days_while_a_digest_of_its_age_stays`,
    `a_spoken_note_goes_home_once_it_is_read_and_an_unread_one_at_its_age`,
    `the_spoken_folder_is_listed_only_when_a_note_may_be_ready_to_leave`,
    `read_notes_behind_many_that_stay_all_leave_over_a_few_passes`,
    `a_spoken_note_asked_back_returns_and_a_walk_cut_short_is_made_again`,
    `an_answer_is_archived_only_after_the_take_it_answers`,
    `an_answer_whose_take_is_still_live_stays_beside_one_that_goes`,
    `a_file_thirty_days_old_by_minutes_waits_for_the_clocks_to_agree`,
    `a_take_and_its_answer_whose_archive_heard_no_answer_are_asked_for_again`,
    `an_idle_pass_makes_twenty_seven_requests_and_none_reaches_the_index`
    (whose fake fails any archive-token request to `index`),
    `an_old_file_is_stored_home_before_the_mailbox_drops_it_and_a_young_one_stays`,
    `a_file_home_cannot_store_stays_live`,
    `a_digest_the_feed_does_not_hold_is_not_archived`,
    `the_routines_word_sets_and_dramas_are_kept_like_digests`,
    `an_ask_is_answered_from_home_and_one_home_lacks_stays_open`,
    `a_pass_archives_at_most_twenty`,
    `an_old_reflection_is_archived_once_and_its_asks_are_never_listed`,
    `a_reflection_whose_archive_heard_no_answer_is_asked_for_again`,
    `an_idle_pass_asks_nothing_of_reflections`,
    `an_old_prompt_is_archived_once_and_its_asks_are_never_listed`,
    `a_prompt_whose_archive_heard_no_answer_is_asked_for_again`,
    `an_idle_pass_asks_nothing_of_prompts`,
    `an_old_episode_note_is_archived_once_and_an_idle_pass_asks_nothing_of_notes` and
    `an_episode_note_whose_archive_heard_no_answer_is_asked_for_again`; `mailbox_repo`'s
    `an_archived_name_holds_one_body_and_hands_it_back`; `MailboxContext`'s
    refusal of an archive token equal to `MAILBOX_TOKEN` or of fewer than 30
    days (`a_disabled_mailbox_spawns_nothing`); and, in the mailbox, MB5's
    trigger that lets an item go only once its `archived` row is written (an
    `index` item excepted, which goes once a newer one of its routine is live).
    *Not enforced:* that `archive_old` stores before it asks, beyond those
    tests, which review keeps by reading the function's order.

22. **Every subject-scoped table is named in what deleting an account
    erases.** "What deleting an account erases" gives each table in
    `subject::SUBJECT_SCOPED_TABLES` a kind, the unit the Account screen
    tells the person, so a table that deletion erases cannot go unsaid by being
    left off the list (#452: archived mailbox files went with an account
    before the screen said so). A table is listed once. `game_bite` is a
    voice note's, so it is listed under voice notes, and that kind's words
    name game bites (the Account screen's words follow, by review).
    *Enforced by* `file_host::privacy`'s
    `every_subject_scoped_table_is_named_in_what_deleting_erases`, which fails
    on a subject-scoped table the list omits, a name it lists that is not one,
    and a table listed twice. Whether the owner's deletion should first make
    a durable copy, and the screen say so, waits with invariant 9 (#510).
    *Not enforced:* that the screen says each kind. The words live in another
    repository (paulgsc/some-ui, `apps/www/src/lib/auth/account-erases.ts`),
    and nothing there can read this list; a kind added here is added there by
    review.

23. **Home holds audio only as voice notes, append-only, and keeps them.**
    `voice_note` describes each voice note the phone sends home
    (paulgsc/server#460): what it was said for (`reflection`, `jobs`,
    `scene`, `game`, `studio`, `soundbite`, `lens`, `leetype`,
    `rust-round`, `interview`, `hunch`, `day`, `quickfire` or `jobs-answer`; since C1893 the kinds are
    held by the type, `voice_repo::Of`, and no CHECK lists them) and which one, when the phone recorded it and when it reached
    home, its container (`audio/webm`, `audio/ogg` or `audio/mp4`), its size
    and SHA-256. `voice_note_audio` holds its bytes as the phone sent them,
    written in the same transaction. **A game bite is a voice note** (owner,
    paulgsc/some-ui#2074, "Decided" 1, 2026-10-26: bites are voice notes;
    paulgsc/some-ui#2079, GWB5): one said for `game`, its `ref` the game's id
    (ESPN's event id, as the phone names it), or `day:YYYY-MM-DD` for a bite
    said with no game known (paulgsc/some-ui#3721, GWB22), whose audio is
    kept as every note's is. Such a day bite may also keep the phone's UTC
    offset when it was said (`game_bite.tz_minutes`), a hint only. A UTC
    offset says roughly where in the world the phone was (a band of
    longitude, about a time zone's width), so it is coarse location, kept
    only as the phone said it and never logged. Placing a day bite in a game
    is a follow-up (call C1847); `bite_match.placed_in` will then name that
    game, public game data, and no row carries it until then. What the bite was said about and what the screen showed is
    `game_bite`'s row beside it, keyed as the note is (the game is the
    note's `ref`, held there only) and written in the same transaction as
    the note and its audio: in short, the scenario and how it came to be
    said, the offer, the live strip and context line the screen showed, and
    when and how it was said; `voice_repo::SaidBite` lists every field. A
    bite names its scenario unless it was said first: on the phone, "Say it
    first" is talk, then pick what it was about from what could be happening
    then, or leave it for later (paulgsc/some-ui#2080, GWB6), so a bite
    said first names the scenario picked after it, or none when it was left
    for later, and its `how` still says it was said first; a bite is never
    rewritten, so home's later mapping of one left for later (the
    reconciler, GWB7) goes in its own table
    (`20261028000300_let_a_said_first_bite_keep_its_scenario`). That table
    is `bite_mapping`, and beside it `bite_match` holds which play each bite
    was matched to (paulgsc/some-ui#2081, `20261113000500_create_bite_match`):
    both name the bite by id and hold only the scenario, ESPN's play id,
    versions and times (and, in `bite_match`, the game a bite said with no
    game known was placed in or why none: `placed_in`, `reason`), never what
    was said or the screen's strip. Both are
    append-only (a later pass is a new row, and a reader takes the newest)
    and leave with the account by the sweep and their own trigger; no log
    line holds whose bite was matched or to what. Only
    a game note has a bite and every game note has one; a bite's fields on
    any other note are a `422`. A bite is never updated (its trigger aborts
    an `UPDATE`) or replaced (another bite under a held id is a `409`, as
    other bytes are; the phone's clock offset alone is no part of that
    comparison, so a retry that learned it is the same bite and the first
    stored value stays), and leaves with the account by both the sweep and
    its own trigger. No log line `file_host` writes holds a bite's strip or
    context line, or a day bite's UTC offset (`tz`). The first two are the
    game situation the screen showed, not what was said; all three travel in
    the request's query, so a reverse proxy in front of home that logs
    request URIs would see them, the offset included; this repo does not
    configure that proxy, and nothing here holds it to that. **A Studio take is a voice note** too
    (paulgsc/server#552; paulgsc/some-ui#2260, ST12): one said for
    `studio`, its `ref` the take as `<project>:<shot>:<take>` within the
    rule every `ref` meets, and nothing beside it, so no table of its own
    (`20261030000100_add_studio_to_voice_note`). A redo is a new take under a
    new id, never an update of the one it redoes. A take is sent home like
    every note, heard by the transcriber like every note, and its transcript filed for the mailbox like every
    note's but a game bite's (invariant 19). **Why the owner let an employer's
    ask pass, said aloud, is a voice note** (paulgsc/some-ui#4552, C3095):
    said for `jobs-answer`, its `ref` the ask's event id in the Jobs record.
    It is a kind of its own so that no routine reads it: its audio and its
    transcript stay at home, kept or set aside, where a `jobs` note's
    transcript goes to the mailbox. All the mailbox learns of it is how many
    home holds, as of every kind (`index-phones-…`). *Enforced by*
    `mailbox_repo`'s `the_words_of_a_reason_for_letting_an_ask_pass_never_leave_home`
    for the transcript. **A soundbite, a grammar-lens
    take and a LeetType spoken answer are voice notes** too
    (paulgsc/some-ui#2180, HF5; owner's decision D1 on paulgsc/some-ui#2174:
    home is the record, and the phone lets go only what home has read back):
    said for `soundbite`, its `ref` how it came to be recorded (`direct`,
    `sessions`, `reminder`, or the retired `capture` and `wrap`), or for a
    note said with Speak what it is about, its wing first
    (paulgsc/some-ui#4724; below); for `lens`,
    its `ref` the line read aloud; for `leetype`, its `ref` the session file
    and screen (`<file>:<screen>`). Each carries nothing beside it in these
    tables (`20261101000500_add_takes_to_voice_note`); what the phone wrote
    beside a soundbite or an answer is `study_note`'s (invariant 30). Each is
    heard by the transcriber like every note, and none but a note said with
    Speak has its transcript filed for the mailbox: no routine reads the
    others (invariant 19). **A Rust
    Rounds note is a voice note** too (paulgsc/some-ui#2237, RR6, under
    HOME-FIRST's D1): said for `rust-round`, its `ref` the card as
    `<round>:<card>`, or on a refine card `<round>:<card>:<note>`, naming the
    earlier note it brings back, so the pair is home's record; or, for a
    week's ticket (RR13, paulgsc/some-ui#2688), `<week>:<ticket>` such as
    `2026-w46:QM-311`, which no card's ref can read as, or for the answer to
    a week's opening question n (paulgsc/some-ui#3269, C736),
    `<week>:opening:<n>`, the week it was said in, or for what was in the
    way at a step of a ticket's flow (RR33, paulgsc/some-ui#4055, C2551),
    `<week>:<ticket>:<step>:friction`, step `read`, `academy` or `voice`,
    which is never an answer: a send naming
    one is a `422`, and the week's record lists it from the notes; or for
    what to focus on next (RR34, paulgsc/some-ui#4056), `<week>:FOCUS:<at>`,
    the moment in a paste ref's form, likewise never an answer and listed
    from the notes; or for a reflection said on a reading (RR40,
    paulgsc/some-ui#4156), `<week>:<ticket>:reading:<n>:<at>`, the reading's
    place in its ticket and when the take was started, likewise never an
    answer and listed from the notes
    (`voice_repo::RustRef`; any other `ref` is a `422`). It
    carries nothing beside it (`20261102000100_add_rust_round_to_voice_note`),
    is heard by the transcriber like every note, and has its transcript
    filed for the mailbox like a Studio take's (invariant 19). **An
    interview take is a voice note** too (paulgsc/some-ui#2932, IW1, epic
    paulgsc/some-ui#2931, under the owner's decisions of 2026-11-13): said
    for `interview`, its `ref` the week's question it answers,
    `<week>:<question>` such as `2026-w47:about-you`, or the week's
    teleprompter card it reads, `<week>:read:<card>`
    (`voice_repo::is_interview_ref`; any other `ref` is a `422`). The week
    may be a real, scheduled job step's mock session instead
    (paulgsc/some-ui#3844), `step-mail-18c2f:pay`: an opaque id the
    routine derives from the step's Jobs outcome, held and deleted exactly
    as a week's, and never logged. It carries
    nothing beside it (`20261113002100_add_interview_to_voice_note`), is
    heard by the transcriber like every note, has its transcript filed for
    the mailbox like a Rust Rounds note's (invariant 19), and its audio is
    read back as a Rust Rounds note's is (below). The essay-render exception
    below covers `interview` takes too, under the same four rules (owner,
    paulgsc/some-ui#2931, 2026-11-13; IW6, paulgsc/some-ui#2937, #899).
    **A Quickfire reason is a voice note** too (paulgsc/some-ui#4472): said
    for `quickfire`, its `ref` the set and the card, `2027-w02-react:q1`
    (`rust_round_repo::quickfire::parse_ref`; any other `ref` is a `422`),
    with nothing beside it. It is heard as every other note is, not verbatim
    as an interview take, and filed for the mailbox and read back as one. Only
    a cards essay plays one, under the essay-render exception below: the
    owner's own, from their mailbox.
    `voice_note` and `voice_note_audio` are the only place home
    holds a recording (the catalogue's `activities.audio` is an activity's
    disclosure copy, text), and the Jobs mailbox never carries one
    (invariant 19), **with one named exception: a Rust Rounds essay's
    render** (owner, 2026-11-10, via the Nov 10 coordinator run; recorded on
    paulgsc/some-ui#2691, RR16). Each week's essay video plays the owner's
    takes whole, so home's render of it holds them, under four rules. **A
    week of mock interview's essay render is the same exception, under the
    same four rules** (owner, paulgsc/some-ui#2931, 2026-11-13): one export
    over the essay's kind (`rust_essays`), so each rule below holds for both, an
    interview essay's in its own tables (`interview_essay_video_link`,
    `interview_essay_video_deletion`) and folders (`interview-essays/`,
    `renders/interview-essay/`), its takes its questions' answers and its
    teleprompter cards' reads, each exactly as the week's final names them.
    (a) it is the mailbox subject's only (`rust_essays`), and leaves with
    the account: its rows (`rust_essay_video_link`,
    `rust_essay_video_deletion`, and the interview kind's) go with the account, and the worker removes
    every essay folder whose essay the subject no longer holds within a
    minute, its unfinished render work and any export that stopped half way included; a week more than one
    account holds an essay of is given to none and reached by none, since
    the drive keys an essay's files by its week alone; (b) the takes are copied into the render's input
    (`rust-essays/<week>/takes/`) only while the week waits for its video,
    and removed once the video is made, so after that they are only in the
    video and, always, in `voice_note_audio`; (c) a take a kept essay plays
    that is deleted from My data takes that week's essay video and folder
    with it (`rust_round_repo::essay_video::withdraw`, cause `take-deleted`,
    naming the note beside the note's own receipt), and the week is never
    rendered again, while its script stays in the mailbox; (d) My data says
    the essay video holds the owner's voice (the phone's). Rust Rounds and
    interview takes can be deleted only when home could not hear them
    (paulgsc/some-ui#3076). An essay may answer such a take's item as a
    silence, and then never plays it (HEARD1), or play it anyway; so (c)
    withdraws a week for a deleted take unless the revision given to the
    render and the newest both answer that item as a silence
    (paulgsc/server#912), and a revision that does not read counts as
    playing it. *Enforced by*
    `rust_essays`' `a_kept_essay_copies_its_takes_only_until_its_video_is_made`,
    `an_essay_whose_take_is_deleted_is_withdrawn_and_its_files_go`,
    `deleting_a_take_withdraws_its_week_only_if_the_essay_plays_it`,
    `an_essay_the_subject_no_longer_holds_leaves_the_drive`,
    `an_interview_essay_is_given_from_its_weeks_final_with_its_takes`
    and `an_interview_essay_whose_take_is_deleted_is_withdrawn`, and
    `rust_round_repo::essay_video`'s tests, which run for both kinds. **A
    cards essay's spoken cards are the same exception** (WALK7,
    paulgsc/server#1052, paulgsc/some-ui#3282; owner, 2026-11-20, "add
    it", relayed by the coordinator of run paulgsc/some-ui#3311): an essay
    whose spoken cards name the owner's takes is given them in
    `cards-essays/<key>.takes/` (`cards_essays::pass`, through the one take
    hand-off every essay uses, `essay_media::takes::hand_off`), and the rules hold
    only as far as this says. (a) holds: the takes are the mailbox
    subject's only, and with no subject home's tidy takes back every essay
    given with takes within a minute; (b) holds: the takes folder goes once
    the video is made, and a folder a stopped pass left half written goes
    too; (c) holds (paulgsc/server#1055): a take an essay's spoken cards
    play that is deleted from My data, or whose recording is let go, takes
    that essay's video and folder with it within a minute, whether its
    render has not started, is under way or is done, by the same steps as
    the Rust Rounds essay's: both receipts in `cards_essay_video_deletion`
    (`cards_essay_repo::withdraw`, cause `take-deleted`, naming the note
    beside the note's own receipt, and the link it had), then its input,
    takes, renders and work folders; it is never given to the worker again
    and no list shows it (`cards_essay_repo::gone`), and a video a render
    under way finishes after that is removed by the next minute's tidy,
    while its cut list stays in `cards_essay`; an essay a later one of its
    slug superseded has no such receipt, but a video a render finished of it
    all the same goes too, a public one's once a take it plays is deleted and
    an owner's own at once
    (`no_superseded_essays_video_outlives_a_deleted_take_and_an_owners_goes_at_once`);
    `GET /cards-essays/:key/video` never serves a withdrawn one meanwhile, and an essay never given is
    withdrawn by the pass the same way. Receipts are read as the mailbox
    subject's (`mailbox::pass_subject`), so while none resolves nothing is
    withdrawn; a made video once the account is gone is
    paulgsc/server#1064. Home has no `YouTube` access, so a copy the owner
    uploaded stays theirs to take down: the receipt keeps its link (no
    route serves it yet), and some-ui's My data and Renders words say the
    copy is theirs (the owner, 2026-11-21, via the coordinator
    of run paulgsc/some-ui#3311: "A copy you uploaded to YouTube is yours to
    take down"). A cards essay is kept once,
    so what it plays is its one body's, and a spoken card has no silence to
    play in a take's place (C812): any such take withdraws it. (d) is
    some-ui's side (what My data says of a cards video).
    **A cards essay from the mailbox is its owner's** (paulgsc/some-ui#4472):
    one in `brief` as `cards-essay-<key>.json` can say what they picked in a
    week of Quickfire, so it comes privately, plays its owner's takes, and only
    their account may list it, play it, link it or see it on Studio › Renders.
    It is their `mailbox_item` and nothing else: `cards_essay` has no row of
    it. Every read of an essay goes through the view `cards_essay_held`, which
    says whose each is (`cards_essay_repo::Reader`). Its key has when home
    received it, so it is never another essay's: not a public one's of the
    same name, nor another account's that holds the same file. What a render
    makes after its account is gone is no one's, and goes. Its `YouTube` link
    is in `cards_essay_own_link` and its receipt in `cards_essay_own_deletion`,
    and both leave with the account as every other feed's of the owner's do.
    Once its account is gone no one holds it, and the tidy removes its input,
    takes, video, work, refusal and thumbnail's ask. That runs each minute,
    but waits for a pass under way, and stops no recorder: what a render under
    way still writes goes at the first tidy after it. `/metrics`, which asks
    for no session, counts these essays among the cards essays waiting and
    failed, as it already counts Rust Rounds' and mock interview's, and says
    since when the oldest waits to the end of that hour; never a key, a title
    or whose (`an_owners_essay_waiting_is_a_count_and_an_hour`). The mailbox pass's
    gauges still say when it last ran, so someone who watches both can tell
    about when one came. One from
    `paulgsc/testing` stays public, and no one's. *Enforced by*
    `cards_essays::pass`' `no_copy_of_a_take_outlives_its_video_or_its_note`,
    `an_essay_in_the_mailbox_is_taken_while_the_public_index_fails_and_waits_for_its_take`,
    `an_essay_from_the_mailbox_leaves_the_drive_with_its_account`,
    `every_read_of_an_owners_essay_is_its_accounts_alone`,
    `what_was_said_of_an_owners_essay_goes_with_their_account_and_reaches_no_later_one`,
    `every_kind_of_unheard_or_gone_take_is_said_and_a_wait_is_no_refusal`,
    `a_spoken_card_is_given_its_takes_once_each_is_heard`,
    `a_take_deleted_before_during_or_after_the_render_withdraws_its_essay_for_good`,
    `an_essay_never_given_is_withdrawn_by_the_pass_not_refused`
    and `only_a_deleted_take_an_essay_plays_withdraws_it`, and
    `cards_essay_repo`'s
    `a_private_essay_is_its_accounts_alone_and_leaves_whole_with_it` and
    `an_essay_whose_take_is_deleted_is_withdrawn_both_steps_at_once_linked_or_not_and_leaves_with_the_account`.
    **A conversation essay's podcast and video are the same exception, under
    the same four rules** (the owner, 2026-12-09,
    on paulgsc/server#1345, verbatim: "go with 1"; call C1980; PDG2 d2,
    paulgsc/some-ui#3599): a version the
    pass gives the render worker (`conversation_renders::pass`) is given the
    owner's takes it plays in `conversation-renders/<key>.takes/`, through the
    one take hand-off every essay uses, and the worker writes the owner's
    conditioned voice into its `podcast.wav`, `turns/` and both cuts under
    `renders/conversation-essay/`. (a) holds: the takes are the subject's
    own (the record's), and a deleted account's inputs, renders, work and
    worker logs go by the next minute's pass; (b) holds: the takes folder goes
    once the version's podcast is measured (its `heard` kept), or once a newer
    version supersedes it (it is then never measured, and its input goes whole
    if its podcast was not made yet, so it is never rendered). The owner said
    "made"; the code keeps the folder the one pass longer until measured, so a
    podcast that does not read is made again from it (the coordinator,
    2026-12-09, C1980, both stated side by side). A folder a stopped write
    left half written goes too; (c) holds (paulgsc/server#1426): a take a
    version plays that is deleted from My data, or whose recording is let go,
    withdraws that version, its receipt in `conversation_render_withdrawal`
    (cause `take-deleted`, naming the note beside the note's own receipt),
    then its podcast's and its video's input, takes, renders, work and worker
    logs go within a minute, whether its render has not started, is under way
    or is done (one a render finishes later goes the next minute); it is never
    given again, and a version whose take went before it was given is
    withdrawn the same way; (d) is some-ui's side (what My data says of a
    conversation episode). *Enforced by* `conversation_renders::pass`'
    `nothing_is_given_or_heard_for_a_deleted_account_and_its_inputs_go`,
    `a_write_for_an_account_gone_since_the_read_keeps_nothing` and
    `an_input_without_its_row_or_half_written_goes_and_a_made_podcasts_takes_go`,
    `a_superseded_versions_takes_go_and_its_unmade_podcast_is_never_rendered`,
    `a_deleted_take_withdraws_the_given_version_that_plays_it_and_its_files_go_whatever_its_render`,
    `a_green_lit_versions_video_is_withdrawn_with_its_podcast_and_never_given_again`,
    `a_version_whose_take_went_before_it_was_given_is_withdrawn_not_refused_each_pass`
    and `a_withdrawal_is_kept_once_is_append_only_and_leaves_with_the_account`. A note
    is never updated (each table's trigger aborts an `UPDATE`) or replaced
    (other bytes or another description under a held id is a `409`), and
    never deleted but with the account, after it is transcribed as before
    (owner, 2026-10-25: the audio is worth more than its transcript), or by
    one route: `DELETE /voice-notes/:id`, a `Paired` phone's, from My data
    (paulgsc/some-ui#2477, MD3; the owner's rule on paulgsc/some-ui#2474,
    2026-11-02: the tool can go, never the work). It deletes only a kind the
    owner has switched on (`voice_repo::delete::SWITCHED_ON`; every kind
    shipped off). The two kinds it can delete are a Studio take, a `studio`
    note whose `ref` names a take and that no idea's answer names, and an
    idea's spoken answer, a `studio` note whose `ref` is
    `idea:<idea>:<question>` or that `idea_answer` names (the owner,
    2026-11-04, paulgsc/some-ui#2579, amending the 2026-11-02 rule that kept
    an answer as the work); the owner switched both on on 2026-11-04
    (paulgsc/some-ui#2473). A note of any kind home could not hear, its
    newest verdict `garbled`, `failed` or `nothing_said` (invariant 23's
    `voice_transcript_verdict`), may be deleted too: the owner, 2026-11-16,
    paulgsc/some-ui#3076, "allow delete for any kind home couldn't hear"
    (`Deletable::Unheard`). **A week of mock interview's middle takes let go
    of their recordings when the week closes** (`Deletable::InterviewRetake`,
    IW8): the owner, 2026-11-17, on
    [paulgsc/some-ui#3175](https://github.com/paulgsc/some-ui/issues/3175),
    "keep first and latest, go with your proposal", answering this proposal,
    verbatim: "**First and latest take is kept.** The first shows where you
    started cold; the latest shows where you got to. That's the growth
    record. **Every take's transcript and counts are kept.** They're tiny
    text, and they show how the week went. **Middle takes' audio is let go
    when the week closes,** each with a receipt." So this widens the
    interview switch to the recording alone, never the record: as an
    interview week becomes final (`handlers::interview_weeks::finalize_at`,
    which every reader that makes one final goes through: the record, the
    mailbox's interview index and the essay pass), `voice_repo::interview::let_go_retakes` keeps, for
    each question, the recordings of its earliest note, its newest, and the
    take the week's final names when that is another (a Claude call, for
    the coordinator run of 2026-11-17: a send is the owner's own choice, and
    nothing it names is let go), so a question of two notes or fewer loses
    none, and a teleprompter read (`<week>:read:<card>`) is never one. Every
    other note's `voice_note_audio` row goes through
    `voice_repo::delete::let_go_audio`, the delete path's audio-only act,
    with a receipt whose `went` is the recording alone; the note, every
    transcript and word of it, its meaning, its verdicts, its marks and any
    copy filed for the mailbox stay, and it stays in My data's list
    (`recordingLetGoAt` the receipt's time, its bytes out of the kind's room
    and the week's, while it still counts as a note); `GET
    /voice-notes/:id/audio` answers it `404`, nothing to play. Only a note home has
    heard and judged `heard` is let go: one no model has ended, or not yet
    judged, keeps its recording, so what home hears of it is never lost, and
    so does one whose newest verdict asks the owner to act, which is theirs
    to reconcile; none of those is let go later. The transcriber never waits
    on a note with no recording. A delete of a note let go so answers with
    its receipt, and a `PUT` of its id is refused as deleted for good, as for
    any note deleted. *Enforced by* `voice_repo::delete`'s
    `letting_go_of_a_recording_takes_the_audio_alone`,
    `voice_repo::interview`'s
    `a_closing_week_keeps_first_newest_and_sent_and_lets_go_the_rest`,
    `voice_repo::kept`'s `a_note_whose_recording_was_let_go_holds_no_room`
    and `handlers::interview_weeks`'
    `the_week_becoming_final_lets_go_of_its_middle_takes_recordings`, and
    `rust_essays`' `the_essay_pass_making_a_week_final_lets_go_of_its_middle_takes`.
    Every other kind is the work and is kept, and so
    is a note home heard or has not judged yet. A note of a kind this build
    doesn't know, which home may hold after a rollback, is never deleted and
    never loses its recording, heard or not, since what would go can't be
    judged; My data and the take library leave it out and say how many there
    are (`unread`), and a build that knows its kind serves it again.
    *Enforced by* `voice_repo::delete`'s
    `a_note_of_a_kind_home_does_not_know_is_never_deleted`, `voice_repo::kept`'s
    `notes_of_a_kind_home_does_not_know_are_counted_apart_and_hide_none` and
    `handlers::voice`'s `a_note_of_a_kind_this_home_cannot_read_is_said_and_kept`. My data offers exactly the
    notes this route deletes: `GET /voice-notes/kept`'s `deletable` and the
    delete read one rule (`voice_repo::delete::allows`; the owner,
    2026-11-17, paulgsc/server#919). Deleting a note home could
    not hear keeps every record that names it by id (a game bite's
    description, which its receipt names, a week's paste, an episode note),
    and a Rust Rounds or interview take deleted so withdraws its week's
    essay video only if the essay plays it ((c) of the essay videos, above).
    Before a delete, both lists say which videos use each take and whether
    its delete withdraws each (`usedBy`), by the same rule those passes
    withdraw by (docs/take-library.md, "What uses each take").
    Deleting one
    removes the note, its audio, every transcript of it and its words, its
    vectors in the meaning index (invariant 35), its set-aside mark, what
    the owner said it is about (`voice_note_about`), its
    moves along the conveyor (`studio_take_move`, below), the owner's
    fast-track acts on it (`voice_note_fast_track`) and what waits on it
    (`stage_want`) in one transaction, and keeps a copy of its words
    already filed for the mailbox, the record that Drive holds it, and the
    idea an answer belongs to (`idea_answer` still names it, invariant 32); the
    mailbox filer checks the note is still held in the transaction that
    files, so words deleted after it read them never leave home. What home
    made of it stays too (`voice_transcript_verdict`: codes, numbers and a
    language, never a word; paulgsc/server#908, #911), and so does the
    owner's reconciliation of it (`voice_note_attention`, below): a delete
    of a note whose newest verdict was not `heard` records a `deleted` act
    there, in the same transaction. It
    writes a receipt to `voice_note_deletion`, append-only (its trigger
    aborts an `UPDATE`) and gone only with the account: the note's id and
    kind, when it was recorded, reached home and was deleted, its size, and
    what went and what stayed in fixed words, never what was said, its
    `ref` or its audio. A repeat answers with that receipt, and a `PUT` of
    a deleted note's id is a `409` that writes nothing, so a phone that still
    holds its copy never brings it back. Any other kind
    is a `409` that writes nothing, as is a take or an answer while its kind
    is switched off; `voice_repo::delete::delete` has no other caller. It is
    written only by `PUT /voice-notes/:id`, whose span skips its arguments,
    so neither the audio nor its hash reaches a log line. **A Studio take
    moves along a conveyor** (paulgsc/some-ui epic #2872, CONVEYOR1; the
    owner's stations, paulgsc/some-ui#2876: `in-the-oven`, `cooking`,
    `ready-for-pickup`, `picked-up`, `canned`), and each move is a row of
    `studio_take_move` beside the note, never a change to it: the take's id,
    the station it left and reached, when, the owner's labels (at most 8 of
    32 characters) and a comment of at most 280 characters if any, and on a
    pickup the issue it was filed as (`<owner>/<repo>#<n>`). Those labels and
    that comment are the one free text it holds, the owner's own words about
    their own take, never what was said in it. It is append-only (its
    trigger aborts an `UPDATE`), written only by `POST
    /voice-notes/:id/station` (`voice_repo::conveyor::advance`) for a
    `studio` take the subject holds that is no idea's answer, naming the
    take's newest move and station (moves are ordered by number, never by a
    clock: docs/conveyor.md), and its span skips every argument, and by the
    mailbox poller's `picked-up` move when the routine answers a pickup
    (`voice_repo::conveyor::pick_up`, the same `advance` from the ready move
    the answer names by number, at home's clock; invariant 19) or its move
    back to `cooking` when none did before the pickup left the mailbox
    (`voice_repo::conveyor::put_back`, paulgsc/server#1706), the one move
    marked `unpicked`. A take's
    labels leave home in its pickup; its comments never do. A take named
    as an idea's answer, or let go of, after it moved is off the conveyor:
    no station lists it and it reads and moves as not held, its moves kept.
    Its rows go with the account (the sweep and their own trigger) and with
    their take when My data deletes it, whose receipt then says `conveyor
    history` went; `voice_repo::delete`'s constants are the full list of a
    receipt's fixed words. *Enforced by* `voice_repo::conveyor`'s tests
    (`moves_are_ordered_by_number_never_by_a_clock`,
    `a_take_moves_along_from_where_it_is_and_keeps_every_move`,
    `a_take_that_becomes_an_answer_or_is_let_go_leaves_the_conveyor`,
    `no_move_is_ever_updated_and_moves_leave_with_the_account`) and
    `handlers::voice`'s `the_owner_moves_a_take_along_the_conveyor`. **A
    note's audio is read back by one route, to its own subject's paired phone only**
    (`voice_repo::PLAYED_BACK`; the owner's D4 on paulgsc/some-ui#2237,
    2026-10-29: home gives a note's audio back to the phone, for refine cards
    and replay; the owner's decision 8 on paulgsc/some-ui#2248,
    2026-11-04: a take is kept and played from home, paulgsc/some-ui#2590,
    ST32; and, amending both to every kind, the owner on 2026-11-13,
    paulgsc/some-ui#2473 (comment 6861770728), MY-DATA: My data plays any
    recording home keeps to the owner's paired phone, so the owner can hear
    what they would delete): `GET /voice-notes/:id/audio`, a
    `Paired` phone's (a browser's session is a `403`), answers the caller's
    own subject's note `id`, of a kind `PLAYED_BACK` lists (every kind
    today), with its container, SHA-256 and
    bytes as base64, the SHA-256 its `ETag`; another subject's note, one
    home does not hold and a note said for a kind `PLAYED_BACK` does not list
    are each a `404`, so no audio leaves home but to its own subject's paired
    phone, and a kind added later stays home until it is listed. It reads only, its span skips every
    argument, and `voice_repo::audio_head` and `voice_repo::audio_body` have
    one other caller, `essay_media::takes::hand_off`, the one take hand-off: through it
    `rust_essays` copies a final week's `rust-round` or `interview` takes, and
    `cards_essays` a spoken card's takes (reading their audio with
    `voice_repo::transcript::audio`, any kind; its tidy reads only a note's
    head, `voice_repo::note_head`), into an essay's render input on home's own drive (the exception
    above), never off home; a `304` is decided from the head, so it reads no audio.
    The routes that
    read its row,
    `GET /voice-notes/:id/heard` and `PUT /voice-notes/:id/set-aside`
    (both below), `PUT /ideas/:id`, `GET /ideas` and `GET /ideas/:id`
    (invariant 32), and `PUT /studio/videos/:video/queued/:rev` (invariant
    36), read only whether the caller's subject holds it, and, for an idea
    or a queued video, whether it is a `studio` note and whether it was set
    aside; `PUT /ideas/:id` and `PUT /studio/videos/:video/queued/:rev`
    read both through `voice_repo::set_aside::studio_take_held`, the one
    rule the two PUTs share; and the conveyor's routes,
    `GET`/`POST /voice-notes/:id/station` and `GET /voice-notes/conveyor`,
    read whether it is a `studio` take of the caller's that answers no idea
    and was not set aside, and its `ref` and when it was recorded;
    and it is deleted with the account by both the sweep and
    the migration's trigger (invariant 12). `GET /voice-notes/kept`
    (paulgsc/some-ui#2476, MY-DATA MD2), a `Paired` phone's (a browser's
    session is a `403`), reads the caller's own subject's rows and
    set-aside marks for the phone's My data page: how many notes of each
    kind, their summed `size`, how many were set aside and the earliest
    `recorded_at`; what reached home each week, by `stored_at`, and what
    the owner deleted from it each week, both a deleted note's read from its
    receipt; and, with `of`, that kind's newest notes (at most 50), and the
    one `note` names when it is that kind's and older, each with its id,
    `recorded_at`, `stored_at`, `size` and set-aside time, and, from the
    ending `GET /voice-notes/:id/heard` answers (the same choice of hearing),
    the note's `duration_ms` once heard or found silent and the first words
    heard, cut at the last space within about 80 characters
    (`voice_repo::kept::HEARD_CHARS`), with whether they were cut,
    whether its kind plays back (`PLAYED_BACK`), and whether
    `DELETE /voice-notes/:id` would take it (`deletable`, by the one rule
    the delete reads, `voice_repo::delete::allows`, so it offers a note home
    could not hear by the kind of its newest verdict, never its reasons or
    signals; paulgsc/server#919), so the
    owner can tell what they would delete (MY-DATA, paulgsc/some-ui#2473,
    2026-11-13) (`voice_repo::kept`, its one caller `handlers::voice`). What
    was said goes only to the caller's own paired phone, as `/heard` already
    gives it to its own subject. It reads no audio, no `ref`, no bite and
    no word's time, and its span skips every argument, so no word reaches a
    log line. Its name, like `on-drive`'s, is never a note's id
    (`voice_repo::is_note_id`). `GET /voice-notes/takes`
    (paulgsc/some-ui#2590, ST32; docs/take-library.md), a `Paired` phone's
    (a browser's session is a `403`), is the take library: the caller's own
    subject's notes, without `kind` the `studio` ones and with `kind` those
    kinds (paulgsc/some-ui#3219, TAKES20), the ones deleted for good among
    them by their receipts (no `ref`, nothing said), at most 50 a page
    (`voice_repo::takes::NEWEST`), each with its id, kind, `ref`,
    `recorded_at`, `stored_at`, `size`, duration, set-aside time, the words
    `GET /voice-notes/:id/heard` would answer (the same choice of hearing),
    what became of it (its receipt, if any), whether home holds its
    recording and Drive lists it, its conveyor `station`, `stationAt`,
    `stationSeq` and `stationUnpicked` (from `studio_take_move` and `idea_answer`; null off the
    conveyor, docs/conveyor.md), and its `about` (`voice_repo::about`: what
    its `ref` names; for a game bite, the game's name from its newest
    summary, the bite's described fields and its newest matched play; for an
    interview answer, the rung its week's standing send gives it; for a note
    said with Speak, what the owner said it is about, `saidAbout`), how many
    takes the read holds, and with `q` (at most 200 characters) the takes it
    found and how many: nearest the asked words' meaning first, when the
    meaning index is on and holds every heard take listed (invariant 35), or
    else those whose words hold every term, compared in Unicode lowercase,
    and `by` saying which (`voice_repo::takes`, its one caller
    `handlers::voice`). The words, kinds, sizes and receipts the same
    subject's own paired phone already reads elsewhere (`/heard`, `/kept`,
    `/deleted`); a game bite's described fields and its matched play no
    other phone route answers, and they are the owner's own bite beside
    ESPN's public feed (the game's name and the play). The owner amended this
    invariant for TAKES20 to list all of it in one place (owner, 2026-11-18:
    "go with a for rule 23"). It answers
    no audio, no vector and no other subject's note, and its span skips
    every argument, so neither the words nor the search reach a log line.
    Its name, `takes`, is never a note's id either. `GET /voice-notes/deleted`
    (paulgsc/server#667, under paulgsc/some-ui#2477 MD3), a `Paired`
    phone's (a browser's session is a `403`), reads the caller's own
    subject's receipts in `voice_note_deletion` for My data's list of what
    was deleted: the newest deleted first, at most 100
    (`voice_repo::delete::RECEIPTS`), each as `DELETE` answered it, and how
    many there are in all (`voice_repo::delete::receipts`, its one caller
    `handlers::voice`). A receipt holds nothing said, no `ref` and no audio,
    so neither does the read; its span skips every argument, and its name,
    `deleted`, is never a note's id either.

    **Home's word that Drive holds a Studio take too is
    `studio_take_on_drive`, append-only, and comes from the mailbox, never
    from Drive** (paulgsc/some-ui#2401, HF11; the owner's route a,
    2026-10-31, "go with route a": home gets no Drive credential). The
    build-journal session lists Drive's takes folder and puts the SHA-256 of
    each recording there in the Jobs mailbox (invariant 19); the poller, in
    the transaction that keeps that list, records each `studio` note the
    subject holds whose `voice_note.sha256` the list names, and
    `PUT /voice-notes/:id`, in the transaction that stores a `studio` note
    arriving after a list naming it, records that note: the note's id,
    when the session looked, the list's mailbox name and when home recorded
    it. A hash naming nothing home holds, or a note said for anything but
    `studio`, is dropped, never kept. Whichever of a take and a list naming
    it reaches home second matches them (the owner's decision on
    paulgsc/some-ui#2416, option 1 bounded, approved 2026-11-01): a list
    matches the takes home holds when it arrives, and a `studio` take that
    reaches home after a list naming it is matched when it arrives, in the
    transaction that stores it, against the subject's lists of Drive's takes
    that `mailbox_item` holds and that were made no earlier than a day (the
    most a phone's clock may be off home's) before the take was recorded. A
    list's mailbox name is its stamp, so that is one indexed range read over
    `mailbox_item`'s key, from a day before the take was recorded onward,
    with the body filter in SQL: SQLite returns only the first list in that
    range whose bytes contain the take's SHA-256, only that list is parsed,
    and the read moves past it to the next only when it contains the hash
    without naming it. A list made earlier than that is not read, and a
    take it names is recorded only once a later list names it too (the
    phone keeps it until "Drive has it" meanwhile).
    A take is recorded once, by the first
    list that names it, and never updated (the trigger aborts an `UPDATE`);
    a later list that no longer names it takes nothing away, and it leaves
    with the account by both the sweep and its own trigger (invariant 12).
    The table holds no audio, no Drive name, id or link, and nothing the
    list did not say. It is written only by `voice_repo::on_drive`: by
    `record`, from `mailbox::pass`'s `keep`, and by `match_take`, from
    `voice_repo::put_note` for a newly stored `studio` note (so from
    `PUT /voice-notes/:id`, its one caller); and read
    only by `GET /voice-notes/on-drive?ids=`, for the caller's own subject,
    by the phone's ids, at most 100 a read, which answers each id home has
    recorded and when its list was made, and reads no `voice_note` row; the
    phone lets a take go on it under the owner's choice (paulgsc/some-ui
    LG1).

    **Home's mark that the owner let a note go is `voice_note_set_aside`,
    append-only, and sets the note aside without deleting it** (the
    owner's D3 on paulgsc/some-ui epic #2368, 2026-10-31: Let go on any
    voice take sets it aside and keeps it; paulgsc/some-ui#2372, MIC2). It
    is its own table so that no note is updated
    (`20261101000900_create_voice_note_set_aside`): the subject, the note's
    id, when the owner let it go on the phone and when home recorded it.
    `voice_repo::set_aside::set_aside` alone writes it, for two routes whose
    spans skip their arguments. `PUT /voice-notes/:id/set-aside?at=` marks a
    note the caller's subject holds, in the statement that reads it: another
    subject's note, or one home does not hold, is a `404` and marks nothing.
    `PUT /voice-notes/:id?aside=` brings a note the owner let go before it
    reached home (paulgsc/some-ui#4423), and keeps the note and its mark in
    one transaction. So no time passes in which home holds it unmarked, for
    the transcriber to hear or the mailbox to be given; as two requests, a
    link that broke between them left it so. A home below contract epoch 53
    ignores `aside` and says nothing, so the phone must ask first.
    A note is marked once, by the first mark; a repeat (`204` on the
    first route, `200` and `unchanged` on the second) changes nothing, the
    mark's time included, and a mark is never updated (the
    trigger aborts an `UPDATE`) or taken back (no route un-sets one: the
    phone has no undo for Let go). It leaves with the account by both the
    sweep and its own trigger (invariant 12), or with its note when the
    owner deletes that note for good from My data (above). Setting a note
    aside deletes nothing: the note, its audio and every transcript stay.
    What a mark changes is the work done on the note
    from then on: the transcriber's queue skips it
    (`voice_repo::transcript::waiting`), no transcript of it is filed for
    the mailbox (checked again in the transaction that files one), and the
    reflections index counts neither it nor a transcript of it already
    filed (invariant 19). A Jobs note is the exception: it is still heard
    and filed, and the Jobs index is as it was, since a decisions or scouts
    file naming it is what puts it in front of the routine and a mark does
    not unname it. The table holds no audio and nothing said.

    **What the owner said a note said with Speak is about is
    `voice_note_about`, append-only, and decides whether some notes leave
    home** (paulgsc/some-ui#4724; `voice_repo::spoken`). Such a note is a
    `soundbite` whose `ref` starts with the wing it was begun in, or with
    Self or Clock where it was talked on over one of them
    (`self:over:jobs:…`, C3206). Begun in
    `practice`, `studio`, `jobs` or `cast`, its transcript is filed for the
    routines, in the mailbox's `spoken` folder, unless home heard nothing in
    it, since it is for nobody then, or the owner let it go first (the Jobs
    exception above is a note of kind `jobs` alone). One said before home
    began to send them (`spoken_sent_from`, set once by its migration) is
    filed only once the owner has said what it is about, so none already
    kept goes unasked. Begun in `self`, `clock`, `start` or `settings`, its words stay
    home, unless the owner says it is about the app (the call is C3205 in
    paulgsc/some-ui, and the mailbox's Worker refuses the same).
    `PUT /voice-notes/:id/about?is=this|app&at=` alone writes it, a row each
    time, for a note the caller's subject holds that was said with Speak
    (any other is a `404`), and the one said last stands. Said after the
    note was filed, and other than what its newest file says, its newest
    transcript is filed again with the new word,
    under the note's next number (`mailbox_spoken` keeps each file made),
    unless words heard since wait to be filed, which carry it instead. Of a
    note's files only the newest is ever sent, so words never reach the
    mailbox after the file that takes them back (held by
    `mailbox::pass`'s
    `words_never_reach_the_mailbox_after_the_file_that_takes_them_back`). One
    of `self`'s kind filed with its words is filed once more with none, so
    the routine drops it, when they are to stay home after all: said since not
    to be about the app, let go of or deleted
    (`voice_repo::spoken::stays_home`, `mailbox_repo::spoken_to_take_back`).
    One begun in `jobs` or the like stays filed, as any other kind does: the
    mailbox takes none of those without words. The filer reads the owner's word again in the transaction that
    files, and the pass once more before each put, so words still waiting for
    the mailbox as they are taken back never go. Nor does home put an
    archived file of theirs back for a run that asks (`kept_home`, invariant
    21), until its words are filed again. Both hold for the words of any note said with Speak that the owner
    has let go of or deleted since. A word over a minute
    ahead of home's clock is a `422`, and the phone sends it again: kept, no
    later one could take it back. *Enforced by* `mailbox::pass`'s
    `a_spoken_note_goes_by_its_wing_and_by_what_the_owner_said`,
    `notes_said_before_home_sends_any_wait_for_the_owners_word` and
    `a_note_taken_back_is_never_put_back_though_asked_before`, and
    `voice_repo::spoken`'s tests.

    **What home heard in a note is `voice_transcript`, and when each word
    was said is `voice_transcript_word`, append-only too**
    (paulgsc/server#462; words since paulgsc/some-ui#2085). `file_host`'s `transcribe` worker, on only when
    `TRANSCRIBE_ENABLED`, reads each note's audio and hears it on home's CPU
    with whisper.cpp: the note the contention guard is excusing first, then
    those tried fewest times, then among those the most urgent
    (`transcript::Urgency`: a note the owner fast-tracked and not yet tried,
    then one wanted, by a waiter or by a mark already tried), then the most
    waited on, then oldest first (paulgsc/server#1091), one
    at a time, on a blocking thread by a deadline, never on a request's path
    (so a note that keeps failing never keeps a newer one waiting: TR1). Each attempt is a row: the model
    file and engine, the attempt's number, its outcome (`heard`, with the
    text, the language and its probability; `silent`, when the VAD found no
    speech; or why not: `unreadable`, `too_long`, `deadline`, `failed`), the
    audio's length, how long it took and when. A model that has heard a note
    or found it silent never hears it again (a partial unique index), and
    one that fails on a note stops after three attempts (a `deadline`
    reached while home's CPU was contended is no attempt: nothing is kept
    and the note is heard again, at most three times in a row before it is
    kept as it ended; paulgsc/server#706, `docs/home-compute.md`, "The
    contention guard"); a better model adds
    rows of its own and replaces none, and a reader takes the newest that
    heard something. An interview take is heard with a prompt that keeps
    its fillers ("um", "uh"), which the interview essay counts, and its rows
    name the model file and the prompt (`ggml-small-q5_1.bin+verbatim-1`) as
    their model, so the transcriber never takes one for the other: a
    verbatim hearing never ends a plain one's note, nor a plain one a
    verbatim one's, and an interview take is only ever heard verbatim;
    nothing more is kept from it than from any note
    (paulgsc/some-ui#2933, IW2). A heard attempt also keeps each word it heard, with
    when the word began and ended in milliseconds from the note's start
    (whisper.cpp's per-word times, joined from its tokens and moved from the
    speech the VAD cut out back to the note), and how sure the model was of
    it (`p`, 0 to 1: the lowest of its tokens' probabilities, so one unsure
    piece makes the word unsure; null for a word heard before it was kept,
    paulgsc/server#577, ST22), and the language it was heard in (`language`,
    Whisper's code; home hears each piece of speech the VAD found in its own
    language, so a Korean phrase inside an English take comes back in
    Hangul, and the note's language is the one heard for longest;
    paulgsc/server#578, ST23; except a Rust Rounds answer and an interview
    take, heard in English throughout, paulgsc/server#908), as new rows in
    `voice_transcript_word`, one per word, keyed by the note, the model and
    the word's place (paulgsc/some-ui#2085, GWB11, so burned-in captions can
    follow the voice word by word; approved by the owner, paulgsc/some-ui#2074
    "Decided" 5 and 8). The words are written with their transcript, in the
    same transaction, and never on their own: a transcript heard before they
    were kept has none and is never given any. They leave with the account
    by both the sweep and their own trigger (invariant 12). **What home
    made of each final attempt is `voice_transcript_verdict`, append-only
    too** (paulgsc/server#908, HEARD1): `heard`, `garbled`, `nothing_said`
    or `failed`, why (fixed words), the rule that judged it, and the
    transcriber's own signals it was judged on (the segments' log-prob,
    compression ratio and no-speech probability, the share of unsure words,
    the language detected and the one the note's kind is said in, words per
    second, and the speech's length and loudness), never anything said. It
    is written with its attempt, in the same transaction, for an ending and
    for the last failure the worker makes on a note only; it leaves with the
    account alone (sweep and trigger), and outlives its note: deleting a note
    for good keeps its verdicts, which hold no word (the owner's call,
    paulgsc/server#911), and its receipt says `verdict` stayed. **The owner's
    reconciliation of each note home could not hear is
    `voice_note_attention`, append-only too** (paulgsc/server#912, HEARD3):
    one row per act (`kept`, `record_again`, `deleted`, `hear_again`) on a
    note whose newest verdict is `garbled`, `failed` or `nothing_said` (a
    `hear_again` on any verdict, a heard one included),
    naming that verdict by its key, numbered per note, and when home
    recorded it; never anything said. Written only by
    `POST /voice-notes/:id/attention` and `DELETE /voice-notes/:id`
    (`voice_repo::attention::act`), never updated (its trigger aborts an
    `UPDATE`), it outlives its note as the verdicts do and leaves with the
    account alone (sweep and trigger). `GET /voice-notes/attention` lists the
    notes held whose newest verdict no act answers. **The owner may ask home
    to hear a take again** (paulgsc/some-ui#3339; the owner, 2026-11-21:
    "it's what we have, except the retry"): `hear-again` is a fourth act in
    the same closed set, not a table of its own (C923). It is taken for any
    take home has judged, a heard one included (a take heard as the wrong
    language is heard as right, now that a Studio script or spoken-card take
    is heard as English), and only one home would hear (its recording held,
    not set aside) (C924). Each request is a fresh transcription under a new
    key, named on the act as `hears_under`: the take's key under the model
    home hears with, with `+again<k>` for the `k`th request under it
    (`voice_repo::attention::hear_again`, `voice_repo::transcript::again`),
    the way the interview's verbatim prompt is a key of its own. A model ends
    a note once under a key (`voice_transcript_one_ending`), so the old
    ending, words and verdict stay as they are beside the new, the
    transcriber hears the take under `hears_under` with its own set of
    `ATTEMPTS`, and nothing is rewritten and no clock read (C925, the
    coordinator's calls on run paulgsc/some-ui#3311). The act names the key
    it was asked under too, `asked_under`, so no key is ever parsed apart:
    the queue and its backlog read the note's newest request asked under the
    key home hears it under now (`voice_repo::transcript::STANDING_KEY`, one
    fragment in both). **A request supersedes the keys it found, once it is
    answered** (the agreed root shape, paulgsc/some-ui#3339, 2026-11-22):
    with each request, in its transaction, go the keys that had made
    something of the take (`voice_note_hear_again_supersedes`, model names
    only, append-only, leaving with the account alone), and a row is skipped
    by every read that chooses the take's ending, words or final verdict only
    once a request that listed its key has had its fresh key end the take
    (heard, or found silent), through the one view `voice_note_superseded`
    and one predicate written the same way in each, the mailbox's filers
    included (`transcript`'s
    `every_reader_skips_what_a_request_to_hear_again_superseded`, asserted per
    query). So while home hears a take again its old words and verdict stay
    what every reader chooses, marked `hearAgain.hearing` (the owner's answer
    (b), 2026-11-22); when the fresh key ends it, its ending is what is read,
    a silence over older words included; if every fresh attempt fails,
    nothing is superseded and the old words stay (answer (a)). A key that
    comes after a request (a new model) is never superseded by it, and
    nothing lapses: a mark set aside or a recording let go afterwards leaves
    what was heard as it was. A request asked under a model home no longer
    hears with is moot, and may be asked again; on a home that runs no
    transcriber a request is refused (`409`) and no take reads as being
    heard again. An essay that plays a take being heard again waits for its
    fresh words rather than refuse it for its old verdict.
    The meaning index follows the ending read, its vector removed when that
    ending has no words, and a search by meaning finds only a take whose
    chosen ending heard words. A take is asked again
    at most once per `voice_repo::attention::HEAR_AGAIN_SNOOZE`, six hours,
    a policy constant and not a setting; inside it the answer is a `409`
    whose `details.nextAt` says when (C926). While home hears a take again,
    the verdict the request answered is what an act answers (a delete's
    included, so its `deleted` act is kept) and what the delete rule
    (`voice_repo::delete::allows`) and My data's `deletable` read, so a
    request never makes a take undeletable. Every take on the takes read
    and on Needs your attention carries `hearAgain` (`open`, `hearing`,
    `askedAt`, `nextAt`), `hearing` told by what is on home (a request whose
    key has not ended or judged the take, under the model home hears with,
    the take still heard, the transcriber running) and never by the acts
    alone;
    its `of` and `ref` are its source, as the take library keeps them, and
    no new link is made (C927). The mailbox files the old words while home
    hears a take again, as every reader reads them, and never a superseded
    attempt once the fresh key has ended it;
    a filer that read one before the fresh key ended it checks again in the
    transaction that files, and a fresh key's transcript is filed as another
    model's; what the routines make of a take heard again beyond that is
    paulgsc/server#1073. Every read that gives
    a transcript (`GET /voice-notes/:id/heard`, `/ideas`, the take library,
    the mailbox's transcript and pickup files) gives its verdict beside it,
    so no reader judges a transcript for itself. A reader
    (`voice_repo::transcript::words`) takes the words of the newest transcript
    that heard something, so they always match the text it takes. No
    transcript or word is updated (each table's trigger aborts an `UPDATE`),
    and one is written only for a note the subject still holds, in the
    transaction that writes, under the deletion hold (invariant 9). The
    worker reads `voice_note_audio` and never writes it. To decode, it writes
    the note to a fresh `0700` temporary directory inside the container
    (ffmpeg cannot read the phone's `m4a` from a pipe) and removes it when
    the attempt ends; that file is the one place audio is held outside these
    tables, for the length of one decode. Neither the text, its words nor
    the audio reaches a log line: whisper.cpp's log is dropped, ffmpeg's
    output is discarded, and the worker logs only each attempt's kind, whether
    it was heard verbatim (so of an interview take), how long it took, how
    long its audio and speech are, and how many detections and runs it made,
    as it ends, how many attempts of each kind a pass kept (TR3), and, of an
    attempt the engine or the box failed, which step failed, a fixed phrase
    with at most the kind of OS error (#1184). The text leaves home in six ways only. One is a transcript
    filed for the Jobs mailbox (invariant 19), for the routines to read, and since
    paulgsc/server#577 that file carries that model's words too, each with
    its time, how sure the model was and its language (`words`). Another,
    since paulgsc/some-ui#2428 (MIC10; the owner took its recommendation that
    home give a take's words back to the phone, 2026-11-01), is
    `GET /voice-notes/:id/heard`'s answer, to a session of the
    note's own subject only (another subject's note is a `404`, as an
    unknown one is): the text of the newest transcript that heard speech
    (`voice_repo::transcript::heard`, the one
    `voice_repo::transcript::words` takes), or empty text for a note only ever found silent, with its language, model and
    when it was heard, and nothing while no model has ended the note. It
    reads no audio, no word and no probability, and its span skips every
    argument. The third, since paulgsc/server#645 (ST26), is the same
    reading of each `studio` note an idea's answer names, inside
    `GET /ideas` and `GET /ideas/:id` (invariant 32), to the note's own
    subject only, by the same `voice_repo::transcript::heard`. The fourth,
    since paulgsc/some-ui#2590 (ST32), is the take library,
    `GET /voice-notes/takes`, each take's words by the same choice of
    hearing, every kind's since TAKES20 (above). The fifth, since MY-DATA
    (paulgsc/some-ui#2473, 2026-11-13), is `GET /voice-notes/kept?of=`: the first words of that
    same reading, about 80 characters of each listed note of any kind, with
    its `duration_ms`, to the caller's own paired phone (above). The sixth,
    since CLK9 (paulgsc/some-ui#3712), is `GET /voice-notes/:id/day`, for a
    `day` note only: the clauses of that same reading, each beside the
    Clock row `clock_repo::heard::read` made of it or among those it left
    unread, to the note's own subject's paired phone only (another
    subject's note, or one of another kind, is a `404`). Nothing is stored
    from it, and its span skips every argument. The words
    are readable by no route yet, and the audio leaves home only through
    `GET /voice-notes/:id/audio`, to its own subject's paired phone (above). A probability is not text, so
    it may reach a metric, never a log line.
    *Enforced by* `voice_repo`'s `the_tables_hold_exactly_their_described_columns`,
    `a_note_is_stored_once_and_never_replaced`,
    `the_audio_is_kept_byte_for_byte_beside_its_note`,
    `a_note_whose_audio_fails_leaves_no_description` and
    `the_notes_leave_with_the_account`, and for bites
    `a_bite_is_stored_once_with_every_field_and_never_replaced`,
    `a_bite_replayed_with_another_offset_is_unchanged`,
    `a_bite_whose_write_fails_leaves_no_note`,
    `a_game_note_missing_or_misstating_its_bite_is_refused`,
    `a_note_said_for_anything_else_carries_no_bite`,
    `the_schema_refuses_a_bite_that_breaks_its_rules` and
    `the_rebuilt_notes_keep_what_was_held_before`, and for HF5's kinds
    `a_soundbite_a_lens_take_and_a_spoken_answer_are_kept_as_notes` (a Rust
    Rounds note among them) and
    `the_notes_rebuilt_for_takes_keep_what_was_held_before`, and for Rust
    Rounds notes `a_rust_round_note_names_its_card_and_what_it_refines`,
    `a_rust_round_notes_audio_is_read_back_by_its_subject_only`
    and `the_notes_rebuilt_for_rust_rounds_keep_what_was_held_before`,
    `mailbox_repo`'s
    `a_studio_take_or_a_rust_round_notes_transcript_is_filed_like_any_note`
    and `handlers::voice`'s
    `a_paired_phone_reads_its_own_rust_round_notes_audio_back` and
    `a_paired_phone_plays_its_studio_take_and_every_other_kind_from_home`, and for Drive's
    word `voice_repo::on_drive`'s
    `only_the_subjects_own_studio_takes_a_list_names_are_recorded_once`,
    `no_row_is_ever_updated_and_rows_leave_with_the_account`,
    `an_empty_list_records_nothing_and_a_read_stops_at_its_cap`,
    `a_take_that_reaches_home_after_its_list_is_recorded_when_it_arrives`,
    `a_take_named_by_many_lists_is_recorded_once_by_the_first` and
    `a_list_made_more_than_a_day_before_the_take_was_recorded_is_not_read`,
    `mailbox::pass`'s
    `a_list_of_drives_takes_records_the_takes_home_holds_and_moves_no_index`
    and `a_list_that_does_not_read_records_nothing`, and `handlers::voice`'s
    `the_phone_reads_which_of_its_takes_home_knows_drive_holds`, and for
    the set-aside mark `voice_repo::set_aside`'s
    `the_table_holds_exactly_its_described_columns`,
    `a_held_note_is_set_aside_once_and_kept`,
    `no_mark_is_ever_updated_and_marks_leave_with_the_account` and
    `the_transcribers_queue_skips_a_note_set_aside`, `mailbox_repo`'s
    `a_note_set_aside_leaves_what_the_routines_read`,
    `mailbox::index::reflections`'s `a_prompt_waits_on_no_note_set_aside`,
    `mailbox::pass`'s `a_note_set_aside_after_it_was_read_is_not_filed`,
    and `handlers::voice`'s
    `the_phone_sets_its_own_note_aside_once_and_home_keeps_it`,
    `a_note_let_go_before_it_reached_home_comes_set_aside`,
    `no_routine_reads_a_note_that_came_set_aside` and
    `a_note_sent_again_with_its_mark_stops_a_filing_under_way`, and for
    the text read back `handlers::voice`'s
    `the_phone_reads_back_what_home_heard_in_its_note`, and for what home
    keeps `voice_repo::kept`'s
    `home_counts_each_kind_its_room_and_what_was_set_aside_for_its_subject_only`,
    `what_reached_home_is_summed_by_the_week_it_arrived` and
    `a_kinds_newest_notes_come_first_and_stop_at_the_cap` and
    `a_note_is_listed_as_deletable_only_when_its_kind_is_switched_on`,
    `every_note_marked_deletable_is_one_delete_takes_and_no_other`,
    `what_was_heard_is_cut_at_the_last_space_within_the_limit` and
    `each_note_says_how_long_it_ran_and_what_home_heard_first`, and
    `handlers::voice`'s `a_paired_phone_reads_what_home_keeps_of_its_own_notes`,
    and for My data's delete `voice_repo::delete`'s
    `the_receipt_table_holds_exactly_its_described_columns`,
    `nothing_is_deleted_that_is_switched_off_or_kept_for_good`,
    `a_take_switched_on_goes_and_leaves_a_receipt`,
    `an_idea_answer_switched_on_goes_and_its_idea_stays`,
    `a_bare_takes_receipt_names_only_the_recording` and
    `a_receipt_is_never_rewritten_and_leaves_with_the_account`,
    `mailbox::pass`'s `a_note_deleted_after_it_was_read_is_not_filed`, and
    `handlers::voice`'s `a_paired_phone_deletes_a_take_and_home_keeps_every_other_kind`
    and `a_note_deleted_for_good_is_not_kept_again`;
    `voice_repo::transcript`'s
    `the_table_holds_exactly_its_described_columns`,
    `notes_wait_oldest_first_until_heard`,
    `a_failing_note_stops_waiting_and_an_ended_one_takes_nothing_more`,
    `the_schema_refuses_a_rewrite_a_second_ending_or_a_heard_row_without_text`
    and `the_transcripts_leave_with_the_account`, and for words
    `the_word_table_holds_exactly_its_described_columns`,
    `a_heard_transcript_keeps_its_words_and_a_reader_takes_the_newest`,
    `a_transcript_heard_without_words_reads_as_none`,
    `a_word_time_out_of_order_is_held_not_refused`,
    `the_schema_refuses_a_rewritten_word_or_a_time_out_of_order` and
    `the_words_leave_with_the_account`; `transcribe::pass`'s
    `every_note_gets_a_row_and_a_failure_is_retried_a_few_times`,
    `a_shutdown_keeps_nothing_for_the_note_it_interrupts`,
    `nothing_is_kept_for_a_note_that_left_with_its_account` and
    `no_transcript_or_audio_reaches_a_log_line`; `transcribe::engine`'s
    `a_note_decodes_in_a_directory_only_its_owner_can_enter`,
    `tokens_join_into_words_on_the_space_that_opens_each` and
    `a_word_is_timed_in_the_note_not_in_the_speech_cut_from_it`; and `handlers::voice`'s
    `refusals_name_their_fields_and_notes_stay_apart` and
    `a_game_bite_reaches_home_with_its_metadata`.
    *Not enforced:* that nothing else writes these tables or holds audio,
    which `git grep -n 'voice_note\|voice_transcript\|game_bite\|studio_take_on_drive\|studio_take_move' -- '*.rs'` (which matches `voice_note_set_aside` too) shows today
    and review keeps; and that the temporary directory is removed when a
    decode is killed by the process dying, which only a restart's fresh
    `/tmp` covers.

24. **A phone's FCM token is never logged and never an identity, and what
    home tells it is fixed text.** `jobs_notice_device` holds the FCM
    registration token of each phone that asked (`PUT /jobs/notice`) to be
    told when a morning run's record arrives (paulgsc/server#470), or when
    the mail pass takes in a reply that waits on the owner (`kind: "reply"`,
    the owner, 2026-12-12), once per phone whatever it asked for. The token
    names that install of the app to Google, as a push endpoint names a
    browser (invariant 14). It is filed under the caller's `SubjectId` and
    found only by it; nothing reads one as who is calling (invariant 4).
    `fcm_kit::DeviceToken` and the access token print as `[redacted]`, the
    token travels only in a message's body (never a URL), and `jobs_notice`
    logs counts, statuses and the transport's words (`ReqwestTransport`
    strips URLs, as `push_kit`'s does), never a token or FCM's own words.
    What it sends is one of four fixed notices (`jobs_notice::PICKS`,
    `PARTLY`, `STOPPED`, `REPLY`): whether the picks are at home, the run
    couldn't finish, or a reply waits, and nothing of the picks, counts,
    companies, roles or reasons, since FCM carries the text through Google.
    `jobs_notice_sent` is append-only (a trigger aborts an `UPDATE`), one row
    per run record or mail reply noticed, by `kind`, closed (`skipped`: a
    silent re-run, or one no phone was owed, #1222, or a reply taken in before
    any phone asked for replies) or lost
    (`expired`: its window closed with no phone told, #1176), and records
    what was said and to how many phones, never which. A phone that keeps
    failing on its own is set aside (`strikes`, `set_aside_at`,
    `set_aside_why`, `last_probe_at` on `jobs_notice_device` and
    `push_subscriptions`, #1180): the reason is a fixed label, never the
    service's words. A token FCM calls
    `UNREGISTERED`, or one the phone withdraws from every kind
    (`DELETE /jobs/notice`), is deleted. Both tables leave with the account (invariant 12).
    *Enforced by* `jobs_notice`'s
    `no_device_token_reaches_a_log_line_whatever_fcm_answers` (a refusal that
    quotes the token, no answer, a gone phone and a delivery, under the
    production filter); `fcm_kit`'s `nothing_secret_prints`; and
    `notice_repo`'s `a_run_is_noticed_once_and_never_rewritten` and
    `both_leave_with_the_account`.
    *Not enforced:* that the four notices stay free of anything personal,
    which review keeps; and that nothing else writes these tables, which
    `git grep -n 'jobs_notice_' -- '*.rs'` shows today.

25. **The Korean record is append-only, holds what the owner read as the
    phone sent it, and is never parsed.** `korean_entry` keeps Korean's
    record once the phone is paired (paulgsc/some-ui#2100): the word sets the owner studies on and what the
    phone records as they are read, one kind per store the phone keeps
    (`korean_repo::Kind`: `set`, `pace`, `tally`, `lens`, `record`,
    `progress`, `feedback`, a closed list). Every write is a revision and
    every earlier one stays: no row is updated (a trigger aborts an
    `UPDATE`), a removal (`DELETE /korean/:kind/:key`) is a revision with no
    body, and nothing is deleted but with the account. A revision is the
    subject, the kind, the phone's key for the entry, its number, the body
    byte for byte (the JSON value's own text: the whitespace around it is
    trimmed, nothing within it changed) with its SHA-256, and when it was
    written. Home checks
    only that a body is one JSON object or array within
    `korean_repo::BODY_CEILING`, as the learner shelf does (invariant 11),
    so what a word set or a pace *is* stays the phone's to judge. It is
    written only by `PUT` and `DELETE /korean/:kind/:key` and
    `POST /sync/korean/batch`, readable only by its own subject, and
    deleted with the account by both the sweep and the migration's trigger
    (invariant 12). Rolling back the migration that creates it fails once it
    holds a row, rather than dropping the record.
    *Enforced by* `korean_repo`'s `the_table_holds_exactly_its_described_columns`,
    `every_change_is_a_new_revision_and_every_old_one_stays` (an `UPDATE` is
    refused), `the_answer_is_the_bytes_sent_verbatim`,
    `the_migration_round_trips_and_refuses_to_drop_a_record` and
    `the_record_leaves_with_the_account`, and `handlers::korean`'s
    `refusals_name_their_fields_and_records_stay_apart`.
    *Not enforced:* that nothing else writes the table, which
    `git grep -n korean_entry -- '*.rs'` shows today.

26. **Studio's log is append-only, holds when each screen was open and how
    each sitting went, and names a voice note only by its id.**
    `studio_sitting_event` keeps the phone's Studio time log once the phone
    sends it home (paulgsc/some-ui ST9, #2257): every event of every sitting,
    as the phone recorded it, checked and re-serialised (the sitting opened
    or closed, a screen entered or left, by the phone's name for it, the page
    hidden or shown), the kind of the screen it happened on (`record`,
    `watch`, `shape`, `finish`), its type, when
    the phone recorded it and when it reached home. A sitting that moves from
    one kind to another has events of both, and is listed by its first's
    (SK1, #1670; until then every event had to carry the sitting's first kind,
    and home refused the rest). The kind is one of the same four values and
    says no more of the owner than the sitting's screen events do; any other
    screen (Start, Done, History) is logged as `record`.
    `studio_friction` keeps a
    friction report for a sitting: how it went (`smooth`, `some_snags`,
    `rough`), the cause chosen or said (at most
    `studio_log_repo::MAX_CAUSE_CHARS` characters, one line, possibly typed by
    the owner), the sitting and its kind, the shot it was on, and a voice
    note by the phone's id only (its audio, once sent, is
    `voice_note_audio`'s, invariant 23). A report holds no other free text.
    Neither table is ever updated (a trigger aborts an `UPDATE`) or replaced
    (a different body under a held id is a `409`), and neither is deleted but
    with the account. They are written only by
    `PUT /studio/sittings/:sitting/events/:id` and `PUT /studio/friction/:id`,
    readable only by their own subject (`GET /studio/sittings`,
    `GET /studio/sittings/:sitting/events` and `GET /studio/friction`, and
    `studio_sitting_event` counted by `GET /subjects/me/kept`, invariant
    33), and
    deleted with the account by both the sweep and the migration's triggers
    (invariant 12). Rolling back the migration that creates them fails once
    either holds a row, rather than dropping the record.
    *Enforced by* `studio_log_repo`'s `the_tables_hold_exactly_their_described_columns`,
    `an_event_is_stored_once_and_never_replaced`,
    `a_sitting_may_move_between_kinds`, `a_report_is_stored_once_and_never_replaced` (an `UPDATE` is refused),
    `the_migration_round_trips_and_refuses_to_drop_a_record` and
    `the_record_leaves_with_the_account`, and `handlers::studio_log`'s
    `refusals_name_their_fields_and_records_stay_apart` and
    `nothing_a_report_says_reaches_a_log_line`.
    *Not enforced:* that nothing else writes the tables, which
    `git grep -n -e studio_sitting_event -e studio_friction -- '*.rs'` shows
    today.

27. **LeetType's session files are read only, subject-scoped, and the
    poller is their one writer.** `GET /leetype/session-files` lists the
    session files home kept from the mailbox's `leetype` folder
    (`mailbox_item`, invariant 19) for the caller's own subject, newest
    first, at most `handlers::leetype_files::FILES_LISTED`: each by its name,
    the session file's own title and one line, its version and when home read
    it. `GET /leetype/session-files/:name` answers the session file inside,
    byte for byte as the routine wrote it, with that version as its `ETag`
    and `304` when `If-None-Match` names it (paulgsc/some-ui#2026). The
    version (`sha256` in the list) is the mailbox item's SHA-256 as the
    mailbox listed it: an opaque version of the held item, not a hash of the
    bytes served, which are the session file inside it. Neither
    writes anything: the files come down from the routine, the phone never
    uploads one, and the `mailbox` poller is the only writer of the rows they
    read. A held file that is not a session file (not
    `some-ui.leetype-session/1`, or no title or one line) is left out of the
    list and not served, never answered `304` either, and logged by kind,
    never by its body. Both take a
    `SubjectId`, so a request without a session is `401`, and another
    subject's file is a `404`.
    *Enforced by* `handlers::leetype_files`'s `both_need_a_session`,
    `the_list_names_the_callers_own_session_files_newest_first` and
    `one_file_is_served_verbatim_with_its_hash_as_etag_and_304_when_held`, and
    `mailbox_repo`'s `session_files_list_at_most_the_limit`.
    *Not enforced:* what a session file says, which is the routine's.

28. **A Rust Rounds round is its putter's; the code it runs and what rustc
    printed are nobody's.** `rust_round` keeps each round a paired phone puts
    (`PUT /rust-rounds/:id`, paulgsc/some-ui#2234, RR3) under that phone's
    subject: the tutor's JSON byte for byte, its hash and when it reached
    home. A round is more than code: a refine card names one of the owner's
    voice notes by its id and carries the tutor's nudge, which can paraphrase
    what the owner said (decided 2026-10-31 on #2234). It is listed and read
    only by its own subject (`GET /rust-rounds` and `GET /rust-rounds/:id`;
    another subject's id is a `404`; and counted by `GET /subjects/me/kept`,
    invariant 33), ids are unique per subject, and it is
    never updated (a trigger aborts an `UPDATE`) or replaced (another body
    under a held id is a `409`). It is deleted only with the account: a
    trigger aborts a `DELETE` while the subject's account stands, and the
    migration's trigger on `account`, then the sweep, delete it (invariant
    12). `rust_round_source`, `rust_round_run` and `rust_round_drop` hold a
    program's bytes, how its recording under a toolchain ended (what rustc
    did with it, or that the runner refused or was lost holding it), and
    each time the runner was lost holding it: no subject, never updated or
    deleted, and shared by every round that holds the same program, as
    LeetType's runs are (EX2). So a round's `GET` returns the runs of its
    programs by their bytes, and two subjects whose rounds share a program
    read the same run, which carries only that code's own output and
    **never a time**: when a run was kept would tell one subject when
    another first put that program. A week of Rust Rounds (RR12,
    paulgsc/some-ui#2687) is the routine's, not a phone's: it arrives through
    the mailbox and is kept as every routine file is, in `mailbox_item` under
    the mailbox's subject (invariant 19), listed and read only by that
    subject (`GET /rust-weeks` and `GET /rust-weeks/:id`; another subject's
    week is a `404`). Its programs (each ticket's, and in a `/2` week each
    academy exercise's starter, RR25; only those in Rust,
    paulgsc/some-ui#4475) join `rust_round_source` in the transaction that
    keeps it; a week kept by a build that could not read
    its schema joins it at the first mailbox pass after the upgrade, which
    queues every held week once per process (queueing is idempotent). They
    are as nobody's as a round's. What those three tables keep past an account's deletion, their times included, is
    under "What deleting an account erases", "What stays of Rust Rounds".
    What the owner did with a week (RR14, paulgsc/some-ui#2689) is theirs:
    a week's send is the phone's `WeekSent` (each ticket answered, its take
    named by voice-note id and when it was recorded, the tickets passed over,
    the decision at each fork of a `/2` week (RR29, paulgsc/some-ui#3257:
    an option, the owner's own or the recommended by default, each named
    `<week>:<ticket>:<n>:verdict`), the takes of the week's opening said that
    week (paulgsc/some-ui#3269: each its question, take, when it was
    recorded, the opening's version it was read under and, when the phone
    measured it, how long it runs; each held as said for
    `<week>:opening:<n>`), when Send was pressed and when it reached
    home). Until the week's
    deadline it is a draft (`rust_week_draft`, `PUT /rust-weeks/:id/sent`): a
    later send replaces it, an earlier one leaves it, and another body at its
    moment is a `409`; it is not kept for good. A send may name the draft it
    was joined over (`?over=`, paulgsc/server#1653): when another stands,
    nothing is written, and the `412` carries that draft to its own subject,
    whole. Only what stands at the
    deadline is final (RR22, paulgsc/some-ui#2832; owner, 2026-11-10):
    `rust_week_final` keeps it once per week, written in one transaction with
    the draft's deletion at the first read of the week after its deadline,
    or the first mailbox pass after it, whichever comes first (RR18), and
    never updated. A send whose moment is after the deadline, or that
    reaches home after it, is refused, since a take not sent by then doesn't
    count (owner, 2026-11-07; no grace, 2026-11-10), so the final is the same
    whenever it is written. `rust_week_sent` keeps, as they were, the weeks
    sent while a week was sent once (RR14); each was copied as its week's
    first draft, and nothing writes it now. `rust_week_paste`
    keeps each error pasted from the owner's own code in a week, as pasted,
    once per moment (`PUT /rust-weeks/:id/pastes/:at`); the text of one a
    Rust Rounds `try` ask names also goes to the mailbox's `prompt` folder,
    open week or closed, as invariant 31 says (paulgsc/server#1584, the
    owner's word pending). `rust_round_log` keeps
    each session of the card-era log (`some-ui.rust-round-log/1`) byte for
    byte as the phone sent it (`PUT /rust-round-log/sessions/:id`); a
    session that grew is kept as a new revision beside the last, and one
    that drops or changes anything held is a `409`. None of them holds
    audio: a take or a note is named by id (invariant 23). All are read
    only by their own subject (`GET /rust-weeks/:id/record`,
    `GET /rust-round-log/sessions[/:id]`, and `GET /rust-round-log/played`,
    which names each card, note id and paste's moment they hold, once, and
    none of what was picked or pasted; another subject's week is a `404`),
    counted by `GET /subjects/me/kept` (invariant 33; a draft is not counted),
    never updated, and deleted only with the account, by the triggers and
    the sweep; a draft alone is also replaced, and deleted once its week is
    final. A week's record is read, never stored whole: the week, its draft
    before the deadline or its final after it, the takes of its opening it
    plays (for each question, the newest take of its answer that this week's
    send or an earlier week's names under the week's opening version and
    that was not deleted, so a week with no new take reuses the last, C736),
    its pastes, its friction and focus takes and reflections (RR33, RR34,
    RR40: each held `rust-round` note of the subject said for
    `<week>:<ticket>:<step>:friction`, `<week>:FOCUS:<at>` or
    `<week>:<ticket>:reading:<n>:<at>`, read from the notes, so one said after the
    deadline is listed too), each ticket's hand-offs as its send kept them
    (RR35: the moment the owner handed it off to work it through with a
    model, and the moment and the model's name, or `none`, when it came
    back; never a word of the exchange, and never an answer), and
    how often each ticket was opened, which is the phone's engagement events
    (`left` at the ticket's place, invariant 34) counted in the week's window,
    so there is no second counter. A ticket no take answered is listed as
    unanswered whether or not anything was sent. Once a week is final, its
    record, in exactly that shape, also reaches the subject's own mailbox,
    in the `index` folder as `index-rust-*` (`mailbox::index::rust`, RR18,
    paulgsc/some-ui#2693), for the routine that writes the week's essay:
    only the newest weeks of the mailbox's own subject, never a draft, and
    nothing of it in a log line. A take is still named by id, never audio.
    **The owner's work spans** (RR26, paulgsc/some-ui#3250) are theirs too:
    `rust_work_span_event` keeps each span the phone's work tracker ran as
    two events, its start (`POST /rust-work-spans/start`: the week, ticket,
    step, exercise and speak-to points, the phone's own name for the device,
    and when it started) and its close (`POST /rust-work-spans/close`: when
    it stopped, whether the owner or the two hours stopped it, and whether
    the owner says they worked all, part or none of it, in seconds that fit
    the span). Each is written once: the same again changes nothing, another
    under the same span is a `409`. One span is open at a time per subject,
    so a start while one is open is a `409` that names it, and the open span
    is read by every device of the subject, whatever its week
    (`GET /rust-work-spans?week=`). Spans never overlap in time: a start
    the phone kept offline and sent after a later span closed, with an `at`
    before the subject's latest close `at`, is a `409` too. The device's name is a label the phone
    gives itself, never a key or an identity (invariant 4). The spans are
    read only by their own subject, never updated, and deleted only with the
    account, by the triggers and the sweep. They are not yet counted by
    `GET /subjects/me/kept` (invariant 33), whose kinds follow the phone's
    `KEPT_FOR_GOOD`.
    **The work the desk measured** (RR43, paulgsc/some-ui#4660) is theirs too:
    `rust_desk_stretch` keeps each stretch once (`POST /rust-desk/stretches`):
    the week, ticket and exercise, when it began, for how many seconds, how
    many times its program ran and whether a changed one passed, each within
    bounds, only for a week home holds, and at most 1,000 to each. Any other field is refused, so nothing typed at the desk, no file and no name of the
    machine can reach home by it. The desk reads the week without what a
    ticket's own program does (`expect`, `ran`), by a list of what may leave.
    A stretch may overlap a span the phone's tracker kept: both stay as they
    were recorded, the phone reads both (`GET /rust-work-spans?week=`'s
    `desk`), and what adds them up counts an overlap once. Read only by its
    own subject, never updated, and deleted only with the account. Not yet
    counted by `GET /subjects/me/kept` either.
    *Enforced by* `rust_round_repo::desk`'s
    `the_desk_reads_only_what_is_listed`,
    `a_stretch_holds_its_facts_and_nothing_else` and
    `a_stretch_is_kept_once_beside_an_open_span`, `rust_round_repo`'s `each_subject_reads_only_its_own_rounds`,
    `a_later_send_replaces_the_draft`,
    `a_send_joined_over_another_draft_writes_nothing`,
    `the_draft_standing_at_the_deadline_is_final`,
    `a_week_rr14_kept_is_its_first_draft_and_stays_as_it_was`,
    `a_week_is_sent_between_its_opening_and_its_deadline`,
    `mailbox::pass`'s `the_rust_index_puts_each_week_final_once_its_deadline_passes`
    and `a_silent_week_is_put_with_nothing_sent`,
    `a_session_grows_by_revisions_and_is_never_rewritten`,
    `the_record_refuses_an_update_and_a_delete_and_leaves_with_the_account`,
    `the_log_refuses_an_update_and_a_delete_and_leaves_with_the_account`,
    `a_span_starts_once_closes_once_and_one_is_open_at_a_time`,
    `a_span_starts_no_earlier_than_the_last_one_closed`,
    `the_spans_refuse_an_update_a_delete_and_a_second_open_and_leave_with_the_account`,
    `handlers::rust_work_spans`' `a_span_starts_then_closes_and_retries_are_idempotent`,
    `an_account_takes_its_rounds_and_leaves_the_runs` and
    `every_table_refuses_an_update_and_a_delete`, `handlers::rust_rounds`'s
    `each_subject_sees_only_its_own_rounds_and_an_account_takes_its_own`,
    `a_send_joined_over_another_draft_is_answered_with_the_one_that_stands`
    and `a_round_reads_back_with_its_runs_under_an_etag` (a run's keys are
    exactly `toolchain`, `ended`, `refusal` and `rustc`), and
    the account-deletion and trigger tests above (invariants 12 and 22).
    *Not enforced:* that every read of `rust_round` filters on its subject,
    which the repository's three readers do today
    (`git grep -n rust_round -- 'crates/db/rust_round/src/*.rs'`), and so
    does the count in `storage_repo::kept` (invariant 33).
    **A week of mock interview** (IW4, paulgsc/some-ui#2935) is kept and
    read the same way. The week is the routine's, a `brief` file
    (`interview-week-<id>.json`) served only to its own subject
    (`GET /interview-weeks[/:id]`). What the owner sent of it (each question
    answered and each teleprompter card read, its take named by voice-note
    id and when it was recorded, an answer's rung when the phone says it
    (`aloud`, `cues` or `own`: how the owner gave it, passed through to the
    record for the essay and never a score; paulgsc/some-ui#3175, IW8;
    the record also names each question's `ground`, a slug such as `open`
    or `work`, read from the week),
    those passed over, when Send was pressed
    and when it reached home) is a draft until the deadline
    (`interview_week_draft`) and final at it (`interview_week_final`), by
    the same rules, kept once in `rust_round_repo::draft`, for both kinds of
    week: a draft that no longer reads as its kind's send is never made
    final, and stays a draft for a person to read. Both are the
    subject's, read only by them (`GET /interview-weeks/:id/record`), never
    audio, and deleted only with the account; the final is never updated.
    The record also names each question's first take, the earliest
    `interview` note held for it by when it was recorded, which the phone
    sends home on its own whether or not a send names it (IW8,
    paulgsc/some-ui#3175; `voice_repo::interview::firsts`): a note no send
    names is held, heard and filed like any other, never refused. A
    final week's record reaches the subject's own mailbox as
    `index-interview-*` (`mailbox::index::interview`) under the same terms
    as `index-rust-*`. Not yet counted by `GET /subjects/me/kept` (#844).
    *Enforced by* `rust_round_repo::interview`'s
    `a_send_is_a_draft_until_the_deadline_then_final`,
    `handlers::interview_weeks`' `a_week_reads_back_as_the_routine_put_it_and_only_for_its_subject`,
    `the_draft_standing_at_the_deadline_is_final_at_the_first_read`,
    `a_send_joined_over_another_draft_is_answered_with_the_one_that_stands` and
    `the_record_names_each_questions_first_take_sent_or_not`,
    `voice_repo::interview`'s `each_questions_first_is_its_earliest_note`,
    `mailbox::pass`'s `the_interview_index_puts_each_week_final_once_its_deadline_passes`,
    and the account-deletion test (invariant 12).
    **Quickfire** (paulgsc/some-ui#4472) is kept and read the same way. A
    set is the routine's, a `brief` file (`quickfire-set-<id>.json`) served
    only to its own subject (`GET /quickfire-sets[/:id]`), and kept only
    when it reads as one with no field beyond its format's
    (`rust_round_repo::quickfire::read`; refused as `not_a_set` otherwise),
    since what else it said could be an answer. **Home never reads the
    answers:** the routine keeps each set's key in the mailbox's
    `quickfire-key` folder, which the pass does not read (`READS`). It only
    archives a key (invariant 21), fetching its bytes once it has been
    live for `MAILBOX_ARCHIVE_DAYS` (at least 30) and passing over one the
    mailbox still holds back (`403`), into `mailbox_archive`, which no route
    reads. One whose set never reached home goes with the next due. So no
    route, count or status of a set, a pick or a key says whether a pick was
    right. The routine's essay about a closed week (invariant 23's cards essay
    from the mailbox) may say so in its own words. Home works out nothing
    from them: it shows its title, and a failed render's scene names, as they
    are written, to nobody but its owner.
    `quickfire_pick` keeps every pick the owner makes on a card (the
    choice's letter, when, and when it reached home), before or after the
    set's `due`; the latest stands. It is the subject's, read only by them
    (`GET /quickfire-sets/:id/record`, with the ids of the `quickfire` notes
    said for each card, but those set aside), append-only, and deleted only
    with the account. The record of each closed set among the 85 newest (17 weeks when all
    five topics have one; fewer if they would not fit its ceiling) reaches the subject's own mailbox as
    `index-quickfire-*` (`mailbox::index::quickfire`) under the same terms
    as `index-rust-*`. Not yet counted by `GET /subjects/me/kept` (#844).
    *Enforced by* `rust_round_repo::quickfire`'s
    `a_set_with_anything_the_format_lacks_is_refused` and
    `a_pick_is_never_rewritten_and_leaves_with_its_account`,
    `handlers::quickfire_sets`'
    `a_set_reads_back_as_the_routine_put_it_and_only_for_its_subject` and
    `a_pick_is_kept_and_nothing_says_whether_it_was_right`,
    `mailbox::pass`'s `a_quickfire_set_that_says_an_answer_is_never_kept`,
    `a_quickfire_set_an_older_home_kept_is_read_and_a_bad_one_never_is`,
    `a_quickfire_key_is_only_ever_archived_and_costs_an_idle_pass_nothing`,
    `a_key_held_back_or_missing_is_passed_over_and_asked_for_once`,
    `a_key_put_after_its_set_is_archived_once_it_is_old_enough`,
    `no_route_reads_the_archive_or_a_quickfire_key`,
    `the_quickfire_index_puts_each_closed_sets_picks_and_takes` and
    `the_quickfire_index_reaches_seventeen_weeks_and_says_what_a_full_one_leaves_out`, and the
    account-deletion test (invariant 12). *Not enforced:* that a set's own
    words (a question, who it is `by`) give no answer away; the routine
    writes them.

29. **The owner's written reflections are append-only, one per id, and only
    their text, session and time reach the mailbox.** `written_reflection`
    keeps each typed line the phone sends home about a study session
    (paulgsc/some-ui#2178, HF3; `apps/www/src/lib/session-reflection`): the
    phone's id for it, the session's, when it was written and how far into
    the session, the line as typed, and when it reached home. Home is the
    owner's own store (paulgsc/some-ui#2174, decision D1), so it is the
    record, and the phone lets one go only once home holds it. A reflection
    is never updated (a trigger aborts an `UPDATE`) or replaced (a different
    reflection under a held id is a `409`), and never deleted but with the
    account. It is written only by `PUT /routine/reflections/:id`, which
    refuses a spoken reflection (a voice note's, invariant 23) and the
    one-tap answers by name. It is read back only to its own subject's paired
    phones, so each shows the same reflections (`GET /routine/reflections`; a
    browser's session is a `403`)
    (paulgsc/some-ui#4050, HS5; asked whether home may "let your own signed-in
    phones read back your typed reflections and soundbite notes", the owner,
    2026-12-23: "yes to both", this being one of two questions);
    `GET /subjects/me/kept` counts its rows and reads its earliest `at`, and
    nothing else of it (invariant 33). It is deleted with the
    account by both the sweep and the migration's trigger (invariant 12).
    Rolling back the migration that creates it fails once it holds a row,
    rather than dropping the record. The same route files what the
    reflections routine reads of it, once, for the mailbox's `reflection`
    folder (invariant 19): its id, its session, when it was written and the
    text; never the one-tap answers, how far into the session, or anything
    that points at audio (decision D2). The text is the owner's own words, so
    it never reaches a log line: the handler records only `otel.kind`
    (invariant 6).
    *Enforced by* `reflection_repo`'s `the_table_holds_exactly_its_described_columns`,
    `a_reflection_is_stored_once_and_never_replaced` (an `UPDATE` is
    refused), `the_answer_is_the_reflection_as_the_phone_keeps_it`,
    `a_spoken_reflection_or_the_answers_are_refused_by_name`,
    `reflections_read_back_newest_first_and_only_to_their_subject`,
    `the_migration_round_trips_and_refuses_to_drop_a_record` and
    `the_record_leaves_with_the_account`, and `handlers::routine`'s
    `a_written_reflection_is_kept_once_and_filed_once_as_text`,
    `written_reflections_read_back_to_the_owners_phones_only` and
    `a_spoken_reflection_or_the_answers_are_refused_and_nothing_is_filed`.
    *Not enforced:* that nothing else writes the table, which
    `git grep -n written_reflection -- '*.rs'` shows today.

30. **The owner's study notes are append-only, one per id, never parsed,
    and leave home only for the owner's own phones.** `study_note` keeps the text the phone writes
    beside a soundbite or a LeetType spoken answer, once the phone is paired
    (paulgsc/some-ui#2180, HF5; owner's decision D1 on
    paulgsc/some-ui#2174, and #1934's "never home" lane folded in): one kind
    per store the phone keeps (`study_note_repo::Kind`, a closed list).
    `soundbite` is a soundbite's record, keyed by the soundbite's id: when it
    was recorded, how long it ran, its container and size, and what the
    phone noted around it (how it came to be recorded, the most recent
    session it knew of, how many were open, its time zone). `leetype` is a
    spoken answer's note, keyed by its own id: the session file and screen,
    the one-sentence prompt, the rubric shown after answering, the points the
    owner ticked, the answer typed where they could not speak, and the take
    it notes by the voice note's id only (its audio is `voice_note_audio`'s,
    invariant 23). A note is the subject, the kind, the phone's id, the body
    byte for byte (the JSON value's own text: the whitespace around it is
    trimmed, nothing within it changed) with its SHA-256, and when it reached
    home. Home checks only that a body is one JSON object within
    `study_note_repo::BODY_CEILING`, as the Korean record does (invariant
    25), so what a note says stays the phone's to judge. A note is never
    updated (a trigger aborts an `UPDATE`) or replaced (other bytes under a
    held id are a `409`; the same bytes are `unchanged`), and never deleted
    but with the account. It is written only by `PUT /study-notes/:kind/:id`,
    whose span skips its arguments and whose refusals name fields in fixed
    words, so nothing a note says (an answer can carry what the owner typed)
    reaches a log line; a soundbite's is read back only to its own subject's
    paired phones (`GET /study-notes/soundbite`; a browser's session is a
    `403`)
    (paulgsc/some-ui#4050, HS5; asked whether home may "let your own signed-in
    phones read back your typed reflections and soundbite notes", the owner,
    2026-12-23: "yes to both", this being one of two questions);
    a note stays when its recording is deleted for good (invariant 23), so
    what shows one asks what became of the recording too;
    a LeetType answer's is readable by no route, since no screen shows one;
    no file the poller files reads either; and it is deleted with
    the account by both the sweep and the migration's trigger (invariant
    12). Rolling back the migration that creates it fails once it holds a
    row, rather than dropping the record.
    *Enforced by* `study_note_repo`'s `the_table_holds_exactly_its_described_columns`,
    `a_note_is_stored_once_and_never_replaced` (an `UPDATE` is refused),
    `the_body_kept_is_the_bytes_sent_verbatim`,
    `a_refused_write_names_each_field_and_writes_nothing`,
    `the_migration_round_trips_and_refuses_to_drop_a_record` and
    `the_record_leaves_with_the_account`, and `handlers::study_note`'s
    `refusals_name_their_fields_and_notes_stay_apart` (a refusal never quotes
    the note), `a_paired_phone_sends_a_note_home_once` and
    `soundbite_notes_read_back_to_the_owners_phones_only`, with
    `study_note_repo`'s `soundbite_notes_read_back_verbatim_and_only_to_their_subject`.
    *Not enforced:* that nothing else writes or reads the table, which
    `git grep -n study_note -- '*.rs'` shows today and review keeps.

31. **The owner's drama prompts and Rust Rounds asks are append-only, one
    per stamp, and only their stamp and markdown, or the ask's stamp, kind,
    due and ref and, for a `try` ask, the text of the paste it names, reach
    the mailbox.** `drama_prompt` keeps each
    next scene's prompt the phone asks for and sends home
    (paulgsc/some-ui#2179, HF4; "Ask for the next scene"): the prompt's
    stamp (`drama-` and the moment it was asked for, which the drama that
    answers it carries), its markdown as the phone wrote it (a note for an
    agent, a line naming each scene note by the phone's id, the tree prompt
    with the scene asked for and the last drama's review), and when it
    reached home. Home is the owner's own store (paulgsc/some-ui#2174,
    decision D1), so it is the record, and the phone lets one go only once
    home holds it. A prompt is never updated (a trigger aborts an `UPDATE`)
    or replaced (a different prompt under a held stamp is a `409`), and never
    deleted but with the account. It is written only by
    `PUT /routine/prompts/:stamp`, which refuses a stamp that is no moment
    on the calendar, a blank text or one over 256 KiB, and a text the Jobs
    mailbox would refuse (a `data:` URI, a run of 256 or more base64
    characters, a Drive link), so home keeps no prompt it could not hand on;
    its text is readable by no route (`GET /subjects/me/kept` counts its
    rows and reads its earliest stamp, invariant 33; `GET
    /rust-weeks/:id/replies` answers the `ref` of the caller's own `reading`
    asks of one week, below; `GET /routine/files` answers the stamp of the
    caller's newest `drama-` prompt as `asked`, so either phone says when the
    next scene was asked for (C2860, Claude's decision, 2026-12-23, HS5,
    paulgsc/some-ui#4050; any session of the caller's own reads it, a
    browser's too: a moment, no words); and no `GET` answers anything else of
    a row: Claude's decision, 2026-12-22, paulgsc/some-ui#4156; before it no
    `GET` answered a row's contents), and
    deleted with the account by both the sweep and the migration's trigger
    (invariant 12). Rolling back the
    migration that creates it fails once it holds a row, rather than
    dropping the record. The same route files what the reflections routine
    reads of it, once, for the mailbox's `prompt` folder (invariant 19): its
    stamp and its markdown; never a scene note's audio, which went home as
    a voice note (invariant 23) and reaches the routine only as its
    transcript (decision D2). The text holds the owner's own words, so it
    never reaches a log line: the handler records only `otel.kind`
    (invariant 6).
    The same table and route keep the owner's Rust Rounds asks
    (paulgsc/server#1584, RR36; RR34): under a `rust-` stamp, the body
    `{ stamp, ask, due, ref }`, where `ask` is `try`, `focus` or `reading`, `due` an
    instant in UTC to the millisecond, from the stamp's moment to 28 days
    after it, and `ref` the id of what it is about, a paste
    (`<week>:PASTE:<at>`) for `try`, a focus take (`<week>:FOCUS:<at>`)
    for `focus` or a reflection said on a reading
    (`<week>:<ticket>:reading:<n>:<at>`, RR40, paulgsc/some-ui#4156) for
    `reading`, checked for shape only (each reaches home on its own lane).
    A stamp more than 5 minutes ahead of home's clock is refused. Three
    nullable columns hold them (`ask`, `due`, `ref`, added without a
    rebuild); a `drama-` row has its text and none of the three, a `rust-`
    row all three and an empty text, a rule `drama_prompt_repo`'s type
    (`Asked`) and its one writer hold, not a CHECK (call C2571). What the
    on-call routine reads of an ask is filed for the `prompt` folder in the
    same transaction: its stamp, `ask`, `due` and `ref`, never the take; a
    `try` ask's paste goes as the one exception, below. After each `PUT` of an ask, a repeat included, after an account's
    deletion, and once at start,
    `file_host` writes the ring marker, `${STORAGE}/routine/ring`
    (`routine_ring::ring`): at most 100 unanswered asks of every subject, the latest
    due, as stamps and instants only, with `answers: true` (answered asks are left out), never a subject, a ref or a text.
    The read takes the 100 asks due latest and then drops the answered ones,
    so it stays bounded; an unanswered ask older than those 100 falls off the
    marker, long after the ringer stopped refiring it. It
    is the table's one read across subjects, read from the end of
    `drama_prompt_by_due`, and the ringer, which reads only that file, never
    reaches the database or the
    mailbox. An ask leaves the marker once its subject's copy of the mailbox
    holds the routine's answer, `rust-answer-<digits>.json` in `brief`
    (`some-ui.rust-answer/1`, a key read of `mailbox_item`), and the marker
    is written again after each mailbox pass that kept a file. A `try`
    ask's paste goes to the routine too, once per ask, as
    `<stamp>.paste.json` (`some-ui.rust-paste/1`: the stamp, the ref and the
    paste's text, never its note): with the ask when home holds the paste,
    else from `PUT /rust-weeks/:id/pastes/:at` when it arrives, matched to
    the millisecond whatever offset it was written with; the first paste
    filed for an ask stands. What the routine replies to a `reading` ask
    speaks of how the owner understood what they read, so it is theirs
    alone: it travels in the ask's answer (`outcome` `replied`, its words in
    `reply`), is kept in `mailbox_item` like every routine file, and is read
    back only by its own subject (`GET /rust-weeks/:id/replies`: the
    reflection's `ref`, when it was answered, and the words or that it was
    refused), never logged.
    The marker is written only when its asks change. My data does
    not count an ask as a scene ask (invariant 33).
    *Enforced by* `drama_prompt_repo`'s `the_table_holds_exactly_its_described_columns`,
    `a_prompt_is_stored_once_and_never_replaced` (an `UPDATE` is refused),
    `the_answer_is_the_prompt_as_the_phone_wrote_it`,
    `a_stamp_is_a_real_moment`, `refusals_name_each_field`,
    `a_prompt_carrying_audio_or_a_drive_link_is_refused`,
    `the_migration_round_trips_and_refuses_to_drop_a_record` and
    `the_record_leaves_with_the_account`, `a_rust_ask_is_stored_once_and_never_replaced`,
    `the_type_holds_the_drama_and_rust_rule`, `an_asks_refusals_name_each_field`,
    `the_ring_reads_every_subjects_latest_asks`, `an_answered_ask_leaves_the_ring`,
    `a_try_asks_paste_is_found_by_its_instant`, `a_reading_ask_names_a_reflection`,
    `an_answer_reads_as_its_name_says`, `a_weeks_replies_are_its_reading_asks_answered` and
    `the_ask_migration_round_trips_and_refuses_to_drop_an_ask`, `handlers::routine`'s
    `a_drama_prompt_is_kept_once_and_filed_once_as_text`,
    `files_say_what_either_phone_opened_and_last_asked` (the stamp, never the
    text),
    `a_prompt_the_mailbox_would_refuse_is_refused_and_nothing_is_filed`,
    `a_rust_ask_is_kept_once_and_filed_once` and
    `an_ask_home_would_not_keep_is_refused_and_nothing_is_filed` and
    `a_try_ask_files_the_paste_home_holds` and
    `a_reading_ask_is_kept_and_filed_by_its_ref`, `handlers::rust_rounds`'s
    `a_paste_a_held_ask_names_is_filed_for_it` and
    `a_weeks_replies_are_what_the_routine_answered_its_reflections`, and
    `routine_ring`'s `the_ring_marker_holds_the_asks_and_nothing_else`, and `lifecycle`'s
    `drama_prompt_has_one_production_writer_which_holds_its_rule`.
    *Not enforced:* that no SQL built at run time writes the table, which
    the writer scan cannot see; and that
    `drama_prompt_repo::carries` reads a text as the mailbox's
    `carriesRefusal` does, which a change on either side can break (each
    side's tests pin the same cases).

32. **The owner's ideas are append-only, one revision per send that changes
    one, and name their takes only by id.** An idea is one record on home
    (STUDIO ST26: paulgsc/server#645; the phone's half paulgsc/some-ui#2453,
    the owner's decisions there, 2026-11-01). `idea_revision` keeps each send
    that changed it: the phone's id for the idea, when the phone began it
    (every revision carries the first's), when the owner pressed Send, the
    title they typed (trimmed, 1 to 80 characters), the topic (the owner's
    word is "subject"), the format (`short` or `video`), its keywords
    (sorted, so a reordered list is the same bundle), the question set's
    version, and when it reached home. `idea_answer` keeps
    each answer of a revision: the question, and either a `studio` voice
    note by the phone's id (its audio is `voice_note_audio`'s and went home
    only through `PUT /voice-notes/:id`, invariant 23) or the words typed
    when voice failed (1 to 1,000 characters). The first question of the
    set is always answered. A note an answer names must already be one of
    the subject's own `studio` notes on home and not one the owner set
    aside (`voice_note_set_aside`, invariant 23), read in the transaction
    that writes, or the send is a `409` naming each note by id and writes
    nothing. `idea_furnishing` keeps every change of the "still furnishing"
    mark, the latest standing; it is the owner's alone, and nothing reads
    it for a routine or the mailbox. `idea_set_aside` keeps the one mark
    that takes an idea out of the list for good: a mark, never a delete,
    after which the idea takes no new revision. `idea_list_mark` keeps each
    entry the owner adds to or takes off the topics and keywords lists, the
    latest per entry standing over the seeds `idea_repo` names. A topic or
    keyword a send adds to the idea, one its latest revision does not carry,
    must be on the lists as they stand; one the latest revision carries
    stays valid after it is taken off. So taking an entry off leaves every
    idea that uses it as it is, and still editable (paulgsc/server#645,
    "Taking one off leaves the ideas that use it unchanged", and the
    prototype the owner approved on paulgsc/some-ui#2453, 2026-11-01). Every table is
    the owner's record, so none is ever updated (each trigger aborts an
    `UPDATE`) or replaced: a send whose `sentAt` a revision holds is
    `unchanged` with the same bundle and a `409` with another, a send whose
    bundle is the latest revision's is `unchanged`, and a mark that changes
    nothing writes nothing. Nothing is deleted but with the account, by both
    the sweep and the migration's triggers (invariant 12), and rolling back
    the migration that creates them fails once any holds a row. They are
    written only by `PUT /ideas/:id`, `PUT /ideas/:id/furnishing`,
    `PUT /ideas/:id/set-aside` and `PUT` and `DELETE
    /idea-lists/{topics,keywords}/:name`, and read only by `GET /ideas`,
    `GET /ideas/:id` and `GET /idea-lists`, each for the caller's own
    subject (another subject's idea is a `404`), and `idea_revision` counted
    by `GET /subjects/me/kept` (invariant 33). A send's notes are held by
    `voice_repo::set_aside::studio_take_held`, the rule a queued video's
    takes are held to (invariant 36). `GET /ideas` lists at most
    the 1,000 newest begun of the ideas not set aside, and says `more` when
    it holds others back. A read carries, for each answer's note, what home
    heard in it (invariant 23), unless the owner set the note aside after
    the send: then the answer says `setAside` and carries no words. An
    answer whose note the owner deleted from My data (invariant 23) keeps
    its place in every revision that names it, carries no words, and says
    `deletedAt`, read from the note's receipt. A later send may keep that
    note in the same answer, so the idea can still change, and may not name
    it anywhere else. No file the poller
    files reads them, so they never leave home for the mailbox; a routine
    reads an idea's takes only as their transcripts, as before. A title, a
    typed answer and what was heard are the owner's own words, so they never
    reach a log line: every handler records only `otel.kind` (invariant 6),
    and a refusal names fields in fixed words and notes by id.
    *Enforced by* `idea_repo`'s `the_tables_hold_exactly_their_described_columns`,
    `a_send_is_a_revision_and_the_same_bundle_again_is_unchanged`,
    `no_row_is_ever_updated`,
    `a_named_note_must_be_the_subjects_own_studio_note_on_home`,
    `what_a_send_adds_must_be_on_the_lists_as_they_stand`,
    `a_note_set_aside_is_not_held_and_its_words_leave_the_idea`,
    `an_answer_whose_recording_was_deleted_keeps_its_place`,
    `the_list_says_when_it_holds_back_ideas`,
    `the_lists_start_with_their_seeds_and_each_mark_is_kept`,
    `the_latest_furnishing_mark_stands_and_every_mark_is_kept`,
    `an_idea_set_aside_leaves_the_list_for_good`,
    `the_migration_round_trips_and_refuses_to_drop_a_record` and
    `the_record_leaves_with_the_account`, and `handlers::ideas`'s
    `refusals_name_their_fields_and_records_stay_apart` and
    `nothing_an_idea_says_reaches_a_log_line`.
    *Not enforced:* that nothing else writes the tables, which
    `git grep -n -e idea_revision -e idea_answer -e idea_furnishing -e idea_set_aside -e idea_list_mark -- '*.rs'`
    shows today; and that the phone's question sets match
    `idea_repo::QUESTION_SETS`, which a new set on the phone breaks until
    home names it too.

33. **My data's count of what home keeps for good reads counts and one
    time per kind, for the caller's own subject only.**
    `GET /subjects/me/kept` (paulgsc/some-ui#2519, MY-DATA MD2b), a
    `Paired` phone's (no session is a `401`, a browser's cookie session a
    `403`), answers, for each kind of record the owner keeps for good
    (the phone's `KEPT_FOR_GOOD`), how many home holds for the caller's
    subject and the earliest time they name, in one statement
    (`storage_repo::kept`, its one caller `handlers::subjects`):
    `sessions` (rows; earliest `created_at`), `written_reflection` (rows;
    `at`), `idea_revision` (distinct ideas; `created_at`),
    `activity_outcome` (rows; `started_at`), `korean_entry` (distinct kind
    and key; `written_at`), `jobs_event` (rows; `at`), `aph_entry`
    (distinct entries; `written_at`), `leetype_session_event` (distinct
    sessions; `at`), `rust_round` (rows; `received_at`), `drama_prompt`
    (its `drama-` rows; the earliest stamp, as the moment it names; a
    `rust-` ask is no scene's, and the phone has no kind for it yet),
    `studio_sitting_event` (distinct sittings; `at`),
    `studio_video_queued` (distinct videos; `queued_at`), `rust_week_final`
    and `rust_week_sent` (distinct weeks across both; `received_at`) and `rust_round_log` (distinct sessions;
    `started_at`). Each part filters on
    `subject_id` and reads by a key or index that starts with it, so the
    read is a range read of that subject's rows, and its answer is at most
    one row per kind. It reads no body, text, title, key or id out of any
    of them, and no size: none of these tables keeps one, and summing their
    bodies would read every record the subject holds (room per table is
    `storage_sample`'s, across subjects). A kind the subject holds none of
    is left out. Its span skips every argument (invariant 6).
    *Enforced by* `storage_repo::kept`'s
    `home_counts_each_kind_it_keeps_for_good_and_since_when_for_its_subject_only`
    and `handlers::subjects`'s
    `a_paired_phone_reads_how_much_home_keeps_for_good_of_its_own_record`
    (the answer's keys are exactly `kind`, `count` and `since`, another
    subject's record is not counted, and a browser's session is a `403`).
    *Not enforced:* that each part reads only by an index that starts with
    `subject_id`, which `EXPLAIN QUERY PLAN` of the statement shows today
    (a `SEARCH … (subject_id=?)` per table) and a new kind or a dropped
    index can break; and that the list matches the phone's
    `KEPT_FOR_GOOD`, which a kind added on either side breaks until the
    other names it.

34. **What the app saw happen holds ids, timings and endings only, append-only.**
    `app_event` keeps one event per obligation the owner's phone ran to an
    ending, once the phone sends it home (paulgsc/some-ui CK2, #2381): a take
    today, a listening, a spoken line or a note sent home next. An event of
    the `outcome` family holds the process family, the screen and the ending
    by the code's own names (1 to 64 lowercase letters, digits, `-` or `.`,
    which leaves no room for a sentence), whether it worked, failed or was
    stopped, how long it took to be ready and to run, a take's peak level
    (0 to 1), the build's commit, when it started and when it reached home.
    An event of the `engagement` family (paulgsc/some-ui ENG2, #2535) holds
    whether the owner used something the app offered: which of six kinds
    (`offered`, `taken`, `passed-over`, `left`, `said`, `entered`), the
    pipeline and the affordance by the registry's ids, the surface (`apk` or
    `web`), when, and only its kind's own extras, each a name from the code,
    the phone's id for something it made, or an earlier instant (when a
    passed-over offer was made and how the visit ended, when a left one was
    taken, where it stopped and, when the phone knows it, the id of the
    screen it went to (paulgsc/some-ui#3367, the owner's answer), a said
    one's answer id; an entered one's id, the route that reached the
    practice (`clock-offer`, `reminder`, `direct`, `other` or `unknown`),
    whether the app was already open (`cold`, `warm` or `unknown`) and,
    only for a `clock-offer` route, the id of Clock's `offer` record
    (invariant 42); and, on a taken
    or left one when the phone knows it, the id of the entry it began under,
    absent meaning unknown, never direct (paulgsc/some-ui#3950: ask #3951,
    the owner's answer, call C2390)).
    Neither family holds audio, words or anything of what was recorded or read
    (the owner's C3, paulgsc/some-ui#2369), nor a field outside its family's
    own: an unknown field or family is refused whole. A further family is a
    new variant of `app_event_repo::Event`, held to the same limits. The table is never
    updated (a trigger aborts an `UPDATE`) or replaced (a different body
    under a held id is a `409`), and is deleted only with the account. It is
    written only by `PUT /app-events/:id`, readable only by its own subject,
    as counts per family, process and screen, and per pipeline, affordance
    and surface (`GET /app-events/summary`), and, for the affordances asked,
    as its own `left` events (their ids, surface, place, next, entry and
    instants, nothing else) over at most 35 days (`GET /app-events/lefts`, at most 16
    affordances and `app_event_repo::WINDOW_READ` events a read), so the phone
    can find its sittings (paulgsc/some-ui#3761, CLK15; call C1854),
    and deleted with the account by both the sweep and the migration's
    trigger (invariant 12). Rolling back the migration that creates it fails
    once it holds a row, rather than dropping the record.
    *Enforced by* `app_event_repo`'s `the_table_holds_exactly_its_described_columns`,
    `an_event_is_stored_once_and_never_replaced` (an `UPDATE` is refused),
    `an_unknown_field_or_family_is_off_shape`, `every_rule_names_its_field`,
    `an_engagement_carries_its_kinds_fields_and_no_others`,
    `a_left_may_name_the_screen_it_went_to`,
    `an_entry_carries_its_route_launch_and_offer_and_no_others`,
    `a_taken_or_left_may_name_the_entry_it_began_under`,
    `the_migration_round_trips_and_refuses_to_drop_a_record` and
    `the_record_leaves_with_the_account`, and `handlers::app_events`'s
    `a_paired_phone_sends_its_outcomes_and_the_summary_counts_them`,
    `lefts_are_the_callers_own_of_the_affordances_asked`,
    `a_window_or_affordance_out_of_shape_is_refused_by_name` and
    `nothing_an_event_says_reaches_a_log_line`, and `app_event_repo`'s
    `the_lefts_asked_come_back_in_order_with_their_own_fields`.
    *Not enforced:* that nothing else writes the table, which
    `git grep -n app_event -- '*.rs'` shows today.

    **Each ended week's report is kept once, as written** (paulgsc/some-ui
    ENG12, #2700; #821). `report_week` holds, per subject and ISO week, the
    period read `GET /app-events/weeks/:week` answers, exactly as
    `report_weeks` gave it to the render worker: counts per pipeline,
    affordance and surface, and days, and the walkthrough's friction
    measures over the 28 days ending with the week (paulgsc/some-ui WALK5,
    the owner's C861: days opened per affordance, the days measured, lefts
    per place with how many moved on and their median time, whether that
    read was partial, Applying's debrief count and median friction from
    `jobs_event`; a median of fewer than 5 is not said), nothing more than
    that read holds. It
    is written once a week has ended, never updated (a trigger aborts an
    `UPDATE`), and deleted only with the account; its file on the drive,
    `report-weeks/<week>.json`, and the video and work made from it, leave
    within the minute once the account has gone (`report_weeks::tidy`), the
    render worker's logs of it included; with several accounts, once no
    account holds the week. Only
    `report_weeks` writes it, holding the deletion lock across a statement
    that checks the account stands (invariant 9).
    *Enforced by* `app_event_repo::report`'s
    `a_kept_week_is_never_rewritten_and_leaves_only_with_its_account` and
    `report_weeks`'s
    `no_owner_writes_nothing_and_a_week_no_longer_the_owners_leaves_the_drive`.
    Its video's `YouTube` links and the receipts of each step let go
    (`report_video_link`, `report_video_deletion`) are kept as the essays'
    are: append-only, and deleted only with the account
    (`app_event_repo::report_video`'s
    `links_and_receipts_are_never_rewritten_and_leave_only_with_their_account`).

35. **A take's meaning is treated as what was said: subject-scoped, never
    logged, never filed, never answered, and it leaves with the take.**
    `voice_note_meaning` is the take library's meaning index
    (paulgsc/some-ui#2590, ST32; docs/take-library.md, "Where the meaning
    index lives"): for each Studio take (a `studio` note, invariant 23) a
    model heard words in, one vector per embedding model, made on home's CPU
    by a static model home holds (`file_host::meaning`, Model2Vec's
    `potion-multilingual-128M`, mounted from `/models` and never downloaded
    at run time) from the take's chosen words, the hearing
    `GET /voice-notes/:id/heard` answers. A vector is a function of what was
    said, so it is held as the words are. It holds nothing but the subject,
    the note's id, the model's name and the vector (256 `f32`s,
    little-endian): no `ref`, no text and no time. It is derived, so it is
    not append-only: a take whose chosen words a better transcript replaces
    has its vector replaced, and the table can be made again from the
    transcripts. It is written only by `voice_repo::meaning::index`, for a
    `studio` note the subject holds, in the statement that writes, from
    `file_host`'s transcriber only (`transcribe::pass`, on only when both
    `TRANSCRIBE_ENABLED` and `MEANING_ENABLED`): in the transaction that
    keeps a hearing, and for a take heard before the index existed in a
    catch-up of at most a batch a pass, each in its own transaction, both
    under the deletion hold (invariant 9). It is read only by
    `voice_repo::takes`' search (`voice_repo::meaning::vectors` is not
    `pub`), whose one caller is `GET /voice-notes/takes?q=` (invariant 23):
    the search answers takes, ranked by meaning, and `by` says `meaning`,
    never a vector or a score. The asked words are embedded on that
    request's path and kept nowhere. No vector, no asked words and no words
    embedded reach a log line (the transcriber's pass logs how many takes it
    gave a vector, a count; the handler's span skips every argument), no
    vector is filed for the Jobs mailbox (invariant 19 files transcripts,
    not this table), and no route answers one. A take's vectors leave with
    it: My data's delete of a take (`voice_repo::delete`) removes them in
    the transaction that removes its words, and the account sweep and the
    migration's own trigger remove them with the account (invariants 9, 12
    and 22). Off, or for a take with no vector yet, the search is by words
    and `by` says `words`.
    *Enforced by* `voice_repo::meaning`'s
    `the_table_holds_exactly_its_described_columns`,
    `only_a_heard_take_the_subject_holds_gets_a_vector`,
    `a_takes_vector_is_made_from_the_words_the_library_lists`,
    `the_takes_heard_before_the_index_wait_oldest_first_until_indexed` and
    `a_subjects_vectors_are_its_own_and_leave_with_the_account`;
    `voice_repo::takes`' `a_search_by_meaning_ranks_the_indexed_takes_best_first`
    and `a_heard_take_not_indexed_yet_makes_the_search_one_by_words`;
    `voice_repo::delete`'s `a_take_switched_on_goes_and_leaves_a_receipt`;
    `transcribe::pass`'s `a_take_heard_is_given_its_vector_with_its_hearing`,
    `the_takes_heard_before_the_index_get_their_vectors_a_batch_a_pass` and
    `no_transcript_or_audio_reaches_a_log_line`; `meaning`'s
    `a_vector_is_the_unit_mean_of_its_known_tokens_rows`; `handlers::voice`'s
    `a_paired_phone_searches_its_takes_by_meaning`; and invariants 9, 12 and
    22's own tests, which hold every subject-scoped table.
    *Not enforced:* that nothing else writes or reads the table, which
    `git grep -n voice_note_meaning -- '*.rs'` shows today and review keeps;
    and that no log line holds an embedded text, which holds because
    `meaning::StaticModel::embed` logs nothing and its callers log counts
    only, by review.

36. **A finished video's DNA is append-only, one row per revision queued,
    names its takes only by id, and stays on home.** Finishing a video on
    the phone queues its DNA on home (STUDIO ST33, slice 1:
    paulgsc/some-ui#2591; the owner's decision 9 on paulgsc/some-ui#2248,
    2026-11-04: "it's a promise, it's not concurrent with my work in
    studio"). `studio_video_queued` keeps one row per revision the phone
    queues: the phone's id for the video, the revision, the title (trimmed,
    1 to 200 characters), when the owner finished it (`queuedAt`, ISO-8601
    UTC to the millisecond), the template's kind, id and version, the DNA's
    bytes exactly as sent (`some-ui.video-dna/1`, at most 256 KiB) with
    their SHA-256, and when it reached home. Home checks only the schema,
    that `video` and `rev` are the path's, the title, `queuedAt`, the
    template, that `takes` is a list of `{ scene, note }` (at most 200) and
    that `shape` and `data` are JSON objects; it reads nothing inside
    `shape` or `data`, and a field version 1 does not carry is refused. A
    take names a voice note by the phone's id and nothing else: the note
    must already be one of the subject's own `studio` notes on home and not
    one the owner set aside (`voice_note_set_aside`, invariant 23), read in
    the transaction that writes by `voice_repo::set_aside::studio_take_held`,
    the rule an idea's answer is held to (invariant 32), or the DNA is a
    `409` (`conflict`, as an idea's send naming a note home lacks) naming
    each such note by id under `details.notes`, and writes nothing. Its
    audio is `voice_note_audio`'s, went home only through
    `PUT /voice-notes/:id` (invariant 23), and a take carries only its note
    id, beside the scene it plays in, and no other field. The table is
    never updated (a trigger aborts an `UPDATE`) or replaced: the same
    bytes under a queued revision (by their SHA-256) are
    `unchanged`, other bytes a `409`. Nothing is deleted but with the
    account, by both the sweep and the migration's trigger (invariant 12),
    and rolling back the migration that creates it fails once it holds a
    row. It is written only by `PUT /studio/videos/:video/queued/:rev` and
    read only by `GET /studio/videos` (the newest 200 queued, each with
    its title, times and `stage`, `queued` in this slice), each for the
    caller's own subject, and counted by `GET /subjects/me/kept` (invariant
    33). No routine reads it and no file the poller files carries it, so a
    queued DNA never leaves home for the mailbox. A title, a shape and a
    video's data are the owner's own, so none reaches a log line: every
    handler records only `otel.kind` (invariant 6), and a refusal names
    fields in fixed words and notes by id.
    *Enforced by* `studio_video_repo`'s
    `the_table_holds_exactly_its_described_columns`,
    `a_revision_is_queued_once_as_sent`, `no_row_is_ever_updated`,
    `a_take_home_lacks_is_named_once_and_nothing_is_written`,
    `the_list_is_the_subjects_newest_queued`,
    `the_migration_round_trips_and_refuses_to_drop_a_record` and
    `the_record_leaves_with_the_account`, its model's
    `each_checked_field_is_held_to_its_rule` and
    `the_shape_of_the_whole_is_held`, `voice_repo::set_aside`'s
    `a_studio_take_is_held_until_it_is_set_aside`, and
    `handlers::studio_videos`'s
    `refusals_name_their_fields_and_records_stay_apart` and
    `nothing_a_dna_says_reaches_a_log_line`.
    *Not enforced:* that nothing else writes or reads the table, and that
    nothing files it for the mailbox, which
    `git grep -n studio_video_queued -- '*.rs'` shows today; that the
    phone's `dna.ts` (paulgsc/some-ui `@some-ui/video-render`) sends the
    version 1 shape `studio_video_repo` reads, which a change on either side
    breaks until the other follows; that no words of a take appear anywhere
    in `shape` or `data`, a property of the phone's `dna.ts` that home, which
    reads nothing inside them, cannot check; and that a take a queued video
    names stays held: a take a queued video names stays deletable from My
    data (`voice_repo::delete::delete`, the owner's own act, which reads
    nothing of this table); the video then can't be made with it,
    re-queuing a DNA that names it is the `409` above, and slice 2/3 must
    say so to the owner (paulgsc/some-ui#2591).

37. **An admin setting is the deployment's, names who set it by role, and is
    kept for good.** `admin_setting` keeps the levers the operator turns
    while home runs (paulgsc/server#501, ADMIN1; paulgsc/some-ui#2357; the
    first is `rust-rounds`, whether home records Rust Rounds' programs): per
    namespace, one row per revision, its value as JSON (at most
    `BODY_CEILING`, 4 KiB), when it was set, and who set it as a role,
    `owner` (the only account, "The owner's account") or `operator` (a
    subject `OPERATOR_SUBJECTS` lists), never a subject id. So the table is
    not subject-scoped (invariant 1), nothing in it names a person or
    outlives an account by naming it, and deleting the owner's account does
    not revert a lever: the history the operator set stays. This settles
    the conflict #2357 named between an append-only audit and invariant 12
    by keeping no subject, at the cost that a deployment listing several
    operators cannot tell which one set a revision. It is never updated or
    deleted (two triggers abort both), written only by
    `PUT /admin/settings/:namespace` and read only by those routes and by
    the work that follows a lever (the Rust Rounds recorder, once a pass),
    all behind the operator gate ("Who is an operator"). A namespace's
    schema and default are code (`file_host::settings`); an unset one reads
    as its default and says so (`isDefault`).
    *Enforced by* `admin_setting_repo`'s
    `each_change_adds_a_revision_and_every_earlier_one_still_reads` and
    `no_row_is_ever_updated_or_deleted` (which also shows a subject id is
    refused as `set_by`), `privacy`'s schema test (no `subject_id`, so it is
    classified `NOT_SUBJECT_SCOPED`), and `auth::operator`'s tests, which
    walk every admin route.
    *Not enforced:* that nothing else writes the table, which
    `git grep -n admin_setting -- '*.rs'` shows today, and that no
    namespace is given a field that names a person, which belongs to
    review when a lever is added.

38. **The owner's notes on the feeds' episodes are append-only, one per id,
    and name a take only by id.** `episode_note` keeps each note the phone's
    Feedback page left at a moment of a feed's episode and sent home
    (paulgsc/some-ui#2745, SFEED6): the phone's id for it, the feed (any feed
    home makes videos of, `file_host::feeds::Feed`, with no list of feeds
    that take notes: paulgsc/server#983), the episode's key, the moment in milliseconds from
    its start (at most a day), the categories picked from the fixed set of fourteen (each
    once, in the set's order, at least one: the phone's `NoteSchema`, held
    again by a trigger on the table), the voice note id of the library take
    said for it if there is one, when it was written, and when it reached
    home. Home is the owner's own store, so it is the record. A note is never
    updated (a trigger aborts an `UPDATE`) or replaced (a different note
    under a held id is a `409`), and never deleted but with the account:
    there is no delete and no switch to turn one off (the owner's answer on
    paulgsc/some-ui#2749). It is written only by
    `PUT /feeds/:feed/notes/:id` and read only by `GET /feeds/:feed/notes`,
    both a session's for its own subject (a paired phone's or a browser's),
    and deleted with the account by both the sweep and the migration's
    trigger (invariant 12). Rolling back the migration that creates it fails
    once it holds a row, rather than dropping the record, and rolling back
    the one that widens its feeds fails once it holds a note on a feed other
    than the call or Playoff Delta. For a note on the
    call's or Playoff Delta's episodes, the same `PUT` files it, once, for
    the mailbox's `feedback` folder (a note on any other feed is kept on home
    and filed nowhere: the mailbox takes no other, and no routine files notes
    from now on, paulgsc/some-ui#3029) as
    `feedback-<id>.json` (`some-ui.episode-note/1`, invariant 19): all of it
    but when it reached home. A spoken note's words reach the routine only
    as its take's transcript in `transcript`, found by the take's id; its
    audio stays a voice note (invariant 23) and nothing here points at it.
    Home files no issue from a note (SFEED decision 6): the routine reads
    it. Nothing of a note reaches a log line: each handler records only
    `otel.kind` (invariant 6).
    *Enforced by* `episode_note_repo`'s
    `the_table_holds_exactly_its_described_columns`,
    `a_note_is_stored_once_and_never_replaced` (an `UPDATE` is refused),
    `the_answer_is_the_note_as_the_phone_keeps_it`,
    `notes_answer_one_feed_of_the_callers_own_oldest_written_first`,
    `categories_are_the_sets_each_once_in_its_order`,
    `the_table_refuses_categories_out_of_the_sets_order`,
    `refusals_name_each_field`,
    `the_migration_round_trips_and_refuses_to_drop_a_record`,
    `widening_the_feeds_keeps_every_note_byte_for_byte`,
    `a_feed_is_held_to_its_shape` and
    `the_record_leaves_with_the_account`; `handlers::episode_notes`'
    `a_note_is_kept_once_and_filed_once_for_the_mailbox`,
    `notes_answer_the_callers_own_on_one_feed_oldest_first`,
    `every_feed_takes_a_note_by_the_same_path`,
    `a_rust_essay_note_is_kept_and_never_reaches_the_mailbox_pass` and
    `a_refused_note_writes_and_files_nothing`; and `mailbox::pass`'s
    `a_filed_episode_note_is_handed_to_its_folder_naming_its_take_by_id`.
    *Not enforced:* that nothing else writes or reads the table, which
    `git grep -n episode_note -- '*.rs'` shows today; that the fixed set
    matches the phone's `CATEGORIES`, which a category added on either side
    breaks until the other names it (both sides list it in order); and that
    a note's `take` names a voice note home holds, which is not checked, since
    the phone's drain may send the note before the take's audio.

39. **The public site's pictures of home's dashboards hold aggregates only,
    and home keeps none of them.** (retired)
    _Retired:_ 2026-11-23, by the owner (paulgsc/some-ui#3401, story 8;
    calls C1430–C1432, which move C1071, C1073 and C1074). It held the
    pictures home's render worker once took each week of its own Grafana for
    the public site (`site_shots`, the worker's `site-shots` job, on
    `site-shots-network` with a Viewer token, `SITE_SHOTS_GRAFANA_TOKEN`) to
    aggregates, and home to keeping none of them. Home no longer takes them:
    a GitHub job renders the landing's dashboard pictures from the jsonnet
    over mock telemetry, so home's real metrics never leave it. The module,
    the job, the network, the token and the mailbox's `site-assets` folder on
    home's side all went with it, so no code of home's is left for this
    invariant to hold. Home was never given the token, so no week was drawn;
    what the old pass may have left on the drive (`${STORAGE}/site-shots`
    and `renders/site-shots*`: an ask, a mark, a failed log) is read by
    nothing and removed by hand.

Whether separately harmless fields combine into a fingerprint, and whether
timing correlates requests, cannot be linted. They belong to review. Raise them
the way `CLAUDE.md`'s "Drift is loud" asks.

---

40. **A conversation essay's record is append-only, kept only once the
    record's step takes it, and names a take only by id.**
    `conversation_event` keeps each `some-ui.conversation/2` event of a
    conversation (paulgsc/server#1243, HOST16-S; paulgsc/some-ui C1535): the
    topic and points the owner gave, each podcast version the agent wrote, the
    owner's flags and withdrawals, home's measure of a version's audio, the
    green light, the agent's emotion notes and preview offers, and the owner's
    preview approvals, each as sent, numbered in its log, with when it reached
    home. The topic, flags and notes are the owner's own words about their
    work. A point or an
    owner's turn names a take by its voice note id only: the audio and its
    transcript stay where home keeps them (invariant 23), and nothing here
    points at them. An event is never updated (a trigger aborts an `UPDATE`)
    and never deleted but with the account, by both the sweep and the
    migration's trigger (invariant 12). Rolling back the migration that creates
    it fails once it holds a row. It is written only by
    `POST /conversations/:id/events` and by home's own `heard`, a podcast's
    measured length, which `conversation_renders` appends through the same
    replay (PDG2 d2); and it is read only by `GET /conversations` (the
    subject's own list, newest first, at most 50), `GET /conversations/:id`
    and `GET /conversations/:id/previews`, each a session's for its own subject
    (a paired phone's or a browser's). A conversation's previews are its
    subject's too: their clips are files under
    `renders/conversation/<subject>/<id>/`, read only by
    `GET /conversations/:id/previews` and
    `GET /conversations/:id/previews/:preview/:variant/video`, each for the
    caller's own subject, so another subject's are a `404`; and by
    `conversation_renders`, which writes each version home gives the render
    worker to `${STORAGE}/conversation-renders/` (the record, its voice, and
    the owner's takes it plays) and keeps a `conversation_render` row per
    step (no words: the conversation, version, stage, episode key, feed and
    voice), which leaves with the account as the record does; and by the
    feeds (`feeds::conversation`, #1343), which list and serve a green-lit
    version's video to its subject only, in its topic's feed, and keep its
    YouTube link (`conversation_render_link`) and its let go's receipts
    (`conversation_render_deletion`), each leaving with the account. An event is kept
    only after the kept log and it replay through `conversation_repo::step`,
    and an offer only once home holds its clips (docs/conversations.md).
    Nothing of a record reaches a log line: each handler records only
    `otel.kind` (invariant 6).
    *Enforced by* `conversation_repo`'s
    `each_event_is_kept_at_the_logs_end_and_the_record_reads_back_as_sent`,
    `a_refused_event_changes_nothing`, `each_subject_keeps_its_own_log`,
    `the_table_is_append_only_gapless_and_leaves_with_the_account` and
    `the_migration_round_trips_and_refuses_to_drop_a_record`;
    `handlers::conversations`'
    `every_route_needs_a_session_and_an_id_that_is_none_is_not_found`,
    `a_refused_event_answers_why_and_writes_nothing` and
    `an_offer_is_kept_only_once_its_clips_are_on_home_and_a_pick_names_it`; and
    `conversations`' `another_subjects_clips_are_none_of_the_callers`.
    *Not enforced:* that nothing else writes or reads the table, which
    `git grep -n conversation_event -- '*.rs'` shows today; and that a take
    a record names is one home holds, which is not checked.

41. **A hunch no phrase did is the owner's own words: kept once, in the
    answer that misses, subject-scoped, never logged, and only with its
    account does it go.** `phrase_hunch` keeps each hunch the owner asked
    KPLAY's shop that home's meaning index matched to no Korean phrase
    (paulgsc/server#1261, KP4; docs/phrases.md): the phone's name for the
    hunch, the owner's words as typed or as home heard them (at most 200
    characters, trimmed), and when it was asked (`asked_at`): when home
    answered the phone's lookup, or, kept from a hearing, when the phone
    recorded the take, however long the hearing waited. Nothing else: no vector, no
    score, no take. A spoken hunch's take is a voice note of kind `hunch`
    (invariant 23) whose `ref` is the same name, heard in English and never
    told a phrase, and nothing here points at it. It is written only by
    `korean_repo::hunch::keep`, once per hunch however often it is called,
    from two places, each for its own subject: `POST /phrases/lookup`, a
    paired phone's, in the request that answers `kept` and before it
    answers; and the transcriber's pass (`transcribe::pass`), which looks up
    the words it heard in a `hunch` note in the transaction that keeps the
    hearing, under the deletion hold (invariant 9), so a hunch whose phone
    left before its words came back is kept too, and kept as unmatched
    when home has no shelf's index to look it up by. A hit writes nothing
    either way, and the second to come of the two changes nothing. The asked words are embedded on that request's path and
    their vector kept nowhere. A row is never updated (a trigger aborts an
    `UPDATE`) and never deleted but with the account, by both the sweep and
    the migration's trigger (invariant 12); rolling back the migration that
    creates it fails once it holds a row. Nothing of a hunch reaches a log
    line: the handler records only `otel.kind` (invariant 6). Nothing reads
    it yet: the routine that writes phrases from the hunches (KP5) is
    paulgsc/some-ui#2853's next step, and it must keep this invariant when it
    does.
    *Enforced by* `korean_repo::hunch`'s
    `a_hunch_is_kept_once_however_often_it_is_sent`, `each_subject_keeps_its_own`,
    `the_table_is_append_only_bounded_and_leaves_with_the_account` and
    `the_migration_round_trips_and_refuses_to_drop_a_hunch`; and
    `handlers::phrases`' `a_hunch_an_intent_says_is_a_hit_and_keeps_nothing`,
    `a_miss_is_kept_in_the_answer_once_however_often_it_is_sent`,
    `a_lookup_out_of_shape_is_refused_by_what_is_wrong_and_keeps_nothing`,
    `only_a_paired_phone_looks_up` and
    `with_the_meaning_index_off_home_answers_unavailable_and_keeps_nothing`;
    and `transcribe::pass`' `a_heard_hunch_that_no_phrase_does_is_kept_by_home_itself`
    `the_phones_lookup_and_homes_keep_a_hunch_once_in_either_order` and
    `without_the_shelfs_index_a_heard_hunch_is_kept_as_unmatched`.
    *Not enforced:* that nothing else writes or reads the table, which
    `git grep -n phrase_hunch -- '*.rs'` shows today.

42. **Clock's records are append-only, one per id, kept exactly as sent, and
    read back only by their owner.** `clock_record` keeps each record the
    owner's phone kept for Clock (paulgsc/some-ui#3705, CLK2;
    `apps/www/src/lib/clock/record.ts`): what the owner said they were doing
    and when (a check-in, with its note in their words), a skipped practice
    and why, a shift as corrected or a day off, an appointment or errand with
    its note, a guess a correction dropped, each version of a day's plan, and
    each tune the owner accepted or declined (paulgsc/some-ui#3714, CLK11:
    which predictor's parameter moved, from and to which whole number, the
    bias and weeks that proposed it; no free text), and each mode the owner
    set on the phone's dial (paulgsc/some-ui#3845: the dial's path, a word
    home does not read the parts of, from and until which minute, and how
    it was set; no free text), and each step of a routine the owner marked
    done with no time of its own, or skipped (paulgsc/some-ui#3845: the
    step's path, the minute its routine run started, the mark, and why as a
    word; no free text), and each answer the owner gave to a change Clock
    learned and proposed (paulgsc/some-ui#3845: whether it was a context
    made its own case or a standing nudge on the dial, the mode's path and
    the context as words, the minutes and counts that made the case, the
    decision and the policy version; no free text), and each reading of the
    next alarm the phone's clock will ring, that none is set, or that the
    owner turned the reading off (paulgsc/some-ui#3703: when the owner plans
    to wake, as the minute it rings, with when and by which phone it was
    read: a random id the phone's install made, never the device's name, and
    never an identity, since home does not read it to decide who is calling
    (invariant 4); no free text, and a body holding any other field is
    refused, not kept), and each stretch of phone use the phone read
    (paulgsc/some-ui#3703: from and until which minute, a day at most, which
    apps were in front, by the name the phone shows, for how many whole
    minutes, and by which phone, as an alarm names it; never a package id or
    anything done in an app, and a body holding any other field is refused,
    not kept), and each offer Clock made of a practice (paulgsc/some-ui#3950,
    C2350; ridden on the owner's answer to ask #3951, call C2390: which
    practice as a word, the window it fits as two instants, and why, one of
    `planned-hour` or `reported-stop`; the record takes its own id, the
    phone's `crypto.randomUUID()` (paulgsc/some-ui#3957, C2394), and that id
    is what an `entered` engagement event's `offer` names (invariant 34), so
    it is held to that event's id rule too; no free text, and a body holding
    any other field is refused, not kept), and each version of the owner's
    tree of modes, as they saved it in the phone's Settings
    (paulgsc/some-ui#3965, C2398: places, the modes under them and the tasks
    under those, each with an id, the name the owner gave it, a glyph and a
    hue as words, a task's kind and practice as words, whether it is a
    routine or hidden, and which old paths read as which task; the names
    are the owner's own words, at most 64 UTF-16 units each, and so may be a
    node's id, which the phone can make from the name the owner typed, and
    so may the paths in `was`, which are made of ids; a node holding
    any other field is refused, not kept; home holds the tree's structure, no
    two paths the same and each path a word, and which glyphs, hues and
    kinds it may use stay the phone's). Each is the whole record as
    canonical JSON, exactly as sent, with the day
    it is about and when it reached home. Home is the owner's own store
    (paulgsc/some-ui#2174, decision D1), so it is the record. A record is
    never updated (a trigger aborts an `UPDATE`) or replaced (a different
    record under a held id is a `409`); a correction is a new record. It is
    deleted only with the account, by both the sweep and the migration's
    trigger (invariant 12), and rolling back the migration that creates it
    fails once it holds a row, as rolling back the one that adds `tune`
    fails once it holds a tune and the one that adds `mode` once it holds a
    mode, and the one that drops the `kind` CHECK
    (`20261212000100_hold_clock_record_kinds_in_the_type`, #1451) once it
    holds a kind that CHECK does not name. Since then the kinds are held by
    the type, `clock_repo::Kind`, which `parse` reads before any SQL, and no
    CHECK lists them (docs/schema.md, invariant 2). It is written only by `PUT
    /clock/records/:id` and read only by `GET /clock/records`, each for the
    subject's own records, and only from a paired phone (Clock is the APK's;
    a browser's session is `403`); it is filed for no mailbox, and nothing
    else reads it. Home holds each record to the shape the phone's own rule
    (`isClockRecord`) gives its kind, and a tree of modes to the structure
    C2398's schema gives it, which the phone's rule takes up with the kind
    (paulgsc/some-ui#3965); an alarm's, a usage stretch's or an
    offer's body to exactly its own fields, and a tree of modes' body and
    nodes to exactly theirs, as the phone's rules for them hold it
    (paulgsc/some-ui#3923); the vocabularies inside stay the phone's (C1753).
    The notes and labels are the owner's own words, so none reaches a log
    line: the handlers record only `otel.kind` (invariant 6).
    *Enforced by* `clock_repo`'s `a_record_is_stored_once_and_never_replaced`
    (an `UPDATE` is refused),
    `every_kind_the_phone_keeps_is_taken_and_kept_as_sent`,
    `a_record_the_phone_would_refuse_to_read_back_is_refused_by_field`,
    `a_body_the_phone_would_refuse_to_read_back_is_refused`,
    `the_migration_round_trips_and_refuses_to_drop_a_record`,
    `the_record_leaves_with_the_account`, `a_tune_is_taken_and_kept_as_sent`,
    `a_tune_the_phone_would_refuse_is_refused`,
    `a_tune_is_stored_once_and_never_replaced`,
    `the_rebuild_keeps_every_row_and_both_triggers`,
    `down_without_a_tune_keeps_every_row`, `a_mode_is_taken_and_kept_as_sent`,
    `a_mode_the_phone_would_refuse_is_refused`,
    `a_mode_is_stored_once_and_read_back_by_day`,
    `the_mode_rebuild_keeps_every_row_and_both_triggers`,
    `down_without_a_mode_keeps_every_row`,
    `an_unknown_kind_is_refused_by_the_type_before_any_sql`,
    `the_last_rebuild_keeps_every_row_and_both_triggers`,
    `down_of_the_last_rebuild_refuses_a_kind_its_check_does_not_name`,
    `a_step_is_taken_and_kept_as_sent`,
    `a_step_the_phone_would_refuse_is_refused`,
    `a_step_is_stored_once_and_read_back_by_day`,
    `down_of_the_last_rebuild_refuses_a_held_step`,
    `an_answer_is_taken_and_kept_as_sent`,
    `an_answer_the_phone_would_refuse_is_refused`,
    `a_split_or_reminder_the_phone_would_refuse_is_refused`,
    `an_answer_is_stored_once_and_read_back_by_day`,
    `down_of_the_last_rebuild_refuses_a_held_answer`,
    `an_alarm_is_taken_and_kept_as_sent`,
    `an_alarm_the_phone_would_refuse_is_refused`,
    `an_alarm_is_stored_once_and_read_back_by_day`,
    `down_of_the_last_rebuild_refuses_a_held_alarm`,
    `a_usage_stretch_is_taken_and_kept_as_sent`,
    `a_usage_stretch_the_phone_would_refuse_is_refused`,
    `a_usage_stretch_is_stored_once_and_read_back_by_day`,
    `down_of_the_last_rebuild_refuses_a_held_usage_stretch`,
    `an_offer_is_taken_and_kept_as_sent`,
    `an_offer_the_phone_would_refuse_is_refused`,
    `an_offer_is_stored_once_and_read_back_by_day`,
    `down_of_the_last_rebuild_refuses_a_held_offer`,
    `a_tree_of_modes_is_taken_and_kept_as_sent`,
    `a_tree_of_modes_the_phone_would_refuse_is_refused`,
    `a_tree_of_modes_is_stored_once_and_read_back_by_day` and
    `down_of_the_last_rebuild_refuses_a_held_tree_of_modes`;
    `file_host`'s `clock_record_has_one_production_writer_which_holds_its_kinds`
    (no production `INSERT` or `REPLACE` literal into the table but
    `put_record`'s); and `handlers::clock`'s
    `a_record_is_kept_once_echoed_as_sent_and_read_back_by_day`,
    `an_alarm_is_kept_with_or_without_next_and_read_back_by_day`,
    `a_usage_stretch_is_kept_once_and_read_back_by_day`,
    `an_offer_is_kept_once_and_read_back_by_day`,
    `a_tree_of_modes_is_kept_once_and_read_back_by_day` and
    `each_subject_reads_and_writes_only_its_own`.
    *Not enforced:* that nothing else reads the table, or writes it through
    SQL built at run time, which `git grep -n clock_record -- '*.rs'` shows
    today; that an alarm's or a usage stretch's `phone` is a random id and
    never the device's name, which only the phone keeps (home checks it is a
    word, not what it says); that a usage stretch's app names are the names
    the phone shows, never a package id, which only the phone keeps (home
    checks each is a word); and that nothing at home keys on `phone`, which
    no test or script checks: `git grep -nE '\$\.phone|it\.phone' --
    '*.rs' '*.sql'` shows today only `usage_is` and `body_is` checking that
    each is a word.

43. **What the phone notes around a study session is append-only, bounded,
    read no further than whose session it is, and goes nowhere but home.**
    `session_note` keeps three kinds the phone alone held
    (paulgsc/some-ui#4281; `session_note_repo::Kind`, a closed list): `stop`,
    each time a session was stopped, with when and how, the reason picked and
    how it ended; `paths`, how a finished session was opened, glanced at and
    picked up again; and `answers`, the owner's answers at a session's end. None
    holds words the owner typed or said: they are ids, times, counts and
    choices from a fixed few. They are personal all the same, since they say
    why a session was cut short and how the owner felt about it. So:
    - **To home only.** No note is filed with the Jobs mailbox, handed to a
      routine, or answered to anyone but its own subject's paired phone (a
      browser's session is a `403`). The owner, 2026-12-25, asked whether
      home may keep the answers to the three quick questions after a session,
      never going on from there: "yes to both" (paulgsc/some-ui#4425, and
      #4424 beside it). A change that would read one for anything else is
      raised first, as this file's other invariants are.
    - **Kept as sent.** A write is a revision and every earlier one stays: no
      row is updated (a trigger aborts an `UPDATE`), there is no route or code
      that removes one, and nothing is deleted but with the account, by both
      the sweep and the migration's trigger (invariant 12). A revision is the
      subject, the kind, the phone's key (its id for the session, and for a
      stop when it stopped), its number, the body byte for byte (the
      whitespace around it trimmed) with its SHA-256, and when it was written.
      Rolling back the migration that creates it fails once it holds a row.
    - **Read no further than its session.** Home checks that a body is a JSON
      object, that its `sessionId` is the key's, and that a `sessionCreatedAt`
      it carries is a time (the phone's other half of matching a session home
      knows by another id). What the rest says is the phone's to judge.
      That includes `homeSessionIds`, the ids home gave this phone's copies of
      the session, which nothing at home reads yet.
    - **Bounded** (#1668). A body is at most
      `session_note_repo::BODY_CEILING` (64 KiB) and a note at most
      `MAX_REVISIONS` (200). Past that a changed note is a `409` and nothing
      kept goes. The number of notes grows with the sessions the owner
      studies, a few rows each; past 64 MiB of them the owner is told
      (`storage::CEILINGS`) and nothing goes.
    - **What home does not take stays on the phone, and is said.** When home
      answers `409` or `422`, the phone (paulgsc/some-ui#4398, the first to
      send any) keeps its own copy, stops sending that body, and sends
      again only if the note changes, or once home runs another version
      (its contract epoch). A note at its last revision answers `409` again,
      which costs one request for each change. It is said in Settings, where
      the phone shows what home hasn't taken. No answer, a `401`, a `429` and
      a `5xx` are tried again on the next run.
    - **A body home holds is answered again.** The same body as the newest
      revision is a `200` with that revision, `unchanged`, however many
      revisions the note has. So a phone about to let an old note go can send
      it once more and drop it on that answer alone, should home have been
      restored from an older copy.
    - **A cursor is of this database.** Should home's be restored from a
      backup, the numbers go back with it, and a phone that reads on from a
      later one misses what is written until they pass it. So a phone is to
      read from the start once each time the app starts, and go on from there
      (paulgsc/some-ui#4050, HS5; none reads them back yet).

    *Enforced by* `session_note_repo`'s
    `the_table_holds_exactly_its_described_columns`,
    `every_change_is_a_new_revision_and_every_old_one_stays`,
    `a_note_is_kept_as_sent_and_a_refused_one_names_its_fields`,
    `a_full_note_refuses_a_change_and_keeps_what_stands`,
    `a_read_goes_on_from_its_cursor_and_lists_only_the_latest`,
    `the_migration_round_trips_and_refuses_to_drop_a_record` and
    `the_record_leaves_with_the_account`; and `handlers::session_notes`'
    `only_a_paired_phone_reads_or_writes_a_note` (which also counts the
    routes: a third would fail it),
    `a_paired_phone_keeps_its_notes_and_reads_what_changed_since`,
    `a_refused_note_names_its_fields_and_a_full_one_is_a_conflict` and
    `no_other_code_reads_or_hands_on_a_note` (no Rust file but the crate names
    the table or the crate more often than that test lists: the two handlers,
    their routes, and the lists of modules and tables; no migration names it
    but the one that made it; and no view or trigger but its own two, each the
    one statement it is).
    *Not enforced:* what that test can't see, which is what those two handlers
    and the crate do with a note in hand, a query whose table name is built
    from pieces, the crate under another name in a `Cargo.toml`, a file in a
    folder named `tests`, `benches` or `examples`, and whoever reads the whole
    database: the backup and the second copy, both on home's own disks; that a note holds no typed words, what
    the phone does with a refusal, and that it reads from the start each time
    it starts, which are the phone's to keep (nothing in an answer says that a
    restore happened).

44. **What a phone tells of itself is its build, counts by names home lists
    and a day for each kind that waits, written over, with the day it last
    changed and the last day the app was opened there and tried to send.**
    `phone_running` holds one row per paired phone (paulgsc/some-ui#4345; the
    owner, 2026-12-24: "yes, home can keep each phone's version and share the
    counts"), written by that phone's `PUT /phone/running`: the commit the app
    was built from and that commit's own time (the public commit's, and
    nothing of when the app was used); how many records of each kind wait
    to be sent or were refused, and which kinds it could not count; how full
    the app's own store is, and what it couldn't keep; which
    permissions are off; and how many failures the app has counted since it
    began counting, by kind (a plugin's or a store's as much as a request's).
    Since 2026-12-30 it holds two dates more (paulgsc/some-ui#4582). Asked
    whether home may keep, "for each phone: the last day you opened the app
    there, and, for each kind of thing still waiting, the day the oldest one
    began to wait? Days only, never a time, and only the latest, so no
    history", the owner said: "yes, home can keep those two dates". Both are of
    the last time the phone told what was left on it once it had tried to
    send: `oldest`, a UTC day the phone gives for each kind that was, where a
    time refuses the report; and `opened_on`, home's own UTC day of that
    telling, which a phone makes only with the app in front. One that hasn't
    tried yet, opened a moment ago, moves neither. They are for telling the
    owner of a phone that is stuck (`PhoneStuck`): what was left had waited two
    days or more. The day is the last home heard of, so an opening away from
    home isn't known until the phone next tells.
    Every name is one of a closed list in `handlers::phone`. One home doesn't
    know (a phone newer than home) is left out and counted, never kept, and
    any other field, at any depth, refuses the report. So it holds no word,
    id or title of a record, no error's text, no device model, and never
    the time the phone told it, only the day of the last telling that said what
    was left (`opened_on`) and of the last that changed the rest (`changed_on`).
    It is no timeline: the report before is not kept, neither day before it
    is, and it is its own table so that invariant 10 stands. Prometheus keeps
    what it reads for weeks, so it is given only how many phones are stuck, and
    of how many kinds, over all phones, home refused something still there
    (`PhoneRefused`), each with those used in the last week apart from the
    rest, and no day, kind or phone (`metrics::phone`). Nor is it an identity (invariant 4):
    which phone it is about is read off the token, and nothing in it is
    believed for anything but showing it and telling the owner of a phone that
    is stuck. The owner reads it in
    `GET /auth/phones`, a browser's passkey session only; the mailbox is told
    each phone's build and the counts of recordings, and nothing more, neither
    date among it (invariant 19). The row leaves with the pairing, however that
    ends, and with the account, each by a trigger. The mailbox keeps the last note it took until
    home puts another. Once a pairing ends the next is without it, unless no
    phone left has told and home restarts first: then the last stands until a
    phone tells. Once the owner's account is gone the last can stand for good,
    since home takes none back. The handler logs nothing of it (invariant 6).
    *Enforced by* `file_host::privacy`'s
    `the_auth_tables_hold_exactly_their_listed_columns` (a new column fails it
    until someone says what it tells the server); `handlers::phone`'s
    `a_report_that_holds_anything_else_is_refused`,
    `a_name_home_does_not_list_is_left_out_and_counted`,
    `a_phones_report_is_kept_beside_its_pairing_and_written_over` and
    `only_a_paired_phone_tells`; and `auth_repo`'s
    `what_a_phone_tells_is_written_over_and_leaves_with_its_pairing` and
    `a_phone_is_stuck_only_by_what_was_left_after_a_try` and
    `what_home_refused_is_counted_for_each_phone_and_kind`; and
    `mailbox::pass`'s
    `the_phones_index_holds_builds_and_counts_alone_and_is_put_when_they_move`.
    *Not enforced:* that `builtAt` is the commit's time and not the phone's
    clock, which only the phone's build keeps (home checks its form); that a
    name added to those lists stays a name from the app's code, which review
    keeps; and that nothing else reads or writes the
    table, which `git grep -n phone_running -- '*.rs'` shows today.

45. **A deleted study session leaves a receipt that says which and when, and
    no more.** `session_deletion` (paulgsc/server#1717)
    keeps one for each session its owner deleted: its id, its subject and the
    millisecond home deleted it. It never holds its name, activities, scenes or
    time studied. The session's row goes, with its name, its activities as
    planned and its scenes; how each block of it went stays in
    `activity_outcome` under the session's id, as it did before there were
    receipts (which activity, from when until when, the outcome:
    docs/schema.md, invariant 6), and what the phone noted around it stays in
    `session_note` (invariant 43). It is new that home keeps that a
    session was deleted, and when: that and nothing of the session's content
    (the owner, 2026-12-25, paulgsc/some-ui#4424: "yes, agree with this").
    Without it a session deleted looks the same as one lost, and the second
    copy of the database (docs/database-copy.md) could not keep an older copy
    back for the one without doing so for the other. It is written only by
    `session_repo`'s two deletes, in the transaction that deletes the session,
    append-only (its trigger aborts an `UPDATE`), read by nothing home serves,
    never logged, and gone only with the account. Sessions deleted before it have none, and an account's
    deletion takes sessions and receipts alike. *Enforced by* `session_repo`'s
    `every_delete_leaves_a_receipt_and_only_for_what_went` and
    `a_session_whose_receipt_cannot_be_written_stays`, and `lifecycle.rs`'s
    `a_session_has_one_production_delete_which_leaves_its_receipt`.

46. **The number a phone gives a write is a count, held in memory, never
    logged and never stored.** A paired phone may number its writes in the
    order it sends them (`X-Write-Order`, paulgsc/some-ui#4431), so that one
    that arrives late does not replace a newer one. Home keeps the highest per
    phone and route module in `write_order`, and nowhere else. It can
    say how much that phone has written and how often its app was opened (the
    app starts each opening's numbers higher), and holds no time and no
    content. The phone is its session, by the digest of its token, and has no
    entry until that session is found live, where the subject is decided
    (invariants 4 and 5): nothing it says of itself
    picks which number it is held to, and a browser's number is not read. A
    `late_write` refusal tells that phone its own highest and nobody else's;
    the refusal's log line leaves it out, and so does the `Debug` of the
    subject that carries the phone's turn. An entry of a session that ended is
    matched by no request again and goes when room is needed or home restarts.
    *Enforced by* `write_order`'s `a_number_is_a_paired_phones_and_a_whole_number`,
    `the_number_is_in_no_debug` and `it_holds_so_many_and_never_lets_one_in_use_go`.
    *Not enforced:* that nothing else reads the header, which
    `git grep -n -i -e x-write-order -e write_order::HEADER -- '*.rs'` shows
    today: `write_order` itself, the five modules' CORS lists, and the comment on
    `routes::table::Module::numbered`.

47. **No number home shows says how many of the owner's job replies were
    rejections, or lets it be worked out** (the owner's C1896;
    paulgsc/some-ui#4553). The Jobs mail check's records say what each did in
    messages. A check may read a handful, and when each is a rejection, any
    count of messages found, reached, needing nothing done or trashed is their
    number. So **no count leaves the records**, alone, as a sum or as a rate:
    home publishes from them, as `metrics::mail_run`'s gauges alone, what became
    of the newest check, when the last that finished began, the day since when a
    message has gone unread, whether the trash has failed for two days, and a
    yes or a no for each thing a check can leave behind; and `routine_watch`
    publishes when the newest began. When one ended is not published, since a
    check that reads more takes longer; that one is running shows roughly how
    long. Nor may a series, a log line or an instant stand for one message or
    one trash, since those can be counted. A rejection, a board's promotion and
    a receipt are one class in the records, `nothing-to-do`, told apart in no
    record, gauge, label or log line, and `mail_watch` reads a record with a key
    beyond those as one it can't read. The owner's own phone may ask for the
    outcomes themselves (`GET /jobs`, whose app shows a rejection only on
    asking): this is about what is shown unasked. The records are served to no
    one. The list of messages a check settled (`run-mailseen-<stamp>.json`: the
    provider's ids, and what each was, a rejection as `nothing-to-do`) is kept
    and archived like every file of its folder and read by nothing at home. It
    rings as every file of `run` does, one for each 25 messages, which hints at
    how much mail came. It is not counted among the files kept, and neither is
    reading it or putting it back, since its size goes up with each message
    (`mailbox_kit::Request::tells_of_mail`). *Enforced by* `mail_watch`'s
    `the_gauges_are_whole_and_count_no_message` (every gauge and label there is,
    the same for one message as for twenty) and
    `a_record_that_does_not_add_up_shows_nothing`, and `mailbox_repo`'s
    `a_routines_runs_are_its_own_and_no_unknown_ones` and
    `what_a_mail_check_leaves_beside_its_record_is_no_run`. *Not enforced:* that
    no later figure undoes it, which a diff shows: one that counts messages,
    `outcome` files or events, or trash, in a metric, a dashboard, an alert, a
    log line or a route's answer, or a new reader of `Routine::Mail` or
    `MailBeside::Seen`. `git grep -n -e Routine::Mail -e MailBeside -e mail_run_
    -e mailseen` shows today `mail_watch`, `metrics::mail_run`, `mailbox`,
    `mailbox::pass`'s check of a run's name, `mailbox_repo`, the MAILBOX
    dashboard's mail check row and `home.yml`'s mail rules. The mailbox's own
    figures count no `outcome` file, ring or pass
    (`one_reply_read_in_mail_or_many_leave_the_same_counts_and_lines` in
    `mailbox::pass`); one home can't read or record is counted as a failure.

48. **What home keeps of a reading is that it was read, or that its page is
    saved, never the reading or what was thought of it.** Home's web app lists
    what there is to read at the computer (paulgsc/some-ui#4684, #4692).
    `reading_mark` keeps a row each time the owner marks one read or saved, or
    takes that back: the reading's name, which mark, whether it stands, and when
    home took it. That a page is saved is what the owner said: home looks at no
    computer. A name is at most 64 lowercase letters, digits and dashes
    (`reading_mark_repo::is_name`), and home doesn't check that such a reading
    exists. A row is never rewritten and goes only with the account; undoing a
    mark is another row. `GET /readings` answers the names each mark stands on,
    to a session of the subject's own; a paired desk's key opens neither route
    (it is no session: "Pairing the desk"). No line of the log names a reading.
    *Enforced by* `reading_mark_repo`'s
    `the_table_holds_exactly_its_described_columns`,
    `a_name_is_short_lowercase_and_plain`,
    `a_mark_and_its_undo_are_each_a_row_and_the_newest_counts`,
    `read_and_saved_stand_apart_and_an_older_row_is_a_read` and
    `a_mark_is_never_rewritten_and_goes_only_with_its_account`, and
    `handlers::readings`'s `only_a_session_of_their_own_reads_or_marks`. That
    `handlers::readings` stays the table's one writer, and that its spans skip
    their arguments, are review's.

## What is still exposed

- **Push endpoints.** A `push_subscriptions.endpoint` is a URL that is stable
  per browser, and the push service that issued it (Google, Mozilla, Apple) can
  tie it to a browser install. Payloads are encrypted end to end (RFC 8291), but
  the push service sees delivery timing.
- **FCM tokens and the arrival notice.** A `jobs_notice_device.token` names
  one install of the app to Google, which issued it. Unlike a web push, an FCM
  notice is not end-to-end encrypted: Google sees its fixed text ("This
  morning's picks are at home", "This morning's run couldn't finish", "A
  reply waits on you"), the Firebase project and service account it came
  from, and when, so it learns when the owner's morning run finished, day by
  day, and, for a phone that asked for replies, about when a reply that waits
  on the owner reached home: not from whom, nor how many (invariant 24).
- **`tabs`.** Browser-extension page captures: URL, title and extracted content,
  keyed by URL hash with no subject column. The content itself can identify
  whoever captured it. It is classified as not subject-scoped, which is accurate,
  but that does not make it harmless. See "Unauthenticated surfaces" below:
  nothing gates it, and nothing deletes it when an account is deleted.
- **The code-delivery trust gap.** The server ships the client's JavaScript, so
  a dishonest deployment could ship code that reads anything JavaScript can
  reach. A passkey's private key stays in the authenticator even then. Keys kept
  in IndexedDB, and WebAuthn PRF outputs, do not.
- **Paired phones' names and days.** A phone's `label` is whatever the owner
  typed for it, stored verbatim within its bounds, so it can name a person or
  a place ("Ana's tablet"); its `paired_on` says on which day it joined. The
  owner sees both in `GET /auth/phones`. Signing the phone out, signing out
  everywhere or deleting the account removes them; an expired phone's row,
  and them with it, goes at the next sign-in or pairing.
- **The learner shelf's contents and times.** A kept body is whatever the
  learner's own model wrote from a prompt that included their recent survey
  digest, so its text can say something about them; the server stores it
  verbatim and never reads it. Each item's `saved_at` says when the learner
  last kept those bytes, to the millisecond, which is a partial timeline of
  use: the price of listing the shelf in the order it was filled. Deleting an
  item or the account removes both.
- **The aph record and its times.** The entries are personal figures, with
  the owner's own labels and notes, and every revision is kept with when it
  was written, to the millisecond: when the phone sent each change, which,
  because the phone sends as soon as it can reach home, is close to when it
  was logged. That timeline is what the record is for. Deleting the account
  removes it; nothing else does.
- **The Jobs record and its times.** The events say which jobs the owner
  looked at, passed on and applied to, why, how applying went and what came
  of it, in the owner's own words, each with when the phone recorded it and
  when it reached home. Companies and job titles are in it, by design, and
  for a posting found by hand, where it is and when it went up as its page
  shows. Voice
  notes are not: an event names them by id, and their audio is the next
  item's. Deleting the account removes it; nothing else does.
- **What is noted around a study session, and its times.** The stops say when
  the owner broke off a session, for how long and which reason they picked
  (a break, a person, a call); the answers say how hard it was and how they
  felt about it; and together, to the millisecond, they are a timeline of
  study and interruption (invariant 43). Deleting the account removes them;
  nothing else does.
- **Clock's phone ids.** Each alarm reading and usage stretch names the
  phone that read it by a random id its install made, so the records of one
  install share it, and stay linked once kept; a reinstall makes a new id
  for what it reads after. The phone makes the id to name no device and to
  open nothing; home checks only that it is a word (invariant 42). Deleting
  the account removes it with the records.
- **Clock's app use.** A usage record names the apps the owner had in
  front, as the phone shows them, with whole minutes and when: an app's name
  alone can say something about a person (a dating, health or banking app),
  and the stretches together are a timeline of phone use. That timeline is
  what the record is for (paulgsc/some-ui#3703). Deleting the account removes
  it; nothing else does.
- **Voice notes.** The audio of each note the phone sends home, kept for
  good, with what it was said for (a study session's reflection, a Jobs pick
  or scout, a drama's next scene, a game being watched, a Studio take of a
  video's shot) and when it was recorded. A game bite also keeps which game, what it was said about, what
  the screen showed (the live score strip and a context line), whether the
  owner was watching, and when they started saying it; one said before the
  phone knew the game keeps the day instead, and may keep the phone's UTC
  offset then, which says roughly where in the world it was. A voice
  identifies its speaker, and what the owner says in a note is theirs: their
  study, the jobs they weigh, what they want next. What home heard in each
  (its transcript, every attempt, every model) is kept beside it for good
  too, and says the same things in text. Deleting the account removes both;
  nothing else does.
- **The Jobs mailbox, at Cloudflare.** The daily digests (job postings
  picked for the owner, with companies and titles), and the reflections
  routine's word sets and dramas (Korean practice written for the owner: a
  word set is named for the study session it answers and quotes a few words
  of the owner's note in its `from`; a drama is named for the time of its
  prompt), and a record of each of that routine's runs (when it ran, how many
  reflections and prompts it found unanswered, the names and titles of what
  it added, and what it could not do, in a sentence), and which of those
  lessons the phone opened (their names, and when home filed them), and each
  written reflection home keeps (the owner's typed line about a study
  session, the session's id and when it was written: the reflections
  routine's minimum, paulgsc/some-ui#2174 decision D2, invariant 29), and
  each drama prompt home keeps (the next scene's prompt as the owner asked
  for it: the scene they asked for, the last drama's review in their words,
  and their scene notes named by id; the same decision, invariant 31), and
  the build-journal session's lists of the Studio takes Drive holds (the
  SHA-256 of each recording, and when it looked; paulgsc/some-ui#2401: which
  say how many takes Drive held and when, and let anyone holding one of the
  recordings tell that it was among them), live in
  a Cloudflare D1
  database before home reads them, and stay there until home archives them
  (invariant 21): then their bytes are home's alone, and the mailbox keeps
  each one's name, size, hash and dates. Cloudflare holds them at rest and
  sees the access pattern: a connection to the bell held open from the home
  connection's address, a ring on it with a folder's name each time the
  routine puts to a folder home reads, home's requests from that address
  after each ring and each file home files, a catch-up after a (re)connect
  no sooner than 15 minutes after the last pass, and as the
  backstop at least hourly while the bell is held and every 15 minutes while
  it isn't, and the routine putting a file
  each morning. Home's own copy
  (`mailbox_item`, invariant 19) says when home read each one. Deleting the
  account removes home's copy and its archive; the mailbox's live files and
  archived rows are the owner's to delete.
- **The LeetType session log and its times.** The events say which session
  files the owner played, how each round went and how long each pick took,
  which rounds they struggled with and returned to, which readings they
  opened, saved or read, how each spoken answer went (how long it ran and
  whether it was strong, never what was said), and for which rounds a take's
  rubric was shown (by name, never what it says), each with when the phone
  recorded it, to the millisecond, and when it reached home. That timeline is
  what the record is for: it is how the owner's growth reads back. Deleting
  the account removes it; nothing else does.
- **Studio's ideas and their times.** Each idea's title, topic, format and
  keywords, every revision of them, the words the owner typed when voice
  failed, which takes answer which question, whether they are still
  furnishing it and whether they set it aside, and when the idea was begun
  and each revision sent, to the millisecond (invariant 32). Deleting the
  account removes them; nothing else does.
- **Studio's log and its times.** The events say when the owner sat down to
  work on a video, which screens they had open and for how long, and when
  they put the phone down, each to the millisecond; the friction reports say
  how each sitting went, on which shot, and why, in a cause the owner may
  have typed. Deleting the account removes both; nothing else does.
- **Rust Rounds' programs and runs.** A round goes with its account
  (invariant 28), but the programs it held (`rust_round_source`), how each
  one's recording ended (`rust_round_run`) and each time the runner was
  lost holding one (`rust_round_drop`) stay, with their times: they are a
  tutor's code and its output, kept by their bytes for every round that
  holds them, and name no one. A program can still say what a tutor thought
  the owner should work on, and its `queued_at` when the first round
  holding it arrived ("What stays of Rust Rounds", above); nothing links it
  to a subject once the rounds that held it are gone.
- **Session expiry moves when the app is used.** A session renewed at
  `GET /auth/session` gets a new expiry of now plus 30 days, so the stored
  expiry says, to the day, when this browser last opened the app past its
  session's halfway point. Nothing older is kept.
- **A paired phone holds a session token.** Whoever has the phone's app data
  and the key protecting it can read and write the account's study data
  (sessions, the shelf, the aph and Jobs records, the LeetType session log,
  the reporting routes), and sign it out everywhere,
  until the session expires, the phone unpairs, or the account signs out
  everywhere. It cannot add a passkey, pair another phone, delete the
  account or act as an operator. The token
  travels in a request header, which nothing in `file_host` logs (invariant
  6), but which a proxy in front of it could if configured to.
- **Passkey sync providers.** A synced passkey lives in the person's Apple,
  Google or password-manager account. That provider knows the person holds a
  passkey for this site, which is the provider's knowledge, not this server's.
- **The first account is whoever gets there.** Until the box has an account,
  anyone who can reach it can make one and be its owner; after that, sign-up
  is closed (`signup_closed`). With `AUTH_OPEN_SIGNUP` on, an open server can
  be filled with empty accounts up to the daily cap. They hold nothing and
  single nobody out.
- **Request URIs, outside the span.** `file_host`'s own HTTP span records a route
  template and no URI (invariant 13), but a query string is still part of the URI
  that every proxy in front of it sees, so identifying data must never travel in
  one.
- **Network addresses, outside this process.** `file_host` writes no address to
  a log line (invariant 2), but whatever fronts it sees every request's address
  and, unless it is told otherwise, logs it: nginx in the `some-ui` image, Caddy,
  the host. The `some-ui` nginx configuration turns its access log off and stops
  forwarding address headers to `file_host`; its error log still carries the
  client address and request line when an upstream fails. Docker keeps a
  container's output (`json-file`, until its size cap) wherever its log driver is
  pointed, and nothing in this repository controls backups, a log shipper or a
  collector.
- **Behaviour is stored under the subject.** The sessions a subject builds,
  when they start, finish or abandon them, the scores and elapsed times the
  nudge reads, a presence lease per open session and the engagement state
  derived from all of it are joined to the subject id. That is what an account
  is for, and it is what makes an account pseudonymous rather than anonymous:
  whoever can link the id to a person can read what that person studied, and
  when.
- **Logs and traces carry the subject id.** The waker logs subject ids, a
  refused operator is logged by id, and the OpenTelemetry layer exports span
  fields to whatever `OTEL_EXPORTER_OTLP_ENDPOINT` names. Ids are random and
  name nobody on their own; they are the join key above. Request bodies, query
  strings and push endpoints are not logged (invariants 6, 13 and 14).
- **Unauthenticated surfaces.** `tabs`, `mood_events`, `POST /now-playing`,
  `POST /utter` and `/ws` need no session. They hold or relay content that
  belongs to no subject (page URLs and titles, the video playing, text a
  browser extension sends), so no account deletion reaches it and nothing here
  ties it to a person except what it says. `tabs` is the one that stores
  something identifying, and it is under review for removal. What to do with
  `tabs`, `mood_events` and `/utter` on the owner's box is the owner's call
  (#510).
- **What deleting an account does not reach.** The subject's rows in the
  subject-scoped tables are deleted in one transaction. Not reached: copies in
  Redis, log lines and exported spans that carry the id, ceremonies held in
  memory (an open pairing code is closed), backups (the migration backups,
  invariant 9, among them), and SQLite's free pages
  and write-ahead log, which keep deleted rows until they are overwritten or
  checkpointed. Nor does it reach what home never held: a paired phone keeps
  its own copy of what it sent, and the owner's Drive keeps its copies. And it
  does not reach the Jobs mailbox. A file still live there stays live: the
  poller keeps nothing and archives nothing for a subject with no account
  (`mailbox::pass`'s `a_file_home_cannot_store_stays_live`), so it never
  reaches the age at which home would archive it, and stays until the owner
  removes it from the mailbox. For a file the mailbox had already let go, only
  its row remains (name, size, hash and dates, invariant 21): its bytes were
  home's, and went with the account.
- **Retention that runs only sometimes.** `tabs` has a 30-day prune behind
  `POST /tabs/prune`, which nothing calls. Expired `auth_session` rows are
  deleted when someone next signs in, not on a timer. `engagement_*`,
  `sessions`, the shelf, the aph and Jobs records, the LeetType session log,
  the mailbox copy, `intervention_log` and `activity_outcome` have no horizon:
  the waker's sweep of the last two is gone (S12 call 1, #492; the owner,
  2026-11-29: "Stop deleting, keep all").
