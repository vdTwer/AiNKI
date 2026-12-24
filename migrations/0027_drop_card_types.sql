-- Card types people brought themselves are gone until v4 brings plugins.
-- A card of such a type already holds a plain-text summary on its front
-- and back, so it stays as a plain card with that text, its memory and
-- its history. Its type and its fields go.
ALTER TABLE cards DROP COLUMN type_id;
ALTER TABLE cards DROP COLUMN fields;
DROP TABLE card_type_files;
DROP TABLE card_types;
