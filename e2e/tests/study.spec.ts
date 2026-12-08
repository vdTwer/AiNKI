// Studying: the heart of the site. Answers never reload the page, keys
// work, undo puts the card back, and the end of a session is reached.
import { test, expect, sql, type Seed } from '../support/fixtures.ts';
import type { Page } from '@playwright/test';

const front = (page: Page) => page.locator('main .study .face.front');
const back = (page: Page) => page.locator('main .study .face.back');
const showAnswer = (page: Page) => page.locator('main .study .reveal a.show');
const answers = (page: Page) => page.locator('main .study form.answers');
const count = (page: Page) => page.locator('main .study-meta .count .of');

async function threeCards(seed: Seed) {
  const deck = await seed.deck('Languages::Spanish');
  await seed.cards(deck, [
    ['el perro', 'the dog'],
    ['el gato', 'the cat'],
    ['la casa', 'the house'],
  ]);
  seed.looked(deck);
  return deck;
}

/** Mark the window: if the page reloads, the mark is gone. */
async function markWindow(page: Page) {
  await page.evaluate(() => ((window as unknown as { __kept: number }).__kept = 42));
}
async function expectSameWindow(page: Page) {
  expect(await page.evaluate(() => (window as unknown as { __kept?: number }).__kept)).toBe(42);
}

test('a whole session without a single page load', async ({ page, seed, account }) => {
  await threeCards(seed);
  await page.goto('/');
  await page.locator('main .go-row').getByRole('link', { name: 'Study' }).click();
  await expect(page).toHaveURL(/\/study/);
  await markWindow(page);

  const seen: string[] = [];
  for (let i = 1; i <= 3; i++) {
    await expect(count(page)).toHaveText(`${i} / 3`);
    await expect(back(page)).toBeHidden();
    await expect(answers(page)).toBeHidden();
    const text = (await front(page).innerText()).trim();
    expect(seen).not.toContain(text);
    seen.push(text);

    await showAnswer(page).click();
    await expect(back(page)).toBeVisible();
    await expect(answers(page)).toBeVisible();
    await answers(page).getByRole('button', { name: /good/i }).click();
  }
  await expect(page.locator('main .session-end')).toBeVisible();
  await expectSameWindow(page);
  expect(seen.sort()).toEqual(['el gato', 'el perro', 'la casa']);

  // Every answer is in the log, once.
  const [{ n }] = sql<{ n: number }>('SELECT COUNT(*) AS n FROM review_log WHERE user_id = ?', account.id);
  expect(n).toBe(3);

  // Home now says the day is done.
  await page.goto('/');
  await expect(page.locator('main')).not.toContainText('cards today');
});

test('keys: space shows the answer, 1 and 3 rate', async ({ page, seed, account }) => {
  await threeCards(seed);
  await page.goto('/study');
  await markWindow(page);

  await page.keyboard.press(' ');
  await expect(back(page)).toBeVisible();
  await page.keyboard.press('1'); // Again
  await expect(count(page)).toHaveText(/\/ 3/);
  await expect(back(page)).toBeHidden();

  await page.keyboard.press(' ');
  await expect(back(page)).toBeVisible();
  await page.keyboard.press(' '); // space again means Good
  await expect(back(page)).toBeHidden();
  await expectSameWindow(page);

  const ratings = sql<{ rating: number }>('SELECT rating FROM review_log WHERE user_id = ? ORDER BY id', account.id).map((r) => r.rating);
  expect(ratings).toEqual([1, 3]);
});

test('keys: Enter shows the answer and means Again, left arrow undoes', async ({ page, seed, account }) => {
  await threeCards(seed);
  await page.goto('/study');
  await markWindow(page);

  const first = (await front(page).innerText()).trim();
  await page.keyboard.press('Enter');
  await expect(back(page)).toBeVisible();
  await page.keyboard.press('Enter'); // Again, never Good
  await expect(front(page)).not.toHaveText(first);
  await expect(back(page)).toBeHidden();

  await page.keyboard.press('ArrowLeft');
  await expect(front(page)).toHaveText(first);
  await expect(back(page)).toBeVisible();
  await page.keyboard.press(' '); // Good
  await expect(back(page)).toBeHidden();
  await expectSameWindow(page);

  const ratings = sql<{ rating: number }>('SELECT rating FROM review_log WHERE user_id = ? ORDER BY id', account.id).map((r) => r.rating);
  expect(ratings).toEqual([3]);
});

