// Questions and their tags: writing them through the forms, then a tag's
// page and a question's own page.
import { test, expect, sql } from '../support/fixtures.ts';
import { flash } from '../support/ui.ts';

const tagsOf = (account: { id: number }) =>
  sql<{ front: string; tag: string }>(
    'SELECT c.front, t.tag FROM cards c JOIN card_tags t ON t.card_id = c.id WHERE c.user_id = ? ORDER BY c.id, t.tag',
    account.id,
  );

test('a question carries the tags written with it, and the next starts with none', async ({ page, account }) => {
  await page.goto('/cards/new');
  await page.getByLabel('Add a tag').fill('Languages/Spanish');
  await page.keyboard.press('Enter');
  await expect(page.locator('.tag-chips')).toHaveText(/languages\/spanish/);
  await page.locator('#front').fill('el perro');
  await page.locator('#back').fill('the dog');
  await page.getByRole('button', { name: /add question/i }).click();
  await expect(flash(page)).toHaveText('Question added.');
  // Ready for the next one: empty sides, no tags.
  await expect(page.locator('#front')).toHaveValue('');
  await expect(page.locator('.tag-chips li')).toHaveCount(0);
  await page.locator('#front').fill('el gato');
  await page.locator('#back').fill('the cat');
  await page.getByRole('button', { name: /add question/i }).click();
  await expect(flash(page)).toHaveText('Question added.');
  expect(tagsOf(account)).toEqual([{ front: 'el perro', tag: 'languages/spanish' }]);
});

test('a tag page: find a question, tag it, edit it, delete it', async ({ page, seed, account }) => {
  const [hastings] = await seed.cards('history', [['Hastings', '1066'], ['Waterloo', '1815'], ['Agincourt', '1415']]);

  await page.goto('/library');
  await page.getByRole('navigation', { name: 'Tags' }).getByRole('link', { name: 'history' }).click();
  await page.getByRole('link', { name: 'Tag settings' }).click();
  await expect(page).toHaveURL('/tags/history');
  await expect(page.locator('main ul.cards a.row')).toHaveCount(3);
  await page.locator('main input[name=q]').fill('hast');
  await page.locator('main input[name=q]').press('Enter');
  await expect(page.locator('main ul.cards a.row')).toHaveCount(1);

  // Its own page sets its own tags.
  await page.locator(`main a.row[href="/cards/${hastings}"]`).click();
  await page.getByLabel('Add a tag').fill('battles');
  await page.keyboard.press('Enter');
  await page.getByRole('button', { name: 'Save tags' }).click();
  await expect(flash(page)).toHaveText('Tags saved.');
  expect(tagsOf(account).filter((r) => r.front === 'Hastings')).toEqual([
    { front: 'Hastings', tag: 'battles' },
    { front: 'Hastings', tag: 'history' },
  ]);

  await page.getByRole('link', { name: 'Edit', exact: true }).click();
  await page.locator('#back').fill('1066, 14 October');
  await page.getByRole('button', { name: /^save/i }).click();
  expect(sql('SELECT back FROM cards WHERE id = ?', hastings)).toEqual([{ back: '1066, 14 October' }]);

  await page.goto(`/cards/${hastings}`);
  await page.locator('main').getByRole('button', { name: 'Delete', exact: true }).click();
  await expect(page).toHaveURL('/library');
  await page.goto('/tags/history');
  await expect(page.locator('main ul.cards a.row')).toHaveCount(2);
});
