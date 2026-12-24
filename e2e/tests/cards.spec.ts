// Namespaces and questions: making them through the forms, then a
// namespace's page and a question's own page.
import { test, expect, sql } from '../support/fixtures.ts';
import { flash } from '../support/ui.ts';

test('a namespace comes into being with its first question', async ({ page, account }) => {
  await page.goto('/cards/new');
  await page.locator('input[name=namespace]').fill('Languages :: Spanish');
  await page.locator('#front').fill('el perro');
  await page.locator('#back').fill('the dog');
  await page.getByRole('button', { name: /add question/i }).click();
  await expect(flash(page)).toHaveText('Question added to the new namespace Languages › Spanish.');
  // Ready for the next one: same namespace, empty sides.
  await expect(page.locator('#front')).toHaveValue('');
  await expect(page.locator('input[name=namespace]')).toHaveValue('Languages::Spanish');
  await page.locator('#front').fill('el gato');
  await page.locator('#back').fill('the cat');
  await page.getByRole('button', { name: /add question/i }).click();
  await expect(flash(page)).toHaveText('Question added.');
  expect(
    sql('SELECT d.name, c.front FROM cards c JOIN decks d ON d.id = c.deck_id WHERE c.user_id = ? ORDER BY c.id', account.id),
  ).toEqual([{ name: 'Languages::Spanish', front: 'el perro' }, { name: 'Languages::Spanish', front: 'el gato' }]);
});

test('deck page: find a card, edit it, delete it', async ({ page, seed }) => {
  const deck = await seed.deck('History');
  const [hastings] = await seed.cards(deck, [['Hastings', '1066'], ['Waterloo', '1815'], ['Agincourt', '1415']]);

  await page.goto('/');
  await page.locator('main').getByRole('link', { name: 'History' }).first().click();
  await expect(page).toHaveURL(`/decks/${deck}`);
  await expect(page.locator('main a.row')).toHaveCount(3);
  await page.locator('main input[name=q]').fill('hast');
  await page.locator('main input[name=q]').press('Enter');
  await expect(page.locator('main a.row')).toHaveCount(1);

  await page.locator(`main a.row[href="/cards/${hastings}"]`).click();
  await page.getByRole('link', { name: 'Edit', exact: true }).click();
  await page.locator('#back').fill('1066, 14 October');
  await page.getByRole('button', { name: /^save/i }).click();
  expect(sql('SELECT back FROM cards WHERE id = ?', hastings)).toEqual([{ back: '1066, 14 October' }]);

  await page.goto(`/cards/${hastings}`);
  await page.locator('main').getByRole('button', { name: 'Delete', exact: true }).click();
  await expect(page).toHaveURL(new RegExp(`/decks/${deck}`));
  await expect(page.locator('main a.row')).toHaveCount(2);
});
