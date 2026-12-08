// Studying, the heart of the site: answers never reload the page, keys
// work, undo puts the card back, clozes and first looks behave.
import { test, expect, sql, type Seed } from '../support/fixtures.ts';
import type { Page } from '@playwright/test';

const front = (page: Page) => page.locator('main .study .face.front');
const back = (page: Page) => page.locator('main .study .face.back');
const showAnswer = (page: Page) => page.locator('main .study .reveal a.show');
const answers = (page: Page) => page.locator('main .study form.answers');
const count = (page: Page) => page.locator('main .study-meta .count .of');
const ratings = (user: number) =>
  sql<{ rating: number }>('SELECT rating FROM review_log WHERE user_id = ? ORDER BY id', user).map((r) => r.rating);

async function threeCards(seed: Seed) {
  const deck = await seed.deck('Spanish');
  await seed.cards(deck, [['el perro', 'the dog'], ['el gato', 'the cat'], ['la casa', 'the house']]);
  seed.looked(deck);
}

/** Mark the window: if the page reloads, the mark is gone. */
async function markWindow(page: Page) {
  await page.evaluate(() => ((window as unknown as { __kept: number }).__kept = 42));
}
async function expectSameWindow(page: Page) {
  expect(await page.evaluate(() => (window as unknown as { __kept?: number }).__kept)).toBe(42);
}

test('a whole session by buttons, without a page load', async ({ page, seed, account }) => {
  await threeCards(seed);
  await page.goto('/');
  await page.locator('main .go-row').getByRole('link', { name: 'Study' }).click();
  await expect(page).toHaveURL(/\/study/);
  await markWindow(page);

  for (let i = 1; i <= 3; i++) {
    await expect(count(page)).toHaveText(`${i} / 3`);
    await expect(back(page)).toBeHidden();
    await showAnswer(page).click();
    await expect(back(page)).toBeVisible();
    await answers(page).getByRole('button', { name: /good/i }).click();
  }
  await expect(page.locator('main .session-end')).toBeVisible();
  await expectSameWindow(page);
  expect(ratings(account.id)).toEqual([3, 3, 3]);
});

test('keys rate and undo, and the Undo button brings the card back', async ({ page, seed, account }) => {
  await threeCards(seed);
  await page.goto('/study');
  await markWindow(page);

  // Space shows the answer, 1 is Again.
  await page.keyboard.press(' ');
  await expect(back(page)).toBeVisible();
  await page.keyboard.press('1');
  await expect(back(page)).toBeHidden();

  // Enter shows the answer and means Again; Left arrow undoes it.
  const card = (await front(page).innerText()).trim();
  await page.keyboard.press('Enter');
  await expect(back(page)).toBeVisible();
  await page.keyboard.press('Enter');
  await expect(front(page)).not.toHaveText(card);
  await page.keyboard.press('ArrowLeft');
  await expect(front(page)).toHaveText(card);
  await expect(back(page)).toBeVisible();

  // Space again means Good; the Undo button takes that back too.
  await page.keyboard.press(' ');
  await expect(front(page)).not.toHaveText(card);
  await page.getByRole('button', { name: 'Undo', exact: true }).click();
  await expect(front(page)).toHaveText(card);
  await expect(back(page)).toBeVisible();
  await expectSameWindow(page);
  expect(ratings(account.id)).toEqual([1]);
});

test('a cloze: tap what you remembered', async ({ page, seed }) => {
  const deck = await seed.deck('Lists');
  const card = await seed.card(deck, 'Primary colours', '- {{red}}\n- {{yellow}}\n- {{blue}}\n\nMixed, they make the rest.');
  seed.looked(deck);
  await page.goto('/study');
  await markWindow(page);
  const form = page.locator('main form.list-answer');
  await expect(form.locator('.face.back')).toBeHidden();
  await page.keyboard.press(' ');
  await expect(form.locator('.face.back')).toContainText('Mixed, they make the rest.');

  const done = form.getByRole('button', { name: /done/i });
  await expect(done).toContainText('0 of 3 remembered');
  await form.locator('label.seg').nth(0).click();
  await page.keyboard.press('3'); // the third part, by key
  await expect(done).toContainText('2 of 3 remembered');
  await done.click();
  await expect(page.locator('main .session-end, main .study').first()).toBeVisible();
  await expectSameWindow(page);
  await expect
    .poll(() =>
      sql<{ rating: number }>(
        `SELECT r.rating FROM item_review_log r JOIN card_items ci ON ci.id = r.item_id
         WHERE ci.card_id = ? ORDER BY ci.position`,
        card,
      ).map((i) => i.rating),
    )
    .toEqual([3, 1, 3]);
});

test('a new card shows its answer first, and Got it rates nothing', async ({ page, seed, account }) => {
  const deck = await seed.deck('Fresh');
  await seed.cards(deck, [['el perro', 'the dog'], ['el gato', 'the cat']]);
  await page.goto('/study');
  await markWindow(page);

  // Front and back at once, one button, no ratings.
  await expect(back(page)).toBeVisible();
  await expect(page.locator('main .study button[name=rating]')).toHaveCount(0);
  const first = (await front(page).innerText()).trim();
  await page.locator('main .study.first-look').getByRole('button', { name: /got it/i }).click();
  await expect(front(page)).not.toHaveText(first);
  await page.keyboard.press('Enter'); // Got it, by key

  // Then each comes back for its first test: the front alone.
  await expect(page.locator('main .study.first-look')).toHaveCount(0);
  await expect(back(page)).toBeHidden();
  await expect(showAnswer(page)).toBeVisible();
  await expectSameWindow(page);
  expect(ratings(account.id)).toEqual([]);
});
