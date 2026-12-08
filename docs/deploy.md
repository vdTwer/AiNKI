# Releases and deploys

`.github/workflows/deploy.yml` deploys a release: pushing a version tag
such as `v2.8.0` ships exactly the commit it points at. Merging into `main`
deploys nothing by itself. There are no release branches; a tag marks each
release.

On the server, the deploy fetches `main` and the tags, checks that the tag
is on `main`, checks out the tagged commit (detached), then runs
`docker compose build` and `docker compose up -d`. It builds before it
restarts, so a broken build leaves the running version up. Settings shows
the version, for example `Version v2.8.0, 1a2b3c4, 2026-12-08`.

The deploy runs no tests of its own. The tests run on pull requests
(`.github/workflows/test.yml`), and the "Checks pass" ruleset only lets a
pull request merge into `main` once every job there has passed on a branch
that is up to date with `main`. A tag is only deployed if it is on `main`,
so whatever ships is tested already. The `docker` job builds the image and
starts it, so a broken Dockerfile fails the pull request, not the deploy.

The deploy refuses to touch a server checkout with local edits to tracked
files or with commits that are not on `main`. Untracked files such as
`docker-compose.override.yml` are fine.

Nothing about the server is stored in the repo; it all lives in the
`production` GitHub environment.

## Releasing

Work reaches `main` through pull requests. When `main` holds what you want
to ship:

```sh
git switch main && git pull
git tag -a v2.9.0 -m "v2.9.0"
git push origin v2.9.0
```

Versions are `vMAJOR.MINOR.PATCH`; the deploy refuses anything else. Raise
the patch number for fixes only, the minor number for anything users notice,
and the major number for an upgrade that needs steps of its own (like v1 to
v2 below). Never move or reuse a tag: release a new one instead.

Actions > Deploy shows the run. Afterwards Settings shows the new version.

To record a release on GitHub as well, Releases > Draft a new release, pick
the tag and "Generate release notes". This is optional; the tag alone
deploys.

## Redeploying and rolling back

Actions > Deploy > Run workflow, keep "Use workflow from" on `main`, and type
the tag to ship: the current one to redeploy, or the one before it to roll
back. Tags list with `git tag --sort=-v:refname`.

A rollback only changes the code. Migrations only go forward, so an older
version may refuse to start on a database that a newer one migrated; then
restore a backup as in "Going back" below. A rollback lasts until the next
tag: fix the problem on `main` and release a new patch version.

The `testing` branch is not deployed anywhere: pull it and run it locally
with `docker compose up -d --build`.

## One-time setup

### 1. A key for GitHub Actions

On your own machine, make a key with no passphrase that is only used for
deploys:

```sh
ssh-keygen -t ed25519 -N '' -C ainki-deploy -f ainki-deploy
```

Add it to the deploy user on the server, and record the server's host key so
Actions can tell it is really your server:

```sh
ssh-copy-id -i ainki-deploy.pub user@your.server
ssh-keyscan -t ed25519 your.server > known_hosts
```

Check that `ssh -i ainki-deploy user@your.server` logs in, and that this user
can run `git fetch` and `docker compose` in the checkout.

### 2. The production environment

Repository Settings > Environments > New environment, named `production`.

Deployment branches and tags: "Selected branches and tags", add the branch
`main` and the tag pattern `v*`. Only tag pushes and runs started on `main`
can then read these secrets.

Environment secrets:

- `SSH_HOST`: server hostname or IP
- `SSH_USER`: the deploy user
- `SSH_PRIVATE_KEY`: the whole content of `ainki-deploy`
- `SSH_KNOWN_HOSTS`: the whole content of `known_hosts`

Environment variables:

- `DEPLOY_PATH`: the checkout on the server; `~/...` is relative to the
  deploy user's home
- `SSH_PORT`: only if SSH is not on port 22

Then delete the local `ainki-deploy` private key, or keep it somewhere safe.

### 3. Protect main

Settings > Rules > Rulesets > New branch ruleset, target `main`:

- Require a pull request before merging
- Block force pushes
- Restrict deletions

Only people with write access can merge, so as long as you are the only
collaborator, nothing reaches production without you. If you add
collaborators later, also set "Required approvals" to 1. GitHub doesn't let
you approve your own pull request, so add yourself to the bypass list if you
want to keep merging your own.

Then a second ruleset, named "Checks pass", also targeting `main`, with an
empty bypass list so that it holds even for the bypass above:

- Require status checks to pass, with "Require branches to be up to date
  before merging" on, and these checks from GitHub Actions: `lint`, `rust`,
  `perf`, `e2e`, `upgrade`, `docker`

If you add, rename or remove a job in `test.yml`, update this list, or
pull requests will wait forever for a check that never comes.

### 4. Protect the release tags

Settings > Rules > Rulesets > New tag ruleset, named "Releases", target
pattern `v*`:

- Restrict updates
- Restrict deletions
- Block force pushes

A release tag then always means the same commit, and a rollback to it ships
what shipped before.

## Upgrading from v1 to v2

v2 adds migrations 0009 to 0014. They run by themselves when the new
version starts. They only go forward: v1 refuses to start on a database
that has migrations it does not know. So take a backup first; going back
means restoring it.

### Before the merge

In the server's checkout:

```sh
# Keep the v1 image, so going back needs no rebuild.
docker tag ainki:latest ainki:v1
# A consistent copy of ainki.db and media/.
docker compose stop
docker run --rm -v ainki_ainki-data:/data -v "$PWD":/backup debian:trixie-slim \
  tar czf /backup/ainki-v1-$(date +%F).tgz -C /data .
docker compose start
```

Copy the tarball off the server as well. While you are there, check that
`docker-compose.override.yml` does not set `AINKI_ALLOW_SIGNUP=true`:
v2 makes signup invite-only only while it is false.

To rehearse, unpack a copy on your own machine and start v2 on it with
`AINKI_DATA_DIR=<the copy> cargo run --release`.

### The merge

Merge v2 into `main` with a merge commit (not squash or rebase), so later v2
work still merges cleanly, then tag and push the release as usual.

### After the deploy

1. Settings shows the new build; `docker compose logs ainki` has no errors.
2. Create the admin account once:
   `docker compose exec ainki ainki create-admin admin 'a-long-password'`.
3. Study a few cards, open Stats, and open an invite link in a private
   window.

### Going back

Reviews made on v2 since the backup are lost.

```sh
docker compose stop
docker run --rm -v ainki_ainki-data:/data -v "$PWD":/backup debian:trixie-slim \
  sh -c 'rm -rf /data/* && tar xzf /backup/ainki-v1-<date>.tgz -C /data'
git checkout --detach <last v1 tag or commit>
docker tag ainki:v1 ainki:latest
docker compose up -d --no-build
```

Then revert the merge on `main` before the next release, or it brings v2
back.
