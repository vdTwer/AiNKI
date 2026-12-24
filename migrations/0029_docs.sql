-- Docs: Markdown notes in a deck (the deck is their namespace) that link to
-- each other with [[Title]] and carry #tags. title_key is the title as
-- titles are compared (trimmed, lower case; ainki_core::doc::title_key),
-- unique within a deck.
CREATE TABLE docs (
    id          INTEGER PRIMARY KEY,
    user_id     INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    deck_id     INTEGER NOT NULL REFERENCES decks(id) ON DELETE CASCADE,
    title       TEXT    NOT NULL,
    title_key   TEXT    NOT NULL,
    body        TEXT    NOT NULL DEFAULT '',
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL
);
CREATE UNIQUE INDEX docs_title ON docs (deck_id, title_key);
CREATE INDEX docs_user ON docs (user_id, updated_at);

-- What each doc's [[links]] name, as written (the part before # and |).
-- Which doc a target means depends on the titles of the moment, so it is
-- looked up when needed, never stored.
CREATE TABLE doc_links (
    doc_id  INTEGER NOT NULL REFERENCES docs(id) ON DELETE CASCADE,
    target  TEXT    NOT NULL,
    PRIMARY KEY (doc_id, target)
) WITHOUT ROWID;

-- Each doc's tags, lower case, without #.
CREATE TABLE doc_tags (
    doc_id  INTEGER NOT NULL REFERENCES docs(id) ON DELETE CASCADE,
    tag     TEXT    NOT NULL,
    PRIMARY KEY (doc_id, tag)
) WITHOUT ROWID;
CREATE INDEX doc_tags_tag ON doc_tags (tag, doc_id);
