-- no-transaction
-- Presets are gone. What they set moves where it belongs: each question
-- carries its recall aim, time limit and typed answer, and the exam date of
-- its namespace. The account holds the learning steps and the aim new
-- questions start with, taken from the preset that holds most of its
-- questions. The longest gap is no setting any more (a hundred years), and
-- a preset's own FSRS parameters give way to the account's.
--
-- Namespaces lose their preset and exam date. Their preset column is a
-- foreign key, which SQLite can't drop, so the table is rebuilt with
-- foreign keys off, as SQLite's documentation describes.
PRAGMA foreign_keys = OFF;
BEGIN;

ALTER TABLE cards ADD COLUMN desired_retention REAL NOT NULL DEFAULT 0.9;
ALTER TABLE cards ADD COLUMN exam_date TEXT;
ALTER TABLE cards ADD COLUMN time_limit INTEGER NOT NULL DEFAULT 0;
ALTER TABLE cards ADD COLUMN typed_answers INTEGER NOT NULL DEFAULT 0;
UPDATE cards SET
    desired_retention = (SELECT p.desired_retention FROM decks d JOIN presets p ON p.id = d.preset_id WHERE d.id = cards.deck_id),
    time_limit = (SELECT p.time_limit FROM decks d JOIN presets p ON p.id = d.preset_id WHERE d.id = cards.deck_id),
    typed_answers = (SELECT p.typed_answers FROM decks d JOIN presets p ON p.id = d.preset_id WHERE d.id = cards.deck_id),
    exam_date = (SELECT d.exam_date FROM decks d WHERE d.id = cards.deck_id);

ALTER TABLE users ADD COLUMN desired_retention REAL NOT NULL DEFAULT 0.9;
ALTER TABLE users ADD COLUMN learning_steps TEXT NOT NULL DEFAULT '10m';
ALTER TABLE users ADD COLUMN relearning_steps TEXT NOT NULL DEFAULT '10m';
CREATE TEMP TABLE main_preset AS
    SELECT u.id AS user_id, (
        SELECT p.id FROM presets p
        LEFT JOIN decks d ON d.preset_id = p.id
        LEFT JOIN cards c ON c.deck_id = d.id
        WHERE p.user_id = u.id
        GROUP BY p.id ORDER BY COUNT(c.id) DESC, p.id LIMIT 1
    ) AS preset_id
    FROM users u;
UPDATE users SET
    desired_retention = COALESCE((SELECT p.desired_retention FROM main_preset m JOIN presets p ON p.id = m.preset_id WHERE m.user_id = users.id), 0.9),
    learning_steps = COALESCE((SELECT p.learning_steps FROM main_preset m JOIN presets p ON p.id = m.preset_id WHERE m.user_id = users.id), '10m'),
    relearning_steps = COALESCE((SELECT p.relearning_steps FROM main_preset m JOIN presets p ON p.id = m.preset_id WHERE m.user_id = users.id), '10m');
DROP TABLE main_preset;

CREATE TABLE decks_new (
    id          INTEGER PRIMARY KEY,
    user_id     INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name        TEXT    NOT NULL,
    description TEXT    NOT NULL DEFAULT '',
    created_at  INTEGER NOT NULL,
    status      TEXT    NOT NULL DEFAULT 'active'
        CHECK (status IN ('active', 'paused', 'archived'))
);
INSERT INTO decks_new (id, user_id, name, description, created_at, status)
    SELECT id, user_id, name, description, created_at, status FROM decks;
DROP TABLE decks;
ALTER TABLE decks_new RENAME TO decks;
CREATE INDEX decks_user ON decks (user_id);
DROP TABLE presets;

COMMIT;
PRAGMA foreign_keys = ON;
