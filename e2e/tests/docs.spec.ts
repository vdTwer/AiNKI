// Docs: writing one in the editor, with a link completed from the titles,
// a tag and a question, saved on its own, and rendered again after a reload
// (a question folds there).
import { test, expect, sql } from '../support/fixtures.ts';

test('a doc is written, linked and saved as you type', async ({ page, account }) => {
  // A link to a doc not made yet makes it.
  await page.goto('/docs/new?title=ATP');
  await expect(page.locator('.cm-editor')).toBeVisible();
  await expect(page.locator('input[name=title]')).toHaveValue('ATP');

  // New doc makes one at once, its title ready to type over.
  await page.goto('/library');
  await page.getByRole('link', { name: 'New doc' }).click();
  const title = page.locator('input[name=title]');
  await expect(title).toBeFocused();
  await expect(title).toHaveValue('Untitled');
  await page.keyboard.type('Cells');
  await page.keyboard.press('Enter');
  await expect.poll(() => sql('SELECT title FROM docs WHERE user_id = ? AND title = ?', account.id, 'Cells')).toEqual([{ title: 'Cells' }]);
  await expect(title).toHaveValue('Cells');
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

  // Alt+Q makes a line a question; its answer makes it a card, with tags
  // of its own (none), not the doc's.
  await editor.click();
  await page.keyboard.press('Control+End');
  await page.keyboard.type('\n\nWhy ATP?');
  await page.keyboard.press('Alt+q');
  // A space at the end of a line keeps its block open for writing.
  await page.keyboard.type('It carries energy. ');
  await expect(page.locator('.doc-block .doc-q')).toHaveCount(0);
  await expect(page.locator('.doc-status')).toHaveText('Saved');
  await expect.poll(() => sql('SELECT front, back FROM cards WHERE user_id = ?', account.id)).toEqual([
    { front: 'Why ATP?', back: 'It carries energy.' },
  ]);
  expect(sql('SELECT tag FROM card_tags JOIN cards ON cards.id = card_id WHERE cards.user_id = ?', account.id)).toEqual([]);

  // Away from the editor every block is rendered; the link leads to ATP.
  await page.reload();
  await expect(page.locator('.doc-block h1')).toHaveText('Cells');
  // A question folds at its chevron, without opening for writing, and
  // stays folded: the fold is written into the doc.
  const question = page.locator('.doc-block details.doc-q');
  await question.locator('.doc-q-fold').click();
  await expect(question).not.toHaveAttribute('open');
  await expect(page.locator('.cm-line', { hasText: '[!question]' })).toHaveCount(0);
  await expect.poll(() => sql('SELECT body FROM docs WHERE user_id = ? AND title = ?', account.id, 'Cells')).toEqual([
    { body: '# Cells\n\nEnergy comes from [[ATP]]\n\n> [!question]- Why ATP?\n> It carries energy. ' },
  ]);
  await page.reload();
  await expect(question).not.toHaveAttribute('open');
  await page.locator('.doc-block a.doc-link', { hasText: 'ATP' }).click();
  await expect(page.locator('input[name=title]')).toHaveValue('ATP');
  await page.getByText('More', { exact: true }).click();
  await expect(page.locator('.doc-linked')).toContainText('Cells');
});