test('undo brings the last card back, answer showing', async ({ page, seed, account }) => {
  await threeCards(seed);
  await page.goto('/study');
  const first = (await front(page).innerText()).trim();
  await showAnswer(page).click();
  await answers(page).getByRole('button', { name: /good/i }).click();
  await expect(front(page)).not.toHaveText(first);

  await page.getByRole('button', { name: 'Undo', exact: true }).click();
  await expect(front(page)).toHaveText(first);
  await expect(back(page)).toBeVisible();
  expect(sql('SELECT 1 FROM review_log WHERE user_id = ?', account.id)).toHaveLength(0);
});

test('Again brings the card back in the same session', async ({ page, seed }) => {
  const deck = await seed.deck('One');
  await seed.card(deck, 'only card', 'answer');
  seed.looked(deck);
  await page.goto('/study');
  await showAnswer(page).click();
  await answers(page).getByRole('button', { name: /again/i }).click();
  // Nothing else is due, so its short learning step is not waited out:
  // the card comes straight back.
  await expect(front(page)).toHaveText('only card');
  await expect(showAnswer(page)).toBeVisible();
});

test('answering a card twice from two tabs counts once', async ({ page, seed, context, account }) => {
  await threeCards(seed);
  await page.goto('/study');
  const other = await context.newPage();
  await other.goto('/study');
  const card = (await front(page).innerText()).trim();
  await expect(front(other)).toHaveText(card);

  await showAnswer(page).click();
  await answers(page).getByRole('button', { name: /good/i }).click();
  await expect(front(page)).not.toHaveText(card);
  await showAnswer(other).click();
  await answers(other).getByRole('button', { name: /good/i }).click();
  await expect(other.locator('main')).toBeVisible();
  expect(sql('SELECT 1 FROM review_log WHERE user_id = ?', account.id)).toHaveLength(1);
});

test('four buttons when the setting asks for them', async ({ page, seed, account }) => {
  await threeCards(seed);
  sql('UPDATE users SET four_buttons = 1 WHERE id = ?', account.id);
  await page.goto('/study');
  await showAnswer(page).click();
  const names = await answers(page).getByRole('button').allInnerTexts();
  expect(names.map((n) => n.split(/\s/)[0])).toEqual(['Again', 'Hard', 'Good', 'Easy']);
  await page.keyboard.press('4');
  await expect(back(page)).toBeHidden();
  expect(sql<{ rating: number }>('SELECT rating FROM review_log WHERE user_id = ?', account.id)[0].rating).toBe(4);
});

test.describe('without JavaScript', () => {
  test.use({ javaScriptEnabled: false });

  test('studying still works with plain links and forms', async ({ page, seed }) => {
    await threeCards(seed);
    await page.goto('/study');
    await expect(back(page)).toBeHidden();
    await showAnswer(page).click();
    await expect(back(page)).toBeVisible();
    await answers(page).getByRole('button', { name: /good/i }).click();
    await expect(count(page)).toHaveText('2 / 3');
    await page.getByRole('button', { name: 'Undo', exact: true }).click();
    await expect(back(page)).toBeVisible();
  });
});

/** Pretend the tab went to the background, or came back. */
async function setHidden(page: Page, hidden: boolean) {
  await page.evaluate((h) => {
    Object.defineProperty(document, 'hidden', { value: h, configurable: true });
    document.dispatchEvent(new Event('visibilitychange'));
  }, hidden);
}

type Timing = { front: string; think_ms: number | null; answer_ms: number | null; away_ms: number | null; paused_ms: number | null; input: string | null };
const timings = (user: number) =>
  sql<Timing>(
    `SELECT c.front, r.think_ms, r.answer_ms, r.away_ms, r.paused_ms, r.input FROM review_log r
     JOIN cards c ON c.id = r.card_id WHERE r.user_id = ? ORDER BY r.id`,
    user,
  );
const near = (got: number | null, want: number) => expect(Math.abs((got ?? -1e9) - want)).toBeLessThanOrEqual(50);

