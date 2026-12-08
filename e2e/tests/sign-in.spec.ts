// Signing in: a logged-out visitor is sent to the login form and comes
// back to the page they asked for.
import { test, expect } from '../support/fixtures.ts';

test('a logged-out deep link goes through the login and back', async ({ browser, seed, account }) => {
  const deck = await seed.deck('Deep link');
  const context = await browser.newContext();
  const page = await context.newPage();
  await page.goto(`/decks/${deck}`);
  await expect(page).toHaveURL(/\/login/);
  await page.locator('input[name=username]').fill(account.handle);
  await page.locator('input[name=password]').fill(account.password);
  await page.getByRole('button', { name: 'Log in' }).click();
  await expect(page).toHaveURL(`/decks/${deck}`);
  await expect(page.locator('main')).toContainText('Deep link');
  await context.close();
});
