# revu

[![CI](https://github.com/lucian-augusto/revu/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/lucian-augusto/revu/actions/workflows/ci.yml?query=branch%3Amain)
[![OpenSSF Scorecard](https://api.scorecard.dev/projects/github.com/lucian-augusto/revu/badge)](https://scorecard.dev/viewer/?uri=github.com/lucian-augusto/revu)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue)](#license)
[![MSRV](https://img.shields.io/badge/dynamic/toml?url=https%3A%2F%2Fraw.githubusercontent.com%2Flucian-augusto%2Frevu%2Fmain%2FCargo.toml&query=%24.workspace.package%5B%27rust-version%27%5D&label=MSRV&prefix=%E2%89%A5%20&color=blue)](Cargo.toml)

> Review GitHub pull requests from your terminal, with an AI co-reviewer.

`revu` is a terminal UI for the review side of GitHub:

- see the open PRs that need you (review requested, involved, yours, your repos, your favourites);
- read the description, the changed files and a coloured diff, with existing comments in place;
- leave inline comments, approve, request changes or comment;
- start an AI review session (Claude Code) next to the diff and ask follow-up questions.
  The assistant only reads; you decide what gets posted. A finding it reports can start a draft
  comment on the line it names, which you edit before saving.

> **Status:** early development. See [docs/ROADMAP.md](docs/ROADMAP.md) for what works today.

## Requirements

- Rust 1.88+ (edition 2024)
- A GitHub token: `revu` uses `$GITHUB_TOKEN`, `$GH_TOKEN` or your [`gh`](https://cli.github.com/) login, in that order
- Optional, for the AI assistant: [Claude Code](https://code.claude.com) (`claude`) on your `PATH`
- Optional, for the assistant to read the whole project: `git` 2.24 or later on your `PATH`, and a local
  clone of the repository (see below)

## Build and run

```sh
cargo run --release
```

To open one pull request straight away, name it or paste its link. It can be closed or merged, too; `q` goes
to the list:

```sh
cargo run --release -- 'owner/repo#123'
cargo run --release -- https://github.com/owner/repo/pull/123
```

With revu running, `o` on the PR list does the same: type the name or paste the link, then `Enter`.
`O` opens the selected pull request on GitHub.

## Configuration (optional)

`revu` runs without a config file. To add a *Favourites* tab, the first one, with the open pull requests
of the repositories and organizations you follow, create `~/.config/revu/config.toml`
(`$XDG_CONFIG_HOME/revu/config.toml` if that is set, `%APPDATA%\revu\config.toml` on Windows):

```toml
[favourites]
repos = ["acme/api", "acme/web"]
orgs = ["acme-platform"]   # every repository of an organization (or a user)
```

Up to 100 favourites in all. The *My repos* tab covers repositories you own or were added to as a
collaborator; repositories you reach through an organization's teams aren't in it, so add the
organization here. A favourite GitHub doesn't know (a typo, or one your token can't see) gets a warning
on the tab.

The PR list starts sorted by age, youngest first. To start with another sort, pick it in the sort menu
(`s`) and press `Ctrl+S` to save it, or write it yourself:

```toml
[pr_list]
sort = "review"       # pull-request, title, author, changes, ci, review or age
order = "descending"  # optional: ascending if left out
```

Saving changes only those two lines: your comments, layout and other sections stay as you wrote them.

The AI assistant stops a turn that reaches its spending cap, and asks before going on. Claude Code
checks the cap between steps, so a turn can go past it by one step: with a small cap, by several times
the cap. The cap is in dollars at API prices, as Claude Code counts them; on a Claude plan it counts
against the plan's usage instead of being billed. It is $1.00 per turn unless you set it, anywhere from 0.01 to 20, and it can't be
turned off:

```toml
[assistant]
max_cost_per_turn = 2.50
```

A full review reads the pull request's diff. To let the assistant read the rest of the project too, name
your local clone of the repository:

```toml
[[checkouts]]
repo = "acme/api"
path = "~/code/api"

[[checkouts]]
repo = "acme/web"
path = "/srv/src/web"    # on Windows, with a drive: 'C:\src\web'
```

On each full review, `revu` copies the project as of the pull request's head commit into the assistant's
own folder, and says in the assistant tab where it came from and how much was copied. It reads committed
files only, from git's objects: nothing uncommitted, nothing outside the repository, and it never runs the
assistant in your clone. It never fetches: if the clone doesn't have the pull request's commits, it says
which `git fetch` would add them and the review goes on from the diff. Files an agent could take as
instructions (such as `CLAUDE.md`, `AGENTS.md`, `.claude/` and `.devin/`), links, submodules, binaries and
very large files are left out and listed for the assistant. Names match GitHub's without regard to case. Bare
clones aren't supported.

A mistake in the file, such as an unknown key or an invalid name, stops `revu` with a message that says
where.

## Which GitHub token to use

`revu` can do whatever its token can do, so give it no more than it needs. Your `gh` login usually also has
`workflow`, `gist` and `admin:public_key` access, which `revu` doesn't use.

- **Fine-grained token (recommended)**: [create one](https://github.com/settings/personal-access-tokens/new)
  with *Pull requests: Read and write* and *Contents: Read* (*Metadata: Read* is added automatically), an
  expiry date, and only the repositories you review. A fine-grained token covers one account or
  organization, and some organizations must approve it first.
- **Classic token**, if you review across many organizations: `repo` scope (`public_repo` if you only review
  public repositories).

Don't type the token on the command line (`GITHUB_TOKEN=ghp_… revu`): it stays in your shell history.
Either let `gh` store it in your system keychain (where there is none, as on headless Linux or in
containers, `gh` warns and keeps it in plain text in `~/.config/gh/hosts.yml`):

```sh
gh auth login --with-token   # paste the token, then Ctrl+D
revu
```

or read it without echoing it, for the current shell session only (`read -rs` is bash/zsh syntax):

```sh
read -rs GITHUB_TOKEN && export GITHUB_TOKEN   # paste the token, then Enter
revu
```

`revu` sends the token only over HTTPS to the GitHub API and never writes it to its log.

## Security

See [SECURITY.md](SECURITY.md) to report a vulnerability.

## Design

`revu` is a modular monolith. Each feature (`pull-requests`, `review`, `ai-assistant`) is its own crate,
built as a hexagon: `domain`, `port` and `adapter`.

- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md): structure, rules and patterns
- [docs/diagrams.html](docs/diagrams.html): diagrams of the architecture and the main flows
- [docs/ROADMAP.md](docs/ROADMAP.md): implementation phases

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion
in this work, as defined in the Apache-2.0 license, shall be dual licensed as above, without any
additional terms or conditions.
