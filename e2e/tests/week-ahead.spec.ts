// The week ahead on Stats looks ahead: tomorrow's cards, a forecast for
// the next seven days that counts the cards coming back, and a bar for
// today and each of the six days after it.
import { test, expect, sql } from '../support/fixtures.ts';

const DAY = 86_400;


/** Make a card learned and due at a given time. */
function due(id: number, at: number) {
  sql('UPDATE cards SET state = 2, stability = 10, difficulty = 5, reps = 3, last_review = ?, due = ? WHERE id = ?', at - 10 * DAY, at, id);
}

test('Stats shows the next seven days, starting today', async ({ page, seed }) => {
  const deck = await seed.deck('Capitals');
  const [france, spain, peru, chad] = await seed.cards(deck, [
    ['France', 'Paris'],
    ['Spain', 'Madrid'],
    ['Peru', 'Lima'],
    ['Chad', "N'Djamena"],
  ]);
  const now = Math.floor(Date.now() / 1000);
  due(france, now - DAY);
  due(spain, now + DAY);
  due(peru, now + 3 * DAY);
  due(chad, now + 3 * DAY);

  await page.goto('/stats');
  const week = page.locator('section.chart', { has: page.locator('h2', { hasText: 'Next seven days' }) });
  const days = week.locator('.week .day');
  await expect(days).toHaveCount(7);
  // Today comes first and holds what the page says to study now.
  await expect(days.nth(0)).toHaveClass(/\btoday\b/);
  await expect(days.nth(0)).toHaveAttribute('data-tip', 'Today: 1 card');
  await expect(days.nth(1)).toHaveAttribute('data-tip', /^Tomorrow: \d+ cards?$/);
  // Later days are forecasts, and the two cards due in three days are
  // certainly there.
  await expect(days.nth(3)).toHaveAttribute('data-tip', /: [2-9] cards$/);
  // The forecast for the week never drops what is already scheduled.
  const about = Number((await week.locator('.chart-head .num').innerText()).match(/\d+/)![0]);
  expect(about).toBeGreaterThanOrEqual(4);
});

test('a quiet week draws only slivers', async ({ page, seed }) => {
  const deck = await seed.deck('Capitals');
  const id = await seed.card(deck, 'France', 'Paris');
  due(id, Math.floor(Date.now() / 1000) + 30 * DAY);
  await page.goto('/stats');
  const days = page.locator('.week .day');
  await expect(days).toHaveCount(7);
  for (const d of await days.all()) await expect(d).toHaveAttribute('data-tip', /: 0 cards$/);
});

test('cards that come back within the week count too', async ({ page, seed }) => {
  const deck = await seed.deck('Capitals');
  const id = await seed.card(deck, 'France', 'Paris');
  // A young card, seen today and due tomorrow: after that review it
  // returns within days.
  const now = Math.floor(Date.now() / 1000);
  sql('UPDATE cards SET state = 2, stability = 1, difficulty = 5, reps = 2, last_review = ?, due = ? WHERE id = ?', now, now + DAY, id);
  await page.goto('/stats');
  const week = page.locator('section.chart', { has: page.locator('h2', { hasText: 'Next seven days' }) });
  await expect(week.locator('.week .day').nth(1)).toHaveAttribute('data-tip', 'Tomorrow: 1 card');
  const about = Number((await week.locator('.chart-head .num').innerText()).match(/\d+/)![0]);
  expect(about).toBeGreaterThanOrEqual(2);
});
