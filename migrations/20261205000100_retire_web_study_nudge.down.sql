-- The five tables as the migrations before this one left them, empty: what
-- they held is not restored. `curriculum_publication` comes back without the
-- corpus's baseline rows, so a waker rolled back over it would announce the
-- whole corpus as new material; with `push_subscriptions` empty and no client
-- subscribing, it has nobody to tell.
CREATE TABLE presence_leases (
    subject_id   TEXT NOT NULL,
    context_key  TEXT NOT NULL,
    observed_at  TEXT NOT NULL,

    PRIMARY KEY (subject_id, context_key)
);

CREATE TABLE push_subscriptions (
    endpoint        TEXT    PRIMARY KEY,
    subject_id      TEXT    NOT NULL,
    p256dh          TEXT    NOT NULL,
    auth            TEXT    NOT NULL,
    topics          TEXT    NOT NULL DEFAULT '[]',
    consented_at    TEXT    NOT NULL,
    created_at      TEXT    NOT NULL,
    last_success_at TEXT,
    last_failure_at TEXT,
    failure_count   INTEGER NOT NULL DEFAULT 0,
    strikes         INTEGER NOT NULL DEFAULT 0 CHECK (strikes >= 0),
    set_aside_at    TEXT,
    set_aside_why   TEXT,
    last_probe_at   TEXT
);
CREATE INDEX idx_push_subscriptions_subject ON push_subscriptions(subject_id);
CREATE INDEX idx_push_subscriptions_failure_count ON push_subscriptions(failure_count DESC);

CREATE TABLE engagement_charge (
    subject_id   TEXT    NOT NULL,
    class        INTEGER NOT NULL,
    level        REAL    NOT NULL,
    as_of        TEXT    NOT NULL,

    PRIMARY KEY (subject_id, class)
);

CREATE TABLE engagement_gate (
    subject_id          TEXT PRIMARY KEY,
    eligible_at         TEXT NOT NULL,
    last_intervened_at  TEXT,
    last_action         TEXT,
    intervention_count  INTEGER NOT NULL DEFAULT 0,
    curriculum_epoch    INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX idx_engagement_gate_eligible_at ON engagement_gate(eligible_at);
CREATE INDEX idx_engagement_gate_curriculum_epoch ON engagement_gate(curriculum_epoch);

CREATE TABLE curriculum_publication (
    id             INTEGER PRIMARY KEY AUTOINCREMENT,
    source         TEXT    NOT NULL,
    curriculum_id  TEXT    NOT NULL,
    version        INTEGER NOT NULL,
    detected_at    TEXT    NOT NULL,
    baseline       INTEGER NOT NULL DEFAULT 0 CHECK (baseline IN (0, 1)),

    UNIQUE (source, curriculum_id, version)
);
CREATE INDEX idx_curriculum_publication_epoch ON curriculum_publication(id) WHERE baseline = 0;
