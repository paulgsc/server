-- Reverses 20261230000200_create_rust_desk.up.sql.
--
-- **It refuses rather than discards,** as
-- 20261119000200_create_rust_work_span_event.down.sql does: the stretches are
-- the owner's record of their work. A desk's session is no record: it goes,
-- and the owner pairs again.
CREATE TEMP TABLE rust_desk_stretch_is_empty (n INTEGER NOT NULL CHECK (n = 0));
INSERT INTO rust_desk_stretch_is_empty (n) SELECT COUNT(*) FROM rust_desk_stretch;
DROP TABLE rust_desk_stretch_is_empty;

-- The account triggers live on `account`, so they go first.
DROP TRIGGER rust_desk_stretch_leaves_with_account;
DROP TRIGGER rust_desk_stretch_is_kept;
DROP TRIGGER rust_desk_stretch_is_append_only;
DROP INDEX rust_desk_stretch_by_week;
DROP TABLE rust_desk_stretch;
DROP TRIGGER desk_session_leaves_with_account;
DROP TABLE desk_session;
