// Docs: writing one in the editor, with a link completed from the titles,
// a tag and a question, saved on its own, and rendered again after a reload.
import { test, expect, sql } from '../support/fixtures.ts';

test('a doc is written, linked and saved as you type', async ({ page, seed, account }) => {
  const deck = await seed.deck('Biology');
  await page.goto(`/docs/new?deck=${deck}&title=ATP`);
  await page.getByRole('button', { name: 'Make the doc' }).click();
  await expect(page.locator('.cm-editor')).toBeVisible();

  await page.goto(`/docs/new?deck=${deck}`);
  await page.locator('input[name=title]').fill('Cells');
  await page.getByRole('button', { name: 'Make the doc' }).click();
  const editor = page.locator('.cm-content');
  await editor.click();
  await page.keyboard.type('# Cells\n\nEnergy comes from [[at');
  await expect(page.locator('.cm-tooltip-autocomplete')).toContainText('ATP');
  // CodeMirror ignores Enter for 75 ms after the list opens (its
  // interactionDelay), so a key pressed at once would break the line.
  await page.waitForTimeout(150);
  await page.keyboard.press('Enter');
  await expect(page.locator('.doc-status')).toHaveText('Saved');
  await expect.poll(() => sql('SELECT body FROM docs WHERE user_id = ? AND title = ?', account.id, 'Cells')).toEqual([
    { body: '# Cells\n\nEnergy comes from [[ATP]]' },
  ]);
  // Tags are the doc's own, set under the title.
  await page.getByLabel('Add a tag').fill('Energy');
  await page.keyboard.press('Enter');
  await expect(page.locator('.tag-chips')).toHaveText(/energy/);
  await expect(page.locator('.doc-status')).toHaveText('Saved');
  expect(sql("SELECT tag FROM doc_tags JOIN docs ON docs.id = doc_id WHERE docs.user_id = ? AND title = 'Cells'", account.id)).toEqual([{ tag: 'energy' }]);

  // Ctrl+Q makes a line a question; its answer makes it a card.
  await editor.click();
  await page.keyboard.press('Control+End');
  await page.keyboard.type('\n\nWhy ATP?');
  await page.keyboard.press('Control+q');
  await page.keyboard.type('It carries energy.');
  await expect(page.locator('.doc-status')).toHaveText('Saved');
  await expect.poll(() => sql('SELECT front, back FROM cards WHERE user_id = ?', account.id)).toEqual([
    { front: 'Why ATP?', back: 'It carries energy.' },
  ]);

  // Away from the editor every block is rendered; the link leads to ATP.
  await page.reload();
  await expect(page.locator('.doc-block h1')).toHaveText('Cells');
  await page.locator('.doc-block a.doc-link', { hasText: 'ATP' }).click();
  await expect(page.locator('input[name=title]')).toHaveValue('ATP');
  await page.getByText('More', { exact: true }).click();
  await expect(page.locator('.doc-linked')).toContainText('Cells');
});
