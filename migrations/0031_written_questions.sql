-- Questions the learner wrote the answer to (in a doc, or answering an open
-- question) skip the first look. They were marked as looked at when written,
-- so they counted as new questions introduced that day: they used up the
-- day's new ones and stood in that day's session. Now their first look is
-- marked at 0, before any day. Found by what writing them did: looked at
-- within seconds of being made, due a day after, never answered or timed.
UPDATE cards SET first_look_at = 0
WHERE state = 0 AND reps = 0 AND first_look_ms IS NULL
  AND first_look_at > 0
  AND first_look_at BETWEEN created_at AND created_at + 5
  AND due = first_look_at + 86400;
