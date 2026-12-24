-- Each Rust Rounds sitting's last revision and its hash, read without its
-- body: what `GET /rust-round-log/played` tags its answer with
-- (`rust_round_repo::log::heads`), so a phone that has the answer is told so
-- cheaply. The hash comes after the body in the row, so without this index
-- reading it walks the whole of each body. It changes no row.
-- A later rebuild of the table must make this index again.
CREATE INDEX rust_round_log_heads ON rust_round_log (subject_id, session_id, revision, sha256);
