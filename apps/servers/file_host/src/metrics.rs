// #226 (C1): these were all live already but sat behind `#[allow(dead_code)]`
// dating from before #213 gave each one a real call site — see
// `websocket/connection/instrument.rs`'s header for the sibling module that
// had the opposite problem (declared, never called). Removed here so the
// lint gate covers this module again.
pub mod build_info;
pub mod call_weeks;
pub mod cards_essays;
pub mod clips;
pub mod contention;
pub mod conversation_renders;
pub mod deploy;
pub mod game_feed;
pub mod http;
pub mod instruments;
pub mod lane;
pub(crate) mod mail_run;
pub mod mailbox;
pub mod observability;
pub mod periodic;
pub mod phone;
pub mod pool;
pub mod rate_limit;
pub mod refusals;
pub mod report_weeks;
pub mod routine;
pub mod rust_essays;
pub mod rust_rounds;
pub mod stage;
pub mod storage;
pub mod transcribe;
pub mod unanswered;
pub mod waker;

#[allow(unused_imports)]
pub use observability::{ObservabilityError, OtelGuard};
