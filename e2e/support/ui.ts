// Small helpers for parts of the UI.
import type { Page, Locator } from '@playwright/test';

/** The flash message at the top of a page. */
export function flash(page: Page): Locator {
  return page.locator('p.notice[role=status]').first();
}

/**
 * Type a deck name. With JavaScript a name with "::" becomes chips (the
 * desktop path field); the real field still gets "A::B".
 */
export async function fillDeckName(form: Locator, name: string) {
  const typed = form.locator('input.path-input');
  if (await typed.count()) {
    await typed.fill(name);
    await typed.blur();
  } else {
    await form.locator('input[name=name], input[name=new_deck]').fill(name);
  }
}
