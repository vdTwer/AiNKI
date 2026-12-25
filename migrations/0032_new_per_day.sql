-- New questions are portioned once for the whole account, no longer by
-- each preset, and reviews have no daily limit: what is due is due. A new
-- account gets 20 a day; an account there is keeps the daily count of the
-- preset that holds the most of its new questions, or 20 when none is new.
ALTER TABLE users ADD COLUMN new_per_day INTEGER NOT NULL DEFAULT 20;
UPDATE users SET new_per_day = COALESCE((
    SELECT p.new_per_day FROM presets p
    JOIN decks d ON d.preset_id = p.id
    JOIN cards c ON c.deck_id = d.id AND c.state = 0
    WHERE p.user_id = users.id
    GROUP BY p.id ORDER BY COUNT(*) DESC, p.id LIMIT 1
), 20);
ALTER TABLE presets DROP COLUMN new_per_day;
ALTER TABLE presets DROP COLUMN reviews_per_day;

-- A built-in preset whose description nobody changed gets the new text,
-- which no longer names a daily count.
UPDATE presets SET description = 'Good default for most material. 90% target retention.'
WHERE template = 'standard' AND description IN (
    'Good default for most material. 90% target retention, 20 new cards a day.',
    'Good default for most material. 90% target retention, 20 new questions a day.');
UPDATE presets SET description = 'High retention for an upcoming test. Set an exam date on the namespace so no question is scheduled past it. Expect about twice the reviews of Standard.'
WHERE template = 'exam' AND description =
    'High retention for an upcoming test. Set an exam date on the deck so no card is scheduled past it. Expect about twice the reviews of Standard.';
UPDATE presets SET description = 'Lots of small questions, such as vocabulary. 90% retention.'
WHERE template = 'language' AND description IN (
    'Lots of small cards learned every day. 90% retention, 30 new cards a day.',
    'Lots of small questions learned every day. 90% retention, 30 new questions a day.');
UPDATE presets SET description = 'Long-term learning on a small time budget. 85% retention is close to the least work per question remembered.'
WHERE template = 'relaxed' AND description =
    'Long-term learning on a small time budget. 85% retention is close to the least work per card remembered.';
UPDATE presets SET description = 'Keep old knowledge around with minimal effort. 80% retention.'
WHERE template = 'maintenance' AND description IN (
    'Keep old knowledge around with minimal effort. 80% retention, no new cards.',
    'Keep old knowledge around with minimal effort. 80% retention, no new questions.');

-- Today's new questions are the first waiting ones in the order written:
-- an index of only those lets that read stop after the day's count.
CREATE INDEX cards_waiting ON cards (user_id, position, id)
WHERE state = 0 AND first_look_at IS NULL AND suspended = 0;
