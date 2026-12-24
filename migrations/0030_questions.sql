-- Questions in docs: a card can come from a question in a doc (doc_id),
-- at its place among the doc's questions (doc_pos). Deleting the doc
-- keeps its cards, no longer tied to it.
ALTER TABLE cards ADD COLUMN doc_id INTEGER REFERENCES docs(id) ON DELETE SET NULL;
ALTER TABLE cards ADD COLUMN doc_pos INTEGER;
CREATE INDEX cards_doc ON cards (doc_id) WHERE doc_id IS NOT NULL;

-- Open questions: asked, not answered yet, so never scheduled. Answering
-- one makes it a card. One from a doc goes with the doc.
CREATE TABLE open_questions (
    id          INTEGER PRIMARY KEY,
    user_id     INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    deck_id     INTEGER NOT NULL REFERENCES decks(id) ON DELETE CASCADE,
    doc_id      INTEGER REFERENCES docs(id) ON DELETE CASCADE,
    doc_pos     INTEGER,
    front       TEXT    NOT NULL,
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL,
    -- Last offered after a session; open questions never offered for long
    -- come first.
    offered_at  INTEGER
);
CREATE INDEX open_questions_user ON open_questions (user_id, deck_id);
CREATE INDEX open_questions_doc ON open_questions (doc_id) WHERE doc_id IS NOT NULL;
