//! HTTP handlers.
//!
//! A failure on a request is answered as that failure (ER1 in `crate::error`),
//! so neither a `#[must_use]` result dropped with `let _ =` nor a `_ =>` arm
//! that folds a new variant into an old answer is allowed here.
#![warn(clippy::let_underscore_must_use, clippy::wildcard_enum_match_arm)]

pub(crate) mod admin_settings;
pub(crate) mod aph;
pub(crate) mod app_events;
pub(crate) mod auth;
pub(crate) mod cards_essays;
pub(crate) mod clips;
pub(crate) mod clock;
pub(crate) mod compat;
pub(crate) mod conversations;
pub(crate) mod db;
pub(crate) mod episode_notes;
pub(crate) mod feed_videos;
pub(crate) mod games;
pub(crate) mod health;
pub(crate) mod ideas;
pub(crate) mod interview_weeks;
pub(crate) mod jobs;
pub(crate) mod korean;
pub(crate) mod leetype_files;
pub(crate) mod leetype_log;
pub(crate) mod outcomes;
pub(crate) mod phone;
pub(crate) mod phrases;
pub(crate) mod presence;
pub(crate) mod previews;
pub(crate) mod push;
pub(crate) mod quickfire_sets;
pub(crate) mod readiness;
pub(crate) mod readings;
pub(crate) mod readings_asked;
pub(crate) mod renders;
pub(crate) mod routine;
pub(crate) mod rust_desk;
pub(crate) mod rust_rounds;
pub(crate) mod rust_week_record;
pub(crate) mod rust_work_spans;
pub(crate) mod session_notes;
pub(crate) mod shelf;
pub(crate) mod signals;
pub(crate) mod studio_log;
pub(crate) mod studio_videos;
pub(crate) mod study_note;
pub(crate) mod subjects;
pub(crate) mod sync;
pub(crate) mod tab_metadata;
pub(crate) mod utterance;
pub(crate) mod voice;
