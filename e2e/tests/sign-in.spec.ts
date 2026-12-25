// Signing in: a logged-out visitor is sent to the login form and comes
// back to the page they asked for.
import { test, expect } from '../support/fixtures.ts';

test('a logged-out deep link goes through the login and back', async ({ browser, seed, account }) => {
  await seed.card('deep-link', 'Where does it go?', 'Back here');
  const context = await browser.newContext();
  const page = await context.newPage();
  await page.goto('/tags/deep-link');
  await expect(page).toHaveURL(/\/login/);
  await page.locator('input[name=username]').fill(account.handle);
  await page.locator('input[name=password]').fill(account.password);
  await page.getByRole('button', { name: 'Log in' }).click();
  await expect(page).toHaveURL('/tags/deep-link');
  await expect(page.locator('main')).toContainText('Where does it go?');
  await context.close();
});
