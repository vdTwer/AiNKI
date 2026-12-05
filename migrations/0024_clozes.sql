-- Clozes: multicards and clozes are one. Before this migration, startup
-- wrote every multicard's back with its items marked {{like this}} (see
-- cloze::write_multicards_as_clozes), so `multi` only says 'marked' now.
-- A card is a cloze when its back marks at least one part.
ALTER TABLE cards ADD COLUMN cloze INTEGER NOT NULL DEFAULT 0 CHECK (cloze IN (0, 1));
UPDATE cards SET cloze = 1 WHERE multi IS NOT NULL;
ALTER TABLE cards DROP COLUMN multi;
