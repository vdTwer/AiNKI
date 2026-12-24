// Small helpers for parts of the UI.
import type { Page, Locator } from '@playwright/test';

/** The flash message at the top of a page. */
export function flash(page: Page): Locator {
  return page.locator('p.notice[role=status]').first();
}
