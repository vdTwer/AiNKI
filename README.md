# AiNKI

You want to remember things for years: vocabulary, the material for an exam, the facts your work depends on. Spaced repetition is the method for that. You write cards, and a scheduler shows each one again just before you would forget it. Today, an AI assistant can also write those cards with you and quiz you on them, if the flashcard service lets it in.

AiNKI is a self-hosted flashcard service for that situation. A card is a front and a back in Markdown, FSRS-6 decides when you see it again, and everything you can do on the website an AI agent such as Claude can do too, within the permissions you give it. It runs on a phone, an e-ink reader or a desktop, and it is small enough to host for yourself and a few friends on one server.

Ready to try it? Jump to the [installation instructions](#installation).

## Features

### Questions, docs and tags

- Cards are a front and a back. Each side is Markdown plus one optional image, with no note types or templates to learn.
- Clozes turn a back with several things to recall into separate parts: mark each one `{{like this}}` (or select it and press Ctrl M), whether a few words in a sentence, a list item, or a whole paragraph or section. After the reveal you tap what you remembered, every part gets its own schedule, and the next round asks only for what you missed.
- Questions and docs carry tags, as many as fit (up to 32), and tags nest with a slash: `languages/spanish` is found under `languages` too. A question in a doc keeps its own tags and doesn't take the doc's. Tag a question where you add it or on its own page; the tags field on Add starts empty each time. A tag's page shows its description (what its questions should teach), studies, pauses, renames, shares, exports or removes it, and sets how all its questions are asked. Pausing rests its questions with their progress until you resume it; questions you suspended by hand stay suspended. Renaming onto a tag that exists joins the two.
- A tag can be shared by handle (`name#1234`). The other person gets their own copy of its questions and docs, with fresh progress.
- Docs are Markdown notes with a title of their own, one title per account. New doc opens one at once. They link to each other with `[[Title]]` (`[[Title#Heading]]` for a heading), carry a set of tags under their title, and show what links to them. Renaming a doc rewrites the links to it. A question in a doc (`> [!question] Why are leaves green?`, Alt+Q makes one) is a question when it has an answer under it and an open question until then; editing either the question or the doc changes the other. The editor renders every block except the one you are writing, completes titles after `[[`, and saves as you type.
- Open questions are questions you want to be able to answer but can't yet: add one with the answer left empty, ask one in Library, or write one in a doc. They are never scheduled. Library lists every doc, by tag if you like, and, under Open, every open question to answer in place, drop, or start a doc with; the ones ready first are those whose neighbors in linked docs you already know well.
- A miss on a question from a doc shows the passage it comes from under the answer; E opens the doc right at the question to fix the words, and Esc goes back to studying. All done offers three open questions that are ready, and a doc's More shows what you remember of it.
- Anki `.apkg` and `.colpkg` files import with their review history, so FSRS starts from your real memory; deck names and note tags become tags. CSV import and export work too.

### Scheduling and studying

- FSRS-6 schedules every card, starting from parameters fitted on about 10,000 Anki collections. Once you have a few hundred reviews, AiNKI refits them to your own history about once a month and keeps the new ones only if they predict your past reviews better.
- Each question carries its own recall aim (90% unless you change it), exam date, time limit and typed answer. Set them on the question, or for a whole tag or doc at once. Settings shows what each aim would cost, simulated over the next 30 days with your own memory and speed.
- One daily count of new questions for the whole account, 20 unless you change it. A waiting question says when it starts, and **Start learning now** brings it today.
- Two answer buttons by default, Again and Good. Hard and Easy can be turned on.
- Optional timed cards, typed answers, a "sure or not?" check, quiet hours, suggested breaks and a catch-up mode after time away. During quiet hours agents don't quiz you either.
- With JavaScript, studying never reloads the page. Without it, every page still works.

### Learning to learn

- A rule-based coach flags cards that keep slipping, ask too much at once or look like another card, and offers to split them. On Home and Stats it gives one piece of advice at a time. AiNKI calls no AI model itself; you decide.
- Stats show the week, retention per tag against its aim, how well FSRS predicts your memory and how often you were right when you felt sure. They are charts drawn on the server, with a hover for every value, and the exact tables fold out below them.

### One plain look

- One narrow column, the system font and one accent color for what you can press, on phones and desktops alike. Dark mode follows the system, and e-ink readers get black on white with nothing moving. Images are dithered to 16 gray levels on upload.
- Every page works without JavaScript. With it, studying never reloads, a fuzzy quick find (any letter, `/` or Ctrl+K) reaches every tag, question, doc and page, and `?` lists the keyboard shortcuts. Stats forecasts the next 7 days, counting the cards that come back after you study them.

### Agents

- A full MCP server with 45 tools in the app's own words: questions with their own settings (aim, exam date, time limit, typed answers, also in bulk), open questions, docs, tags, studying with repair after a miss, the coach, stats, imports and sharing. It teaches agents the learning loop: a guide tool with five topics and six prompts (start, study, capture, ask, grow, checkup).
- A small REST API to create and read questions, list tags and upload images, with the same tokens.
- Connecting Claude takes the server's URL and one click, through the standard OAuth 2.1 flow. Clients without OAuth use a hand-made token.
- Access is scoped: read-only, studying, or editing, and everything or only some tags. Agents can never change your password or settings, and their reviews are labelled so you can leave them out of FSRS optimization.

### Accounts and invitations

- Accounts are a username and password. Usernames get a tag (`kolja#4821`), so two people can pick the same name.
- AiNKI grows by invitation. Every account can send one single-use link a week, starting a week after it joined.
- A separate admin account sees who invited whom and an overview of all accounts. It has no questions of its own.

### Security and tests

- Passwords are hashed with Argon2id, logins are throttled per IP and per account, and session tokens are stored hashed in `HttpOnly`, `SameSite=Lax` cookies (`Secure` and `__Host-` over HTTPS).
- A strict Content Security Policy with no inline scripts, `frame-ancestors 'none'` and an Origin check on every form post. Card Markdown is rendered with raw HTML disabled and sanitized again.
- OAuth uses PKCE (S256 only), exact redirect URIs, 1-hour access tokens and rotating refresh tokens; reusing an old refresh token revokes the connection. The one outgoing request, fetching OAuth client metadata, goes only to public HTTPS addresses, pinned against DNS rebinding.
- Uploads are size-limited before decoding and re-encoded. Anki packages are read with limits against zip and zstd bombs, and opened read-only with SQLite's `trusted_schema` off.
- The container runs as an unprivileged user with a read-only root filesystem, all capabilities dropped and `no-new-privileges`. `cargo audit` is clean apart from one advisory for code that is never compiled (see `.cargo/audit.toml`).
- About 250 Rust tests, and nine Playwright smoke tests of the main journeys (signing in, adding questions, tags, studying with keys, undo, clozes and first looks, Stats, writing a doc) in Chromium and Firefox. A separate job seeds data with the last v1 release and checks that it survives the upgrade.

## Tech stack

```mermaid
flowchart LR
    browser["Browser<br/>phone, e-ink or desktop"]
    agent["AI agent<br/>Claude or any MCP client"]
    proxy["Reverse proxy<br/>HTTPS"]
    subgraph server["AiNKI server (one Rust binary)"]
        web["Website<br/>Axum + maud"]
        mcp["MCP server<br/>rmcp"]
        oauth["OAuth 2.1<br/>authorization server"]
        service["Service layer<br/>tags, questions, docs, study, stats"]
        fsrs["FSRS-6<br/>scheduler and optimizer"]
        coach["Coach"]
        importer["Anki and CSV import"]
    end
    db[("SQLite<br/>ainki.db")]
    media[("Images<br/>media/")]
    browser --> proxy
    agent --> proxy
    proxy --> web
    proxy --> mcp
    proxy --> oauth
    web --> service
    mcp --> service
    service --> fsrs
    service --> coach
    service --> importer
    service --> db
    service --> media
```

The website and the MCP server are thin layers over the same service, so agents and people get the same capabilities and the same rules. All state lives in one SQLite file and a folder of images, which makes a backup a single copy of a Docker volume.

AiNKI is written in Rust, with plain CSS and a little TypeScript for the desktop look. The doc editor is [CodeMirror 6](https://codemirror.net/); it renders Markdown with the server's own Rust code, compiled to WebAssembly. The main libraries:

- [Axum](https://github.com/tokio-rs/axum) for HTTP and [maud](https://maud.lambda.xyz/) for server-rendered HTML
- [rmcp](https://github.com/modelcontextprotocol/rust-sdk) for the MCP server (Streamable HTTP, stateless)
- [fsrs-rs](https://github.com/open-spaced-repetition/fsrs-rs) for scheduling and optimization
- [SQLx](https://github.com/launchbadge/sqlx) with SQLite, migrations in `migrations/`
- [pulldown-cmark](https://github.com/pulldown-cmark/pulldown-cmark) and [ammonia](https://github.com/rust-ammonia/ammonia) for safe Markdown
- [image](https://github.com/image-rs/image) for resizing and dithering, [zip](https://github.com/zip-rs/zip2) and [zstd](https://github.com/gyscos/zstd-rs) for Anki packages
- [Playwright](https://playwright.dev/) for the browser tests

[docs/code.md](docs/code.md) maps the source files, and [docs/scheduling.md](docs/scheduling.md) explains the scheduling and study options in detail.

To run the server and the tests locally:

```sh
AINKI_DATA_DIR=./data cargo run
cargo test

cargo build
cd e2e
npm ci
npx playwright install chromium firefox
npm test                  # or npm run test:chromium
```

The Playwright tests use the debug binary from `cargo build` and start it on a temporary data directory by themselves. CI (`.github/workflows/test.yml`) runs all three suites, plus a Docker build, on every pull request. A pull request merges into `main` only once they all pass, and a version tag on `main` such as `v2.8.0` deploys it (see [docs/deploy.md](docs/deploy.md)).

## Roadmap

- Export to `.apkg`.

## Installation

```sh
git clone https://github.com/vdTwer/AiNKI.git
cd AiNKI
docker compose up -d
```

Open <http://localhost:8080> and create your account. The first account can always sign up; after that, new people join through invite links (Settings → Invite someone), unless you set `AINKI_ALLOW_SIGNUP=true`. Data lives in the `ainki-data` Docker volume.

AiNKI listens on `127.0.0.1:8080` only, so it is reachable from this machine but not directly from the network. Put a reverse proxy with HTTPS in front of it.

### Behind Caddy

`.env` next to `docker-compose.yml`:

```sh
AINKI_PUBLIC_URL=https://cards.example.com
```

`Caddyfile`:

```
cards.example.com {
    reverse_proxy 127.0.0.1:8080
}
```

Caddy gets the certificate. With an `https://` public URL, AiNKI marks its cookies Secure (`__Host-` prefixed) and sends HSTS. If Caddy runs in Docker on the same network, use `reverse_proxy ainki:8080` instead.

### Settings

All optional, in `.env`:

| Variable | Default | Meaning |
| --- | --- | --- |
| `AINKI_PUBLIC_URL` | (from request) | Your public address, e.g. `https://cards.example.com`. Needed for connecting Claude (OAuth issuer and MCP URL); also turns on Secure cookies and HSTS. |
| `AINKI_ALLOW_SIGNUP` | `false` | Let anyone create an account without an invite. The first account can always sign up. |
| `AINKI_TIMEZONE` | `UTC` | Default timezone for new accounts. Each user can change theirs. |
| `AINKI_PORT` | `8080` | Port on the host. |
| `AINKI_LISTEN` | `127.0.0.1` | Host address to listen on. `0.0.0.0` exposes AiNKI without a proxy (plain HTTP, not recommended). |
| `AINKI_SECURE_COOKIES` | `false` | Force Secure cookies even without an `https://` public URL. |

### Invites and the admin account

Every account can make one invite link a week, starting a week after it joined. A link works once, for 30 days, and can be taken back while unused.

The admin account is separate from your own. It has no questions; logging in shows only the admin panel: who invited whom, and an overview of all accounts. It can make invite links without a limit. Create it once:

```sh
docker compose exec ainki ainki create-admin admin 'a-long-password'
```

### Admin commands

There's no email, so password resets are done on the server:

```sh
docker compose exec ainki ainki create-user anna 'initial-password'
docker compose exec ainki ainki list-users
docker compose exec ainki ainki reset-password 'kolja#4821' 'new-password'
```

### Backups

Everything is in the volume: `ainki.db` (SQLite) and `media/`. To make a consistent copy:

```sh
docker compose stop && docker run --rm -v ainki_ainki-data:/data -v "$PWD":/backup debian:trixie-slim tar czf /backup/ainki-backup.tgz -C /data . && docker compose start
```

v3.3.0 dropped namespace descriptions in its upgrade; later versions turn them into tag descriptions. If you ran v3.3.0, a copy of the database from before it, or a raw copy taken soon after (the dropped rows linger in free pages for a while), can bring them back: `python3 tools/recover_descriptions.py ainki.db ainki.db-wal > found.jsonl` finds them and writes JSON lines, and `ainki restore-tag-descriptions <file>` gives each tag its old namespace's description, never replacing one you wrote since.

### Connect Claude (or any MCP client)

AiNKI must be reachable on a public HTTPS address (set `AINKI_PUBLIC_URL`). Then:

1. In Claude, open **Settings → Connectors → Add custom connector**.
2. Paste `https://<your host>/mcp`.
3. Click **Connect**, log in to AiNKI, click **Allow**.

On the approval page you choose what Claude may do: add, edit and delete questions and docs; quiz you and record your answers; everything or only some tags. Connected apps are listed under **Settings → Connected apps**, where you can disconnect them.

This is the standard MCP authorization flow (OAuth 2.1 with PKCE, dynamic client registration and client metadata documents), so other MCP clients that support OAuth connect the same way. Claude Code on the same machine can also use a plain `http://localhost` address:

```sh
claude mcp add --transport http ainki http://localhost:8080/mcp
```

For agents without OAuth support, create a token by hand under **Settings → Connected apps** and send it as `Authorization: Bearer <token>`.

Agents can never change your password or settings, or create tokens. Reviews done through an agent are labelled, and you can leave them out of FSRS optimization.

During quiet hours `get_next_question` returns no question, so agents don't quiz you then.

Agents learn how AiNKI works from the server itself. On connecting they get short instructions with the learning loop (ask, understand, capture, recall, repair, grow); `get_overview` tells them what is due and what to do next; `guide` explains each part in depth (`flow`, `writing`, `docs`, `studying`, `improving`). Six prompts start common work: `start` (a tour), `study` (a quiz with the passage after a miss), `capture` (a doc with questions from a source, drafted for your approval), `ask` (keep an open question), `grow` (answer the ready ones) and `checkup` (how your learning goes). In Claude Code they are `/mcp__ainki__study` and so on.

Tags are words such as `biology/cells`: tools take them as they are, and writing with a new tag makes it. A token limited to some tags sees only what carries them, and what it writes carries one of them.

### REST API

A small JSON API for scripts. It only creates and reads; there is no edit or delete. OAuth clients (like the browser extension) get their token through the same flow as Claude. Others create a token under **Settings → Connected apps** and send it as `Authorization: Bearer <token>`. A token sees only your own questions (and only those with its tags, if it is limited), and only one with write access can create.

| Method | Path | Body or query |
| --- | --- | --- |
| `GET` | `/api/v1/tags` | answers `[{ "tag", "questions", "open_questions", "docs", "paused", "description" }]` |
| `GET` | `/api/v1/cards` | `?tag=&query=&state=&limit=&offset=` (a tag finds the tags nested under it too) |
| `POST` | `/api/v1/cards` | `{ "front", "back"?, "tags"?, "front_image_id"?, "back_image_id"? }` (a back that marks parts `{{like this}}` makes a cloze; the older `"multi": "list"`, `"sections"` or `"parts"` still works and marks those for you) |
| `GET` | `/api/v1/cards/{id}` | |
| `POST` | `/api/v1/images` | the image file itself (PNG, JPEG, GIF or WebP, up to 15 MB); answers `{ "image_id", "width", "height" }` |

Creating answers `201` with the new question. Errors answer `400`, `401`, `403`, `404` or `409` with `{ "error": "..." }`. The old `/api/v1/decks` paths answer `410 Gone`.

```sh
curl -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" \
  -d '{"front": "Hund", "back": "dog", "tags": ["languages/german"]}' https://cards.example.com/api/v1/cards
```

### Firefox extension

[AiNKI for Firefox](https://github.com/vdTwer/AiNKI-Extension) turns selected text and images into cards. **Settings → Connected apps** links to its latest signed release. Raising the version in the extension's `manifest.json` releases a new one, and installed copies update themselves.

## Acknowledgements

AiNKI stands on other people's work:

- The [open-spaced-repetition](https://github.com/open-spaced-repetition) project created FSRS, and its [fsrs-rs](https://github.com/open-spaced-repetition/fsrs-rs) crate does all of AiNKI's scheduling and optimization. Its default parameters were fitted on about 10,000 Anki collections.
- [Anki](https://apps.ankiweb.net/)'s file format lets you bring your decks and review history along.
- The coach's advice draws on memory research by Hermann Ebbinghaus, Piotr Wozniak, Robert and Elizabeth Bjork, Henry Roediger, Harold Pashler, Nicholas Cepeda, Nate Kornell and others.
- [EB Garamond](https://github.com/octaviopardo/EBGaramond12), by the EB Garamond Project Authors, sets the desktop look's titles.
- The Rust crates listed under [Tech stack](#tech-stack), the [Model Context Protocol](https://modelcontextprotocol.io/) and [Playwright](https://playwright.dev/) make the rest possible.

## License

MIT. FSRS scheduling comes from [fsrs-rs](https://github.com/open-spaced-repetition/fsrs-rs) (BSD-3-Clause), and EB Garamond is under the SIL Open Font License. AiNKI contains no code from Anki itself (AGPL); it is compatible with Anki's file format only.
