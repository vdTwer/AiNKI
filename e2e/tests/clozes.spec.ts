// Clozes: one card whose back marks parts {{like this}}, each remembered
// on its own. Tap what you remembered; the rest come back sooner.
import { test, expect, sql } from '../support/fixtures.ts';
import { flash } from '../support/ui.ts';

const TENSES = '**will**\n\n- {{spontaneous decisions}}\n- {{predictions without evidence}}\n\n**be going to**\n\n- {{plans}}\n- {{predictions with evidence}}\n\n⚠️ Never in time clauses.';

test('marking parts on the back makes a cloze, with nothing to pick', async ({ page, seed, account }) => {
  const deck = await seed.deck('Grammar');
  await page.goto(`/cards/new?deck=${deck}`);
  await expect(page.locator('.multi-pick')).toHaveCount(0);
  await page.locator('#front').fill('Future simple: when is it used?');
  await page.locator('#back').fill(TENSES);

  // The preview shows the parts in place, with the text between them kept.
  await page.locator('.preview-toggle').click();
  await expect(page.locator('.card-preview')).toContainText('Never in time clauses');
  await expect(page.locator('.card-preview .seg')).toHaveCount(4);
  await page.locator('.preview-toggle').click();

  await page.getByRole('button', { name: /add card/i }).click();
  await expect(flash(page)).toHaveText('Card added.');
  const [card] = sql<{ id: number; cloze: number }>('SELECT id, cloze FROM cards WHERE user_id = ?', account.id);
  expect(card.cloze).toBe(1);
  expect(sql<{ text: string }>('SELECT text FROM card_items WHERE card_id = ? ORDER BY position', card.id).map((i) => i.text)).toEqual([
    'spontaneous decisions',
    'predictions without evidence',
    'plans',
    'predictions with evidence',
  ]);
});

test('studying a cloze: tap what you remembered', async ({ page, seed, account }) => {
  const deck = await seed.deck('Grammar');
  const card = await seed.card(deck, 'Future simple: when is it used?', TENSES);
  seed.looked(deck);
  await page.goto('/study');
  await page.evaluate(() => ((window as unknown as { __kept: number }).__kept = 1));
  const form = page.locator('main form.list-answer');
  await expect(form.locator('.face.back')).toBeHidden();
  await page.keyboard.press(' ');
  await expect(form.locator('.face.back')).toBeVisible();
  // Group labels and the closing remark are shown with the parts.
  await expect(form.locator('.face.back')).toContainText('be going to');
  await expect(form.locator('.face.back')).toContainText('Never in time clauses');

  const done = form.getByRole('button', { name: /done/i });
  await expect(done).toContainText('0 of 4 remembered');
  await form.locator('label.seg').nth(0).click();
  await page.keyboard.press('3'); // the third part, by key
  await expect(done).toContainText('2 of 4 remembered');
  await done.click();
  await expect(page.locator('main .session-end, main .study')).toBeVisible();
  expect(await page.evaluate(() => (window as unknown as { __kept?: number }).__kept)).toBe(1);

  // The study page was already showing, so wait for the answer itself.
  await expect
    .poll(() => sql<{ items_asked: number; items_recalled: number }>(
      'SELECT items_asked, items_recalled FROM review_log WHERE card_id = ?',
      card,
    )[0])
    .toEqual({ items_asked: 4, items_recalled: 2 });
  const items = sql<{ position: number; rating: number }>(
    'SELECT ci.position, r.rating FROM item_review_log r JOIN card_items ci ON ci.id = r.item_id WHERE ci.card_id = ? ORDER BY ci.position',
    card,
  );
  expect(items.map((i) => i.rating)).toEqual([3, 1, 3, 1]);
  void account;
});

test('while relearning, only the forgotten parts are asked', async ({ page, seed }) => {
  const deck = await seed.deck('Lists');
  const card = await seed.card(deck, 'Primary colours', '- {{red}}\n- {{yellow}}\n- {{blue}}');
  // Red and yellow are known for weeks; blue was forgotten and is due.
  sql(
    `UPDATE card_items SET state = 2, stability = 30, difficulty = 5, reps = 3,
       last_review = unixepoch() - 86400, due = unixepoch() + 20 * 86400
     WHERE card_id = ? AND position < 2`,
    card,
  );
  sql('UPDATE card_items SET state = 3, stability = 1, difficulty = 7, reps = 3, lapses = 1, last_review = unixepoch() - 600, due = unixepoch() - 60 WHERE card_id = ? AND position = 2', card);
  sql('UPDATE cards SET state = 3, reps = 3, lapses = 1, due = unixepoch() - 60, stability = 1, last_review = unixepoch() - 600 WHERE id = ?', card);

  await page.goto('/study');
  const skeleton = page.locator('main .skeleton');
  await expect(skeleton).toContainText('red');
  await expect(skeleton.locator('.seg.gap')).toHaveCount(1);
  await page.locator('main .study .reveal a.show, main .reveal a.show').first().click();
  await expect(page.locator('main form.list-answer label.seg')).toHaveCount(1);
  await expect(page.locator('main form.list-answer label.seg')).toContainText('blue');
});

