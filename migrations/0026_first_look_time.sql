-- How long a new card's first look took (front and back, "Got it"), as
-- the browser measured it: time on the card, though no answer is logged.
-- NULL without JavaScript, for agents, and for looks from before.
ALTER TABLE cards ADD COLUMN first_look_ms INTEGER;
