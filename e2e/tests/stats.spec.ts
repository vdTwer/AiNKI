// Stats with real history: the page loads, its charts are drawn and the
// exact numbers unfold under them.
import { test, expect, sql } from '../support/fixtures.ts';

test('stats show charts and, folded, the exact numbers', async ({ page, seed, account }) => {
  const deck = await seed.deck('Capitals');
  const ids = await seed.cards(deck, [['France', 'Paris'], ['Spain', 'Madrid'], ['Peru', 'Lima']]);
  const now = Math.floor(Date.now() / 1000);
  for (const [i, id] of ids.entries()) {
    for (let d = 60; d > 0; d -= 4 + i) {
      sql(
        `INSERT INTO review_log (user_id, card_id, deck_id, rating, reviewed_at, state_before, elapsed_days,
           scheduled_secs, stability, difficulty, duration_ms, source)
         VALUES (?, ?, ?, ?, ?, 2, 4, 345600, 10, 5, 4200, 'web')`,
        account.id, id, deck, d % 3 === 0 ? 1 : 3, now - d * 86_400,
      );
    }
  }
  await page.goto('/');
  await page.getByRole('navigation', { name: 'Main' }).getByRole('link', { name: 'Stats', exact: true }).click();
  await expect(page).toHaveURL('/stats');
  expect(await page.locator('main section.chart').count()).toBeGreaterThanOrEqual(4);
  const numbers = page.locator('main details.numbers');
  await numbers.locator('summary').click();
  await expect(numbers.locator('h2').first()).toBeVisible();
  await expect(page.locator('main')).toContainText('Capitals');
  await expect(page.locator('main')).not.toContainText(/NaN|undefined|Infinity/);
});