test('without JavaScript a cloze is one plain form', async ({ browser, page: loggedIn, seed }) => {
  const deck = await seed.deck('Lists');
  await seed.card(deck, 'Primary colours', '- {{red}}\n- {{yellow}}\n- {{blue}}');
  seed.looked(deck);
  // The same account, scripts off.
  const context = await browser.newContext({ javaScriptEnabled: false, storageState: await loggedIn.context().storageState() });
  const page = await context.newPage();
  await page.goto('/study');
  await page.locator('main .reveal a.show').click();
  await page.locator('main form.list-answer label.seg').nth(1).click();
  await page.locator('main form.list-answer').getByRole('button', { name: /done/i }).click();
  await expect(page.locator('main')).toBeVisible();
  expect(sql<{ items_recalled: number }>('SELECT items_recalled FROM review_log r JOIN cards c ON c.id = r.card_id WHERE c.deck_id = ?', deck)[0].items_recalled).toBe(1);
  await context.close();
});

test('marked words: Ctrl+M marks them, and each is tapped in place', async ({ page, seed, account }) => {
  const deck = await seed.deck('Life');
  await page.goto(`/cards/new?deck=${deck}`);
  await page.locator('#front').fill('What is life?');
  await page.locator('#back').fill('Both good and bad.');
  // Ctrl+M marks the selected word.
  await page.locator('#back').evaluate((t: HTMLTextAreaElement) => t.setSelectionRange(5, 9));
  await page.locator('#back').press('Control+m');
  await page.locator('#back').evaluate((t: HTMLTextAreaElement) => t.setSelectionRange(18, 21));
  await page.locator('#back').press('Control+m');
  await expect(page.locator('#back')).toHaveValue('Both {{good}} and {{bad}}.');
  await page.getByRole('button', { name: /add card/i }).click();
  await expect(flash(page)).toHaveText('Card added.');
  const [card] = sql<{ id: number; cloze: number }>('SELECT id, cloze FROM cards WHERE user_id = ?', account.id);
  expect(card.cloze).toBe(1);
  seed.looked(deck);

  await page.goto('/study');
  await page.keyboard.press(' ');
  const back = page.locator('main form.list-answer .face.back');
  // The sentence stays one sentence, with the words in it.
  await expect(back.locator('.marked p')).toHaveText('Both good and bad.');
  await back.locator('label.seg', { hasText: 'bad' }).click();
  const done = page.locator('main form.list-answer').getByRole('button', { name: /done/i });
  await expect(done).toContainText('1 of 2 remembered');
  await done.click();
  await expect
    .poll(() => sql<{ position: number; rating: number }>(
      'SELECT ci.position, r.rating FROM item_review_log r JOIN card_items ci ON ci.id = r.item_id WHERE ci.card_id = ? ORDER BY ci.position',
      card.id,
    ).map((i) => i.rating))
    .toEqual([1, 3]);
});

test('relearning marked words: the known ones stay, the missed ones are gaps', async ({ page, seed }) => {
  const deck = await seed.deck('Life');
  const card = await seed.card(deck, 'What is life?', 'Both {{good}} and {{bad}}.');
  // Good is known for weeks; bad was forgotten and is due again.
  sql(
    `UPDATE card_items SET state = 2, stability = 30, difficulty = 5, reps = 3,
       last_review = unixepoch() - 86400, due = unixepoch() + 20 * 86400
     WHERE card_id = ? AND position = 0`,
    card,
  );
  sql('UPDATE card_items SET state = 3, stability = 1, difficulty = 7, reps = 3, lapses = 1, last_review = unixepoch() - 600, due = unixepoch() - 60 WHERE card_id = ? AND position = 1', card);
  sql('UPDATE cards SET state = 3, reps = 3, lapses = 1, due = unixepoch() - 60, stability = 1, last_review = unixepoch() - 600 WHERE id = ?', card);

  await page.goto('/study');
  const skeleton = page.locator('main .skeleton');
  await expect(skeleton).toContainText('Both good and');
  await expect(skeleton).not.toContainText('bad');
  await expect(skeleton.locator('.seg.gap')).toHaveCount(1);
  // Every gap has the same width, so none hints at how long its answer is.
  expect(await skeleton.locator('.seg.gap').evaluate((g) => g.style.cssText)).toBe('');
  await page.keyboard.press(' ');
  await expect(skeleton).toBeHidden();
  // Only the missed word is asked again.
  await expect(page.locator('main .face.back label.seg')).toHaveText(['bad']);
});

test('the hint says how many parts are asked, only when asked for', async ({ page, seed }) => {
  const deck = await seed.deck('Life');
  await seed.card(deck, 'What is life?', 'Both {{good}} and {{bad}}, often at the {{same time}}.');
  seed.looked(deck);
  await page.goto('/study');
  const hint = page.locator('main details.hint');
  await expect(hint.locator('summary')).toHaveText('Hint');
  await expect(hint.locator('.hint-text')).toBeHidden();
  await page.keyboard.press('h');
  await expect(hint.locator('.hint-text')).toHaveText('three parts');
  await expect(hint.locator('.hint-gaps i')).toHaveCount(3);
  // The answer says it all; the hint steps back.
  await page.keyboard.press(' ');
  await expect(hint).toBeHidden();
});
