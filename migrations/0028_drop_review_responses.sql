-- What a learner did in a brought card type before the reveal (a move
-- played, say). Nothing writes or reads it since card types went.
ALTER TABLE review_log DROP COLUMN response;
