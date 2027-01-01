-- Home hands notes said with Speak to the routines (paulgsc/some-ui#4724).
--
-- `spoken_sent_from` holds one moment, when this migration ran: a note said
-- before it goes only once the owner has said what it is about, so what they
-- had said before is not sent unasked. It never moves and never goes: it says
-- nothing of any subject.
CREATE TABLE spoken_sent_from (
    only  INTEGER PRIMARY KEY CHECK (only = 1),
    since TEXT    NOT NULL
);
INSERT INTO spoken_sent_from (only, since) VALUES (1, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'));

CREATE TRIGGER spoken_sent_from_never_moves
BEFORE UPDATE ON spoken_sent_from
BEGIN
    SELECT RAISE(ABORT, 'spoken_sent_from holds when home began to send, once');
END;

CREATE TRIGGER spoken_sent_from_never_goes
BEFORE DELETE ON spoken_sent_from
BEGIN
    SELECT RAISE(ABORT, 'spoken_sent_from holds when home began to send, once');
END;

-- Each file made for the mailbox's `spoken` folder, one row a file. A note's
-- words are filed once per transcript (`mailbox_transcript`), and again when
-- the owner says what it is about after that (`about_seq`, the
-- `voice_note_about` row the file tells; null where they hadn't said). Once its
-- words are to stay home after all, one more is filed with none (`worded` 0),
-- so the routine drops what it was told. `n` is the file's number, from the
-- one count `mailbox_repo::next_transcript_number` keeps.
CREATE TABLE mailbox_spoken (
    subject_id TEXT    NOT NULL,
    note_id    TEXT    NOT NULL,
    n          INTEGER NOT NULL CHECK (n >= 1),
    about_seq  INTEGER,
    worded     INTEGER NOT NULL CHECK (worded IN (0, 1)),
    filed_at   TEXT    NOT NULL,
    PRIMARY KEY (subject_id, note_id, n)
);

CREATE TRIGGER mailbox_spoken_is_append_only
BEFORE UPDATE ON mailbox_spoken
BEGIN
    SELECT RAISE(ABORT, 'mailbox_spoken is append-only: a filed note keeps its number');
END;

-- Account deletion on every binary that can run against this schema
-- (docs/identity.md invariant 12), as `voice_note_about` does.
CREATE TRIGGER mailbox_spoken_leaves_with_account
AFTER DELETE ON account
BEGIN
    DELETE FROM mailbox_spoken WHERE subject_id = OLD.subject_id;
END;