test('each answer carries its timing, and time in another tab is kept apart', async ({ page, seed, account }) => {
  const deck = await seed.deck('One');
  await seed.cards(deck, [['el perro', 'the dog'], ['el gato', 'the cat']]);
  seed.looked(deck);
  // Time stands still and moves only when the test says so.
  const start = new Date('2026-11-20T10:00:00Z');
  await page.clock.install({ time: start });
  await page.clock.pauseAt(start);
  await page.goto('/study');
  await expect(front(page)).toBeVisible();
  const first = (await front(page).innerText()).trim();

  // By keys: 2 s to recall, then 0.5 s on the back, 3 s away, 0.3 s more.
  await page.clock.runFor(2000);
  await page.keyboard.press(' ');
  await expect(back(page)).toBeVisible();
  await page.clock.runFor(500);
  await setHidden(page, true);
  await page.clock.runFor(3000);
  await setHidden(page, false);
  await page.clock.runFor(300);
  await page.keyboard.press('3');
  await expect(front(page)).not.toHaveText(first);

  // By mouse: 1.2 s, then 0.7 s.
  await page.clock.runFor(1200);
  await showAnswer(page).click();
  await page.clock.runFor(700);
  await answers(page).getByRole('button', { name: /good/i }).click();
  // The timing lands just after the review row itself.
  await expect.poll(() => timings(account.id).filter((t) => t.input !== null).length).toBe(2);

  const [a, b] = timings(account.id);
  near(a.think_ms, 2000);
  near(a.answer_ms, 800);
  near(a.away_ms, 3000);
  expect(a.input).toBe('key');
  near(b.think_ms, 1200);
  near(b.answer_ms, 700);
  expect(b.away_ms).toBe(0);
  expect(b.input).toMatch(/^(mouse|touch)$/);
});

test('a pause covers the card, and its time is kept apart', async ({ page, seed, account }) => {
  const deck = await seed.deck('One');
  await seed.cards(deck, [['el perro', 'the dog']]);
  seed.looked(deck);
  const start = new Date('2026-11-20T10:00:00Z');
  await page.clock.install({ time: start });
  await page.clock.pauseAt(start);
  await page.goto('/study');
  await expect(front(page)).toBeVisible();
  const pauseButton = page.getByRole('button', { name: 'Pause' });

  await page.clock.runFor(1000);
  await pauseButton.click();
  await expect(page.locator('main .pause-cover')).toBeVisible();
  await expect(front(page)).toBeHidden();
  // Keys don't reach the card while it waits.
  await page.keyboard.press('3');
  await page.keyboard.press(' ');
  await expect(page.locator('main .pause-cover')).toBeHidden();
  // Space resumed it; the answer is still hidden.
  await expect(back(page)).toBeHidden();
  await expect(front(page)).toBeVisible();

  // The same with the key, a minute long, after 0.5 s more of thinking.
  await page.clock.runFor(500);
  await page.keyboard.press('p');
  await expect(page.locator('main .pause-cover')).toBeVisible();
  await page.clock.runFor(60_000);
  await page.getByRole('button', { name: 'Resume' }).click();
  await page.clock.runFor(300);
  await page.keyboard.press(' ');
  await expect(back(page)).toBeVisible();
  await page.clock.runFor(400);
  await page.keyboard.press('3');

  await expect.poll(() => timings(account.id).filter((t) => t.input !== null).length).toBe(1);
  const [t] = timings(account.id);
  near(t.think_ms, 1800);
  near(t.answer_ms, 400);
  near(t.paused_ms, 60_000);
  expect(t.away_ms).toBe(0);
});

test('the count swaps to cards left on click, and stays that way', async ({ page, seed }) => {
  await threeCards(seed);
  await page.goto('/study');
  const foot = page.locator('main .study-meta .count');
  await expect(foot).toHaveText('1 / 3', { useInnerText: true });
  await foot.click();
  await expect(foot).toHaveText('3 cards left', { useInnerText: true });
  // Kept across answers (no reload) and across page loads.
  await showAnswer(page).click();
  await answers(page).getByRole('button', { name: /good/i }).click();
  await expect(foot).toHaveText('2 cards left', { useInnerText: true });
  await page.reload();
  await expect(foot).toHaveText('2 cards left', { useInnerText: true });
  // Space still shows the answer, not the count again.
  await page.keyboard.press('Space');
  await expect(back(page)).toBeVisible();
  await foot.click();
  await expect(foot).toHaveText('2 / 3', { useInnerText: true });
});

