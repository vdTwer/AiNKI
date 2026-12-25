-- A new question can be started today on purpose, past the daily count of
-- new questions. It then comes before the others and is not counted
-- against them waiting.
ALTER TABLE cards ADD COLUMN start_now INTEGER NOT NULL DEFAULT 0;
-- Few are: the index holds only those, so finding them reads no others.
CREATE INDEX cards_start_now ON cards (user_id) WHERE start_now = 1;
