# Where things are

AiNKI is one Rust binary. `src/service/` holds everything a user can do; the website and the MCP server are thin layers over it. It is a Cargo workspace: the server (the root package), `core/` (`ainki-core`, what the server and the doc editor share) and `core-wasm/` (that core as WebAssembly for the editor).

## Server

- `src/main.rs`: configuration from the environment, the admin commands, startup.
- `src/service/`: everything a user can do, one file per area (tags, questions, docs, open questions, studying, stats, settings), each with its types.
- `src/scheduler.rs`: the card lifecycle around FSRS (learning steps, day boundaries, fuzz, exam caps).
- `src/tuning.rs`: the optimizer, the monthly run, workload simulation and calibration.
- `src/cloze.rs`: clozes, learned part by part (and how older multicards became clozes).
- `src/study.rs`: quiet hours, breaks, catch-up mode and the sure check.
- `src/breaks.rs`: when a study break is due, learned from each user's own rhythm.
- `src/outlook.rs`: the coming week's forecast: how many cards each day will ask for.
- `src/coach.rs`: the card coach (leeches, split hints, near duplicates, splitting).
- `src/advice.rs`: the home and Stats coach, static rules over a snapshot of numbers.
- `src/insight.rs`: the week and retention per tag.
- `src/share.rs`: sharing a tag's questions and docs.
- `src/tags.rs`: the one-time step from namespaces to tags during the upgrade (each namespace becomes a tag, doc titles made unique, links rewritten).
- `src/invites.rs`: invitations and the admin panel.
- `src/auth.rs`: accounts, browser sessions, API tokens and access control.
- `src/oauth.rs`: the OAuth 2.1 authorization server for MCP clients.
- `src/mcp.rs`: the MCP server (rmcp, Streamable HTTP, stateless).
- `src/web/mod.rs`: the website's routes and shared plumbing (layout, forms, flash messages), rendered on the server with maud.
- `src/web/pages/*.rs`: one file per area of the site: home, study, library, tags, cards, coach, stats, settings and the rest.
- `src/fuzzy.rs`: fuzzy matching for the quick find.
- `src/security.rs`: rate limiting, security headers, Origin checks, flash messages.
- `core/src/markdown.rs`: card Markdown, with raw HTML escaped and the output sanitized.
- `core/src/tag.rs`: what a tag is (lower case, letters, digits, `_`, `-` and `/`, at most 200 characters), a set of tags, and which tags nest under which.
- `core/src/doc.rs`: docs: `[[links]]` and how they resolve (by title, which is unique per account), questions (`> [!question]` callouts) and the passage each comes from, top-level blocks, rendering block by block, rewriting links after a rename.
- `src/service/question.rs`: a doc's questions kept in step with its cards and open questions: matched by question, then answer, then place on every save; a card's edit, move or delete written back into its doc.
- `src/service/open.rs`: open questions: asking, answering (a card, written into its doc), dropping, and the ranking of which to offer next (ready when two days old and at least half the questions near it are solid; none waits more than 30 days).
- `src/service/tag.rs`: tags on questions, open questions and docs: listing, setting, renaming, pausing and removing them.
- `src/service/doc.rs`: docs, their links (rebuilt from the text) and their own tag sets kept in tables beside them, backlinks, and links that follow a renamed doc.
- `src/format.rs`: how numbers, intervals and dates are written, everywhere.
- `src/num.rs`: every numeric conversion, named and checked, so no `as` cast hides a wrap.
- `src/import.rs`: Anki and CSV import, CSV export.
- `src/media.rs`: image processing (resize, grayscale, Floyd–Steinberg dithering).
- `migrations/`: the SQLite schema, one file per change.

## Browser

- `src/style.css`: the one look, for every screen. Plain modern CSS: `@layer`, nesting, `light-dark()`, `:has()` and container queries; e-ink is one `@media (monochrome)` override.
- `src/web/charts.rs`: the stats charts, drawn on the server as SVG with a `<title>` on every mark.
- `web/src/app.ts`: studying without page reloads and small touches. Every page works without it.
- `web/src/parts.ts`: custom elements around server markup: `<ainki-find>` (the quick find dialog over the `/find` page), `<ainki-break>` (a break that counts down) and `<ainki-tags>` (a tags field as chips, with completion, for questions and docs).
- `web/src/editor/`: the doc editor: CodeMirror 6 with block live preview (`preview.ts`: every block but the one being written shows rendered, by `ainki-core` as WebAssembly, so it is the server's HTML), completion of `[[` titles (`complete.ts`), Alt+Q for a question, the tag set under the title (`<ainki-tags>`) and saving as you write (`main.ts`). Without JavaScript a doc is its rendered text and a plain text box.
- The page scripts are TypeScript in strict mode, never plain JavaScript. `bun run build` in `web/` (Bun 1.4.5, pinned by `web/bun.lock`) strips the types and writes `src/static/app.js` and `src/static/parts.js`, bundles the editor into `src/static/editor.js`, and builds `core-wasm` into `src/static/core.wasm` (Rust 1.100.0 for wasm32 with local paths remapped, so the bytes are the same everywhere, then wasm-bindgen 0.2.130, whose glue goes into the bundle). The server embeds all four. The built files are committed, so cargo and Docker need no Bun; CI type checks `web/` and fails if they differ from a fresh build. After changing a script, run `bun run check && bun run build` in `web/` and commit both.

## Tests

- `src/tests.rs`, `src/tests/`: Rust tests, including HTTP and MCP tests (`src/tests/http/`), Anki import, concurrency, the upgrade from namespaces to tags and pinned checksums of the v1 migrations.
- `e2e/tests/`: a few Playwright smoke tests of the main journeys against the real server binary, started on a temporary data directory by `e2e/support/serve.ts`. Whatever the server decides belongs in the Rust tests; a browser test is only for what needs the page and its scripts.
- `e2e/upgrade/`: seeds data with a v1 binary, then checks it after the upgrade.
