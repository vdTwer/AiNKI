-- An answer's duration was the server's rough measure: whole seconds from
-- the card being sent to the rating arriving, capped at a minute, with
-- paused and hidden-tab time inside it. Where the browser measured the
-- answer, its time on the card (front plus back, at most five minutes)
-- takes that place, as it does for new answers.
UPDATE review_log SET duration_ms = MIN(COALESCE(think_ms, 0) + answer_ms, 300000)
WHERE answer_ms IS NOT NULL;
