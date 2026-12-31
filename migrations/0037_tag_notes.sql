-- A tag's description: what its questions should teach (its golden
-- questions, say). Namespaces had one; tags get it back. tags::from_namespaces
-- makes the same table first when it upgrades a database with namespaces.
CREATE TABLE IF NOT EXISTS tag_notes (
    user_id     INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    tag         TEXT    NOT NULL,
    description TEXT    NOT NULL,
    PRIMARY KEY (user_id, tag)
) WITHOUT ROWID;
