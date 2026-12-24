// Test fixtures: a fresh account per test, logged in, plus helpers that
// set up data the quick way.
import { execFileSync } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { DatabaseSync } from 'node:sqlite';
import path from 'node:path';
import { test as base, expect, type Browser, type Page, type APIRequestContext, type BrowserContext } from '@playwright/test';
import { binary, dataDir } from './env.ts';
import { steadyFirstLoad } from './first-load.ts';

export { expect };

export interface Account {
  id: number;
  name: string;
  handle: string;
  password: string;
}

/** Run the server's command line on the test data folder. */
export function cli(...args: string[]): string {
  return execFileSync(binary, args, {
    env: { ...process.env, AINKI_DATA_DIR: dataDir, AINKI_TIMEZONE: 'Europe/Berlin', RUST_LOG: 'error' },
    encoding: 'utf8',
  });
}

/** Run SQL on the server's database: for time travel and quick setup. */
export function sql<T = Record<string, unknown>>(query: string, ...params: (string | number | null)[]): T[] {
  const db = new DatabaseSync(path.join(dataDir, 'ainki.db'));
  try {
    db.exec('PRAGMA busy_timeout = 10000');
    const stmt = db.prepare(query);
    if (/^\s*(select|with)\b/i.test(query) || /\breturning\b/i.test(query)) {
      return stmt.all(...params) as T[];
    }
    stmt.run(...params);
    return [];
  } finally {
    db.close();
  }
}

export function makeAccount(prefix = 'user', options: { admin?: boolean; ageDays?: number } = {}): Account {
  const name = `${prefix}${randomBytes(4).toString('hex')}`;
  const password = 'correct horse battery';
  const out = cli(options.admin ? 'create-admin' : 'create-user', name, password);
  const handle = /created (?:admin )?(\S+)/.exec(out)?.[1]?.replace(/;$/, '');
  if (!handle) throw new Error(`create-user said: ${out}`);
  const [{ id }] = sql<{ id: number }>('SELECT id FROM users WHERE username = ?', name);
  if (options.ageDays) sql('UPDATE users SET created_at = created_at - ? WHERE id = ?', options.ageDays * 86_400, id);
  return { id, name, handle, password };
}

/** Log a browser context in without the login page (that has its own tests). */
export async function logIn(request: APIRequestContext, account: Account): Promise<void> {
  const res = await request.post('/login', {
    form: { username: account.handle, password: account.password },
    maxRedirects: 0,
  });
  expect(res.status(), 'login answers with a redirect').toBe(303);
}

/** Quick data: questions through the website's own forms. */
export class Seed {
  constructor(
    private readonly request: APIRequestContext,
    private readonly account: Account,
    private readonly context?: BrowserContext,
  ) {}

  /** The forms leave a flash message ("Card added.") for the next page. */
  private async forgetFlash() {
    await this.context?.clearCookies({ name: 'ainki_flash' });
  }

  /** A namespace, as if a question had been written into it before. */
  async deck(name: string): Promise<number> {
    const [{ id }] = sql<{ id: number }>(
      `INSERT INTO decks (user_id, name, description, preset_id, created_at)
       VALUES (?, ?, '', (SELECT id FROM presets WHERE user_id = ? ORDER BY id LIMIT 1), unixepoch())
       RETURNING id`,
      this.account.id,
      name,
      this.account.id,
    );
    return id;
  }

  async card(deckId: number, front: string, back: string, extra: Record<string, string> = {}): Promise<number> {
    const [{ name }] = sql<{ name: string }>('SELECT name FROM decks WHERE id = ?', deckId);
    const res = await this.request.post('/cards/new', {
      multipart: { namespace: name, front, back, ...extra },
      maxRedirects: 0,
    });
    expect(res.status(), `card ${front} created`).toBe(303);
    await this.forgetFlash();
    const [{ id }] = sql<{ id: number }>(
      'SELECT id FROM cards WHERE deck_id = ? AND front = ? ORDER BY id DESC LIMIT 1',
      deckId,
      front,
    );
    return id;
  }

  /**
   * Give a deck's new cards their first look (front and answer with "Got
   * it") as if yesterday, so studying starts with the front alone.
   */
  looked(deckId: number) {
    sql('UPDATE cards SET first_look_at = unixepoch() - 86400, due = 0 WHERE deck_id = ? AND state = 0', deckId);
  }

  async cards(deckId: number, pairs: [string, string][]): Promise<number[]> {
    const ids = [];
    for (const [f, b] of pairs) ids.push(await this.card(deckId, f, b));
    return ids;
  }
}

/** Errors the page threw or logged: every test fails on any of them. */
const ABORTED_FONT = /downloadable font: download failed .*status=2152398850\b/;

function watchErrors(page: Page, errors: string[]) {
  page.on('pageerror', (e) => errors.push(`pageerror: ${e.message}`));
  page.on('console', (m) => {
    // Firefox reports a font download cut off because its document went
    // away (a page left) as an error with status
    // NS_BINDING_ABORTED (2152398850). Nothing failed; a font that really
    // fails to load still shows up with another status.
    if (m.type() === 'error' && !ABORTED_FONT.test(m.text())) errors.push(`console: ${m.text()}`);
  });
}

type Fixtures = {
  account: Account;
  seed: Seed;
  pageErrors: string[];
};

export const test = base.extend<Fixtures, { browser: Browser }>({
  // Every page, including those of contexts a test makes itself, gets its
  // first load guarded against Firefox losing it (see first-load.ts).
  browser: [
    async ({ browser }, use) => {
      const newContext = browser.newContext.bind(browser);
      browser.newContext = async (options) => {
        const context = await newContext(options);
        context.on('page', steadyFirstLoad);
        return context;
      };
      await use(browser);
    },
    { scope: 'worker' },
  ],
  context: async ({ context }, use) => {
    context.on('page', steadyFirstLoad);
    await use(context);
  },
  // Every test starts logged in; logged-out pages use a new context.
  account: [
    async ({ page }, use) => {
      const account = makeAccount('user');
      await logIn(page.request, account);
      await use(account);
    },
    { auto: true },
  ],
  seed: async ({ page, account }, use) => {
    await use(new Seed(page.request, account, page.context()));
  },
  pageErrors: [
    async ({ page }, use) => {
      const errors: string[] = [];
      watchErrors(page, errors);
      await use(errors);
      expect(errors, 'no script errors on the page').toEqual([]);
    },
    { auto: true },
  ],
});
