-- Tags take over from namespaces. Questions and open questions carry tags
-- of their own, as docs already do; nothing inherits them. A tag nests with
-- `/`: picking `science` also finds `science/biology`.
--
-- Filled from the namespaces by the step between this migration and the
-- next (tags::from_namespaces), which needs Rust to make tags of names.
CREATE TABLE card_tags (
    card_id INTEGER NOT NULL REFERENCES cards(id) ON DELETE CASCADE,
    tag     TEXT    NOT NULL,
    PRIMARY KEY (card_id, tag)
) WITHOUT ROWID;
CREATE INDEX card_tags_tag ON card_tags (tag, card_id);

CREATE TABLE open_question_tags (
    open_question_id INTEGER NOT NULL REFERENCES open_questions(id) ON DELETE CASCADE,
    tag              TEXT    NOT NULL,
    PRIMARY KEY (open_question_id, tag)
) WITHOUT ROWID;
CREATE INDEX open_question_tags_tag ON open_question_tags (tag, open_question_id);

-- Tags a person paused: their questions rest (suspended and held, as a
-- paused namespace's did) until the tag is resumed.
CREATE TABLE paused_tags (
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    tag     TEXT    NOT NULL,
    PRIMARY KEY (user_id, tag)
) WITHOUT ROWID;

-- A token limited to some tags sees what carries one of them (or a tag
-- nested under one).
CREATE TABLE api_token_tags (
    token_id INTEGER NOT NULL REFERENCES api_tokens(id) ON DELETE CASCADE,
    tag      TEXT    NOT NULL,
    PRIMARY KEY (token_id, tag)
) WITHOUT ROWID;

-- Offering what carries a tag to another person: they get copies when
-- they accept.
CREATE TABLE tag_shares (
    id          INTEGER PRIMARY KEY,
    tag         TEXT    NOT NULL,
    from_user   INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    to_user     INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created_at  INTEGER NOT NULL,
    UNIQUE (from_user, tag, to_user)
);
CREATE INDEX tag_shares_to ON tag_shares (to_user);
