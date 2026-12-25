-- no-transaction
-- Namespaces are gone: their tags (written by tags::from_namespaces) carry
-- what they grouped. Questions, open questions and docs lose their
-- namespace; a doc's title is unique among its owner's docs. The namespace
-- columns are foreign keys, which SQLite can't drop, so those tables are
-- rebuilt with foreign keys off, as SQLite's documentation describes.
PRAGMA foreign_keys = OFF;
BEGIN;

CREATE TABLE cards_new (
    id          INTEGER PRIMARY KEY,
    user_id     INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    front       TEXT    NOT NULL DEFAULT '',
    back        TEXT    NOT NULL DEFAULT '',
    front_image TEXT    REFERENCES media(id) ON DELETE SET NULL,
    back_image  TEXT    REFERENCES media(id) ON DELETE SET NULL,
    -- 0 new, 1 learning, 2 review, 3 relearning
    state       INTEGER NOT NULL DEFAULT 0,
    step        INTEGER NOT NULL DEFAULT 0,
    stability   REAL,
    difficulty  REAL,
    due         INTEGER NOT NULL DEFAULT 0,
    last_review INTEGER,
    reps        INTEGER NOT NULL DEFAULT 0,
    lapses      INTEGER NOT NULL DEFAULT 0,
    suspended   INTEGER NOT NULL DEFAULT 0,
    position    INTEGER NOT NULL DEFAULT 0,
    created_by  TEXT    NOT NULL DEFAULT 'web',
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL,
    held        INTEGER NOT NULL DEFAULT 0,
    copy_of     INTEGER,
    first_look_at INTEGER,
    cloze       INTEGER NOT NULL DEFAULT 0 CHECK (cloze IN (0, 1)),
    first_look_ms INTEGER,
    doc_id      INTEGER REFERENCES docs(id) ON DELETE SET NULL,
    doc_pos     INTEGER,
    start_now   INTEGER NOT NULL DEFAULT 0,
    desired_retention REAL NOT NULL DEFAULT 0.9,
    exam_date   TEXT,
    time_limit  INTEGER NOT NULL DEFAULT 0,
    typed_answers INTEGER NOT NULL DEFAULT 0
);
INSERT INTO cards_new
    SELECT id, user_id, front, back, front_image, back_image, state, step, stability, difficulty,
           due, last_review, reps, lapses, suspended, position, created_by, created_at, updated_at,
           held, copy_of, first_look_at, cloze, first_look_ms, doc_id, doc_pos, start_now,
           desired_retention, exam_date, time_limit, typed_answers
    FROM cards;
DROP TABLE cards;
ALTER TABLE cards_new RENAME TO cards;
CREATE INDEX cards_queue ON cards (user_id, suspended, state, due);
CREATE INDEX cards_position ON cards (user_id, position);
CREATE INDEX cards_doc ON cards (doc_id) WHERE doc_id IS NOT NULL;
CREATE INDEX cards_waiting ON cards (user_id, position, id)
WHERE state = 0 AND first_look_at IS NULL AND suspended = 0;
CREATE INDEX cards_start_now ON cards (user_id) WHERE start_now = 1;

CREATE TABLE docs_new (
    id          INTEGER PRIMARY KEY,
    user_id     INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    title       TEXT    NOT NULL,
    title_key   TEXT    NOT NULL,
    body        TEXT    NOT NULL DEFAULT '',
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL
);
INSERT INTO docs_new SELECT id, user_id, title, title_key, body, created_at, updated_at FROM docs;
DROP TABLE docs;
ALTER TABLE docs_new RENAME TO docs;
CREATE UNIQUE INDEX docs_title ON docs (user_id, title_key);
CREATE INDEX docs_user ON docs (user_id, updated_at);

CREATE TABLE open_questions_new (
    id          INTEGER PRIMARY KEY,
    user_id     INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    doc_id      INTEGER REFERENCES docs(id) ON DELETE CASCADE,
    doc_pos     INTEGER,
    front       TEXT    NOT NULL,
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL,
    -- Last offered after a session; open questions never offered for long
    -- come first.
    offered_at  INTEGER
);
INSERT INTO open_questions_new
    SELECT id, user_id, doc_id, doc_pos, front, created_at, updated_at, offered_at FROM open_questions;
DROP TABLE open_questions;
ALTER TABLE open_questions_new RENAME TO open_questions;
CREATE INDEX open_questions_user ON open_questions (user_id);
CREATE INDEX open_questions_doc ON open_questions (doc_id) WHERE doc_id IS NOT NULL;

DROP INDEX review_log_deck_time;
ALTER TABLE review_log DROP COLUMN deck_id;

ALTER TABLE api_tokens RENAME COLUMN all_decks TO all_tags;
-- A code waiting to be exchanged names its tags instead (JSON array, or
-- NULL for everything). Codes live for minutes; any left over are dropped.
DELETE FROM oauth_codes;
ALTER TABLE oauth_codes RENAME COLUMN decks TO tags;

-- The coach's notes about a namespace speak of a tag now.
UPDATE coach_snoozes SET rule = 'tag_lags' WHERE rule = 'deck_lags';
UPDATE coach_snoozes SET rule = 'forgotten_tag' WHERE rule = 'forgotten_deck';

DROP TABLE api_token_decks;
DROP TABLE deck_shares;
DROP TABLE decks;

COMMIT;
PRAGMA foreign_keys = ON;