test('N opens a scratchpad popup whose notes go nowhere', async ({ page, seed, account }) => {
  await threeCards(seed);
  const sent: string[] = [];
  page.on('request', (r) => sent.push(`${r.url()} ${r.postData() ?? ''}`));
  await page.goto('/study');
  await expect(front(page)).toBeVisible();
  const first = (await front(page).innerText()).trim();
  const sheet = page.locator('main #scratchpad');
  const pad = page.getByRole('textbox', { name: 'Scratchpad' });
  const toggle = page.getByRole('button', { name: 'Scratchpad' });
  await expect(sheet).toBeHidden();
  // Its control is one of the faint tools, drawn exactly like Pause.
  const look = (el: Element) => {
    const s = getComputedStyle(el);
    return [s.color, s.fontFamily, s.fontSize, s.fontWeight, s.minHeight, s.textDecorationLine, s.backgroundColor, s.borderStyle].join('|');
  };
  expect(await toggle.evaluate(look)).toBe(await page.getByRole('button', { name: 'Pause' }).evaluate(look));

  // N opens it with the cursor inside; keys typed there stay there.
  await page.keyboard.press('n');
  await expect(sheet).toBeVisible();
  await expect(pad).toBeFocused();
  await page.keyboard.type('perro 3 dog ');
  await page.keyboard.press('Enter');
  await page.keyboard.type('n?');
  await expect(pad).toHaveValue('perro 3 dog \nn?');
  await expect(back(page)).toBeHidden();
  await expect(page.locator('#keys')).toBeHidden();
  // The card stays in plain view.
  await expect(front(page)).toBeInViewport();

  // Esc closes it; the notes wait there for this card, and keys work again.
  await page.keyboard.press('Escape');
  await expect(sheet).toBeHidden();
  await page.keyboard.press('n');
  await expect(pad).toHaveValue('perro 3 dog \nn?');
  await expect(pad).toBeFocused();
  await page.keyboard.press('Escape');
  await page.keyboard.press(' ');
  await expect(back(page)).toBeVisible();
  await page.keyboard.press('3');
  await expect(front(page)).not.toHaveText(first);

  // The next card starts with an empty pad; the control opens and closes it.
  await toggle.click();
  await expect(pad).toBeFocused();
  await expect(pad).toHaveValue('');
  await page.keyboard.type('gato');
  await toggle.click();
  await expect(sheet).toBeHidden();

  // Never sent, never stored, not even by the browser across a reload.
  expect(sent.filter((s) => /perro 3 dog|gato/.test(s))).toEqual([]);
  const stored = await page.evaluate(() => JSON.stringify({ ...localStorage }) + JSON.stringify({ ...sessionStorage }));
  expect(stored).not.toMatch(/perro|gato/);
  const box = page.locator('main #scratchpad textarea');
  await expect(box).toHaveAttribute('autocomplete', 'off');
  expect(await box.evaluate((el) => el.closest('form'))).toBeNull();
  await page.reload();
  await toggle.click();
  await expect(pad).toHaveValue('');
  expect(sql(`SELECT COUNT(*) AS n FROM review_log WHERE user_id = ?`, account.id)[0]).toEqual({ n: 1 });
});

test.describe('without JavaScript', () => {
  test.use({ javaScriptEnabled: false });
  test('the scratchpad still opens and closes', async ({ page, seed }) => {
    await threeCards(seed);
    await page.goto('/study');
    const toggle = page.getByRole('button', { name: 'Scratchpad' });
    await toggle.click();
    await expect(page.getByRole('textbox', { name: 'Scratchpad' })).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(page.locator('main #scratchpad')).toBeHidden();
  });
});

test('with the sure check, S is still Sure and N the scratchpad', async ({ page, seed, account }) => {
  const deck = await seed.deck('Sure');
  const id = await seed.card(deck, 'q', 'a');
  sql('UPDATE cards SET state = 2, stability = 5, difficulty = 5, reps = 3, last_review = unixepoch() - 20 * 86400, due = unixepoch() - 86400 WHERE id = ?', id);
  sql('UPDATE users SET confidence_check = 1 WHERE id = ?', account.id);
  await page.goto('/study');
  await expect(page.locator('main .sure-ask')).toBeVisible();
  await page.keyboard.press('n');
  await expect(page.getByRole('textbox', { name: 'Scratchpad' })).toBeFocused();
  await page.keyboard.press('Escape');
  await page.keyboard.press('s');
  await expect(back(page)).toBeVisible();
});

