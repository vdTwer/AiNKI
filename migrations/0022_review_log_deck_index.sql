-- Each deck's newest answers first: the coach asks when every deck was last
-- reviewed, and without this index that meant reading the whole log.
CREATE INDEX review_log_deck_time ON review_log (deck_id, reviewed_at);
