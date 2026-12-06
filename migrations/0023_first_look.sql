-- A new card is first shown with its answer, and "Got it" records no
-- rating: the card stays new and comes back like a missed one, due after
-- the first learning step. Its first real test is then its first review.
ALTER TABLE cards ADD COLUMN first_look_at INTEGER;