test('a new card comes first with its answer, and Got it rates nothing', async ({ page, seed, account }) => {
  const deck = await seed.deck('Fresh');
  await seed.cards(deck, [['el perro', 'the dog'], ['el gato', 'the cat']]);
  await page.goto('/study');
  await markWindow(page);
  const gotIt = page.locator('main .study.first-look').getByRole('button', { name: /got it/i });

  // Front and back at once, one button, no ratings.
  await expect(back(page)).toBeVisible();
  await expect(showAnswer(page)).toHaveCount(0);
  await expect(page.locator('main .study button[name=rating]')).toHaveCount(0);
  const first = (await front(page).innerText()).trim();
  await gotIt.click();

  // Enter presses Got it as well.
  await expect(front(page)).not.toHaveText(first);
  await expect(back(page)).toBeVisible();
  await page.keyboard.press('Enter');

  // Then each comes back for its first test: the front alone.
  await expect(page.locator('main .study.first-look')).toHaveCount(0);
  await expect(back(page)).toBeHidden();
  await expect(showAnswer(page)).toBeVisible();
  await expectSameWindow(page);
  expect(sql('SELECT 1 FROM review_log WHERE user_id = ?', account.id)).toHaveLength(0);

  // The first test is rated from new.
  await page.keyboard.press(' ');
  await page.keyboard.press(' ');
  await expect.poll(() => sql<{ state_before: number }>('SELECT state_before FROM review_log WHERE user_id = ?', account.id)).toEqual([{ state_before: 0 }]);
});

test('a cloze\'s first look shows every part, none to tap', async ({ page, seed }) => {
  const deck = await seed.deck('Lists');
  await seed.card(deck, 'Primary colours', '- {{red}}\n- {{yellow}}\n- {{blue}}');
  await page.goto('/study');
  await expect(page.locator('main .study.first-look .face.back li')).toHaveCount(3);
  await expect(page.locator('main .study input[type=checkbox]')).toHaveCount(0);
  await page.keyboard.press(' ');
  await expect(page.locator('main form.list-answer')).toBeVisible();
});

test("today's bar spans the column and fills by the share answered", async ({ page, seed }) => {
  const deck = await seed.deck('Bar');
  await seed.cards(deck, [['a', '1'], ['b', '2'], ['c', '3'], ['d', '4']]);
  seed.looked(deck);
  await page.goto('/study');
  const bar = page.locator('main .study-top .progress');
  const fill = bar.locator('.bar');
  const share = async () => {
    const [outer, inner] = await Promise.all([bar.boundingBox(), fill.boundingBox()]);
    return (inner?.width ?? 0) / (outer?.width ?? 1);
  };
  // The bar is as wide as the column; the card and its buttons are narrower.
  const column = await page.locator('main').evaluate((m) => {
    const s = getComputedStyle(m);
    return m.clientWidth - parseFloat(s.paddingLeft) - parseFloat(s.paddingRight);
  });
  expect((await bar.boundingBox())?.width).toBeCloseTo(column, 0);
  const card = (await page.locator('main .study .card-area').boundingBox())?.width ?? 0;
  expect(card).toBeLessThanOrEqual(Math.min(608, column) + 0.5);

  // Every answer moves the bar by the same step: exactly one card's share.
  expect(await share()).toBeCloseTo(0, 2);
  for (let i = 1; i <= 3; i++) {
    await showAnswer(page).click();
    await answers(page).getByRole('button', { name: /good/i }).click();
    await expect(count(page)).toHaveText(`${i + 1} / 4`);
    expect(await share()).toBeCloseTo(i / 4, 2);
  }
});

test('the name at the top of the study page goes home', async ({ page, seed }) => {
  await threeCards(seed);
  await page.goto('/study');
  await page.locator('main .study-top a.home').click();
  await expect(page).toHaveURL(/\/$/);
  await expect(page.locator('nav.top')).toBeVisible();
});

test('only what follows the first --- is muted, lists stay plain', async ({ page, seed }) => {
  const deck = await seed.deck('Grammar');
  await seed.cards(deck, [['Lexical aspect?', 'The built-in meaning\n- of the verb\n- of its phrase\n---\nWhy it matters\n\nMore of the aside']]);
  seed.looked(deck);
  await page.goto('/study');
  await showAnswer(page).click();
  const style = (text: string) =>
    back(page).getByText(text, { exact: true }).evaluate((e) => {
      const s = getComputedStyle(e);
      return { color: s.color, size: parseFloat(s.fontSize) };
    });
  const lead = await style('The built-in meaning');
  // The list right under the text is plain card text, not an aside.
  expect(await style('of the verb')).toEqual(lead);
  expect(await style('of its phrase')).toEqual(lead);
  await expect(back(page).locator('.md > hr')).toHaveCount(1);
  await expect(back(page).locator('h2')).toHaveCount(0);
  for (const aside of ['Why it matters', 'More of the aside']) {
    const s = await style(aside);
    expect(s.color).not.toBe(lead.color);
    expect(s.size).toBeLessThan(lead.size);
  }
});
