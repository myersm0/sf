# sf
[![CI](https://github.com/myersm0/sf/actions/workflows/ci.yml/badge.svg)](https://github.com/myersm0/sf/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/myersm0/sf)](https://github.com/myersm0/sf/releases/latest)

A CLI tool for managing a flat hierarchy of directories, each identified by a 6-digit hexadecimal key. Directories are related to each other through metadata, semantic search, and co-access patterns rather than filesystem hierarchy.

Inspired by my days as a cyclist in San Francisco.

## Core principles
Every directory you make with this scheme is named with a stable, meaningless hex _key_ and lives at a single level. There's no hierarchy to organize or reorganize. Meaning lives in metadata, in the documentation you write, and in co-access patterns: how you move around the directories as you work. This creates much richer relationships than you could ever capture in names or in fixed hierarchical relationships, both of which are brittle and limited in expressiveness.

Directories can associate freely with any number of topics, projects, or contexts, rather than being forced into a single parent. Because keys are permanent, every reference to a directory — in scripts, notes, other projects — remains valid forever. Your projects may change unpredictably over time but your directory structures remain stable.

The system rewards good documentation habits: the richer your READMEs and metadata, the better your search results and the semantic relationships that will be discovered. 

## Installation
```bash
curl -fsSL https://raw.githubusercontent.com/myersm0/sf/main/install.sh | sh
```

This detects your platform, downloads the latest precompiled binary, checks it against the published checksum, and installs it to ~/.local/bin with shell functions in ~/.local/share/sf/. It then prints the lines to add to your shell profile.

Embeddings are computed by a configurable backend. The default is [ollama](https://ollama.com/) running locally; an OpenAI-compatible HTTP backend is also available for machines where ollama isn't an option (see Embedding backends below). For the default, install ollama and pull an embedding model such as `qwen3-embedding` (or another model of your choice):
```bash
ollama pull qwen3-embedding
```

Shell setup (required):
Add to your .bashrc, .zshrc, etc.:
```bash
export PATH="$HOME/.local/bin:$PATH"  # if not already there
source "$HOME/.local/share/sf/sf.sh"
```

The source line loads wrapper functions so that sf list, sf search and sf coaccess actually cd into the selected directory rather than just printing its path.

## How it works

All managed directories live at a single level under a root (default `~/contents/`):

```
~/contents/
├── a3f1c2/
│   ├── .sf
│   ├── README.md
│   └── ...
├── 7d20be/          (the registry)
│   ├── .sf
│   ├── README.md
│   └── keys/
├── 55b3e2/
│   ├── .sf
│   └── ...
└── def456/
    ├── .sf
    └── ...
```

The `.sf` file is a marker that says which key the directory belongs to, so that it can still be identified if it's copied or renamed outside sf. sf writes it once and never changes it. If the directory is a git repository, the marker shows up there as untracked. To have git ignore it in all your repositories, add `/.sf` to your global ignore file, which is `~/.config/git/ignore` unless `core.excludesFile` says otherwise. Don't commit it to a repository that others clone, since `sf clone` refuses one that brings its own marker.

Everything else sf knows about a directory is in the registry. This is a git repository, and is itself a keyed directory in the contents root, with its own marker and metadata, so you can search for it and `cd` to it like any other. Each key has a file there, `keys/<key>.toml`:

```toml
schema = 1
purpose = "My `sf` project for semantic management of directories"
tags = ["cli-tools", "rust"]
index = ["docs/development.md"]
primary = "mac"
replicas = ["samsung-a", "seagate"]

[created]
at = 2026-03-06T09:35:49-05:00
by = "myersm0"
from = "sf"
```

`schema` is the version of this format. `created.at` is a time with its offset, or a plain date if that's all that is known. `created.by` is who made the directory. `created.from` is what the directory was called before `sf import` or `sf clone` renamed it to a key; it is omitted if there was no such name. It is provenance, not an address: it is never used to locate anything, and it is not made unique.

`primary` and `replicas` name the roots that hold a copy of the directory. sf fills these in itself; see Backup tracking below.

An optional `status` says where the work stands: `active`, `done` or `abandoned`. A directory without one counts as active.

Fields beyond this schema are allowed and preserved, as are comments, so you can keep your own annotations. Put your own top-level fields above the `[created]` line: in TOML, anything below it belongs to `created`, and sf reports an error if it finds a field there that it doesn't know.

Every sf command that changes the registry makes one git commit, so `git log` in the registry is a record of what sf did. Commits follow your git configuration, signing included. sf never sends the registry to a git remote; the only copies it makes are your own backups.

A local SQLite database caches the metadata for fast filtering, and holds embedding vectors, where each root was last seen, and a visit log. If it's lost, `sf sync` rebuilds everything except the visit log.

If you edit the registry by hand, commit the change yourself and run `sf sync` to pick it up. sf won't write to a file that has uncommitted changes, nor commit while an older commit is checked out or a merge is unfinished. `sf audit`, `sf validate` and `sf sync` point out anything left in that state.

Metadata with validation errors is kept out: `sf new` and `sf import` refuse it, `sf edit` offers to reopen the editor or else discards the edit, and `sf sync` skips the directory and keeps the last sound version in the cache.

## Commands

```
sf init                                 # start a registry
sf new                                  # interactive: prompts for purpose, tags
sf new --purpose="..." --tags="x,y"     # prompts for nothing
sf info a3f1c2                          # print metadata, and which roots hold a copy
sf list                                 # every directory, in an interactive menu (or sf ls)
sf search "linear algebra"              # semantic search with interactive menu
sf search --tags="hcp,ceph"             # filter by tags
sf search --by="myersm0" --since="2025-01-01"
sf search --from="sf"                   # directories renamed from a directory called sf
sf search --status=active               # leave out directories marked done or abandoned
sf sync                                 # (re)embed directories, refresh the cache
sf sync --force                         # include directories without docs
sf coaccess a3f1c2                      # show co-access neighbors (NPMI)
sf roots add /Volumes/Samsung --name samsung-a
sf roots list                           # every root, and where it is connected
sf push                                 # back up every directory to every connected drive
sf push a3f1c2 --root samsung-a         # back up one directory, to one drive
sf audit                                # check the copies on every connected root
sf edit a3f1c2                          # edit metadata in $EDITOR, commit, re-embed if changed
sf import a3f1c2                        # register a directory already named with a key
sf import ./myproject                   # rename to a fresh key, then register
sf reserve --scan /media/backup1        # keep its unregistered keys from being reused
sf clone https://github.com/u/repo      # clone into the contents root and register
sf validate                             # check metadata against the schema
sf validate a3f1c2                      # check one directory
```

`sf new` prompts only for what its flags (`--purpose`, `--by`, `--tags`, `--status`) leave out, and never when stdin isn't a terminal. In a script, a missing purpose is then an error, and missing tags mean no tags. The new directory's path is printed to stdout, so `cd "$(sf new --purpose="...")"` works.

## Starting a registry

```
sf init
sf init --purpose="work registry"
```

`sf init` creates the registry under a fresh key in the contents root, and records that key in the config as `registry`. Everything else in the config is left as it was.

You can have more than one registry, such as an old and a new one, and `registry` says which is in use. To start another, remove that line and run `sf init` again. To switch between them, change the line and run `sf sync`, since the database caches one registry at a time. `sf audit` lists directories that belong only to another registry as strays.

To use a registry from elsewhere, such as a clone on a backup drive, `git clone` it into the contents root under its own key and set `registry` to that key.

## Search

Two complementary signals drive search results:

**Semantic search** uses cosine similarity over ollama embeddings. Each directory is embedded from its `purpose` field and a content document — by default `README.md`, or the files listed in the `index` field of its metadata if specified (as an override, not additive). Results below a configurable similarity threshold are dropped. Scores are shown beside each result. Only files inside the directory are read: one that leads out of it, through `..`, an absolute path or a symlink, is skipped with a notice. Directories without docs are marked with `(!)` since their scores tend to be unreliable.

Every stored embedding records both the backend and the model that produced it, and search refuses to compare across either: if you change `embedding_backend` or `embedding_model` in the config, stale embeddings are skipped with a notice until `sf sync` re-embeds them. Results never silently mix vector spaces.

**Metadata filters** narrow candidates by creator, tags, creation date, former name, or status. `--since` takes a date, or a date and time, in local time unless it has an offset. These can be combined with a semantic query or used alone.

`--from` answers "which directory holds the `sf` repository?" — it matches the name a directory had before sf renamed it, case-insensitively. Several clones of the same repository all match and are all listed, rather than one arbitrarily winning; if you keep a fork alongside an upstream checkout, that is what you want to see.

Results are presented as a numbered menu. Type a number to `cd` into the selected directory, or `q` to cancel.

```
 search
 1) 553fe2: MIT linear algebra lecture notes and julia code [0.834]
 2) a343b4: code to accompany Vectors, Matrices, and Least Squares [0.761]
 3) 01d42c: Screenshots from my personal Mac (!) [0.578]

 go to (q to cancel):
  (!) = no docs; score may be unreliable
```

## Co-access

`sf coaccess` uses normalized pointwise mutual information (NPMI) over the visit log to surface directories you tend to visit in the same session. If you frequently switch between `a3f1c2` and `def456`, running `sf coaccess a3f1c2` will suggest `def456`.

Visits are recorded whenever you select a directory through sf's picker.

## Backup tracking

A **root** is a place that holds keyed directories: the contents root itself, or a folder on a backup drive. Register each one once, under a name of your choice:

```
sf roots add /Volumes/Samsung --name samsung-a
```

This writes a small `.sf-root` file there, with an ID that is also kept in the registry. sf goes by that ID rather than by the path, so it recognizes a drive even if it later mounts somewhere else, such as `/Volumes/Samsung 1`. It looks where it last saw each root, then at the top of each mounted drive and one level below. `sf init` registers the contents root, under the name `contents` unless `--root` gives another.

If a root has lost its `.sf-root` file, or its directories were restored to another place, add it again under its old name. sf asks first, or takes `--force` for an answer, and then gives the new place the old ID, so that everything recorded there still holds. It refuses if the old place is still connected. For a drive that merely replaces another, retire the old one and add the new one under a name of its own.

Each directory has one **primary**, the copy you work in, and any number of **replicas**. You don't maintain these lists. `sf new`, `sf import` and `sf clone` record the primary. `sf push` records a replica for each backup it makes, and `sf audit` and `sf roots add` record one wherever they find a copy, that is, a directory whose marker carries the key.

`sf audit` looks through every connected root, or just the one you name, records any new copies in a single commit, and reports:

- **not connected**: roots it couldn't look at. Their copies are assumed to be there still.
- **backups**: for each root, how many directories are backed up there, and the age of the newest and the oldest backup, counting only the latest one of each directory.
- **without a primary**: directories with no primary recorded.
- **missing**: copies that are recorded on a connected root but aren't there. sf doesn't remove these from the list, since a vanished backup is worth knowing about. If it was deliberate, take the name out with `sf edit`.
- **underprotected**: directories with fewer than two copies.
- **strays**: directories marked with a key that isn't in the registry.
- **renamed**: marked directories whose name is no longer their key.
- **unmarked**: directories named with a registered key but lacking a marker. These may be older versions, so they aren't counted as copies, even where one was recorded.

This checks that copies exist, not that their contents match.

`sf roots retire samsung-a` is for a drive you've stopped using. Its replicas stay on record but no longer count, and sf stops expecting to see it.

## Making backups

sf keeps track of backups, but a command of your choice makes them. You set it in the config, and `sf push` runs it for each registered directory and each connected root, other than the contents root and the one that holds the directory's primary.

With [restic](https://restic.net), 0.17 or later, the setup could be:

```toml
[backup]
push = 'restic --insecure-no-password -r "$SF_ROOT/restic" backup --exclude-caches --group-by tags --tag "$SF_KEY" .'
list = '''
snapshots=$(restic --insecure-no-password -r "$SF_ROOT/restic" snapshots --json) &&
printf '%s' "$snapshots" | jq -r '.[] | [.tags[0], .time] | @tsv'
'''
```

This keeps one repository on each drive, which you create once per drive:

```bash
restic --insecure-no-password -r /Volumes/Samsung/restic init
```

It has no password, on the assumption that the drive itself is encrypted. To use one, leave out `--insecure-no-password` everywhere and set `RESTIC_PASSWORD_FILE` or `RESTIC_PASSWORD_COMMAND`. `--exclude-caches` leaves out the contents of any directory tagged as a cache, that is, holding a valid [`CACHEDIR.TAG`](https://bford.info/cachedir/), such as Cargo's `target` or `.pytest_cache`. `--group-by tags` lets restic recognize unchanged files even if the computer's name or the directory's path has changed.

Restoring is done with restic too:

```bash
restic --insecure-no-password -r /Volumes/Samsung/restic restore latest --tag a3f1c2 --target ~/restored
```

To start over on a new computer, see Recovering everything below.

**`push`** runs in the directory to be backed up, with its key in `SF_KEY` and the path of the root in `SF_ROOT`. An exit code of 0 has to mean that everything was backed up, since that is when sf records the replica.

**`list`** runs in each root, with its path in `SF_ROOT`, and prints a line for each backup there: the key, a space or tab, and the time. Lines that don't start with a key are ignored, and the newest time counts. It has to exit with something other than 0 if it can't look. In a pipeline, the shell reports only the exit code of the last command, which is why the example above keeps restic's output in a variable first.

`list` is optional. Without it, `sf audit` recognizes only marked directories, which is enough for a command that makes plain copies, since the marker is copied along with the rest.

Both are run by `sh`, and can call a script if they get too long for the config.

### What a push does

If `list` is set, sf first runs it on every root, and skips a root where it fails, for instance because there is no repository yet. It then backs up each directory, provided that its marker is in place, so that an emptied or replaced directory isn't mistaken for the real one. It also refuses a directory with a valid `CACHEDIR.TAG` at its own top level, since a backup program may then leave out everything in it and still report success. Tagged directories further down are left to the backup command. A failure doesn't stop the others. Failures are listed at the end, and make `sf push` exit with 1. So does a push that had nothing it could back up. If the contents root isn't one of the registry's roots, sf stops before backing up anything.

New replicas are recorded in one commit at the end. The registry is backed up last, after that commit, and also when you name a single directory. Its own first backup on each root is recorded in a second commit, which that backup can't contain yet; the next one does.

If you interrupt a push, the backups already made aren't recorded, but running it again will do so. How long that takes depends on the command. restic only looks at the size and dates of files it already has.

`sf audit` counts a backup only if a push recorded it. A backup that failed halfway can still leave something for `list` to find, so the listing confirms what is recorded and shows its age, but adds nothing. The age may therefore be that of an incomplete backup, which the push will have reported. If `list` fails, the audit says so and takes that root's replicas on trust.

### Recovering everything

If the contents root is lost, a backup of the registry and of each directory is enough to rebuild it. With the setup above, first restore the registry, under its own key:

```bash
restic --insecure-no-password -r /Volumes/Samsung/restic restore latest --tag 7d20be --target ~/contents/7d20be
```

If you don't remember its key, this names the snapshots that hold a registry, and `restic snapshots` shows their tags:

```bash
restic --insecure-no-password -r /Volumes/Samsung/restic find roots.toml
```

Then restore the directories it lists, leaving alone any that are already there:

```bash
for file in ~/contents/7d20be/keys/*.toml; do
	key=$(basename "$file" .toml)
	[ -e ~/contents/"$key" ] ||
		restic --insecure-no-password -r /Volumes/Samsung/restic restore latest --tag "$key" --target ~/contents/"$key"
done
```

This takes every directory from one drive, wherever its primary was. The config isn't part of any backup, unless you keep it in a keyed directory. Write a new one with at least `registry = "7d20be"` and the `[backup]` section, and then:

```bash
sf roots add ~/contents --name contents   # the name it had before
sf sync
sf audit
```

## Importing existing directories

`sf import` brings a directory that already exists under management. It takes a path, or a bare name to be looked up under the root:

```
sf import a3f1c2           # already named with a key
sf import ./myproject      # not yet named with a key
sf import --path /Volumes/Samsung a3f1c2
```

**The key** is the directory's own name if that name is a well-formed key. If it isn't, sf generates a fresh one and renames the directory, asking first unless `--force` is given. Renaming only happens inside the contents root, so move a directory into the root first if you want it renamed. The old name is kept in `created.from`.

**The metadata** comes from flags, or from prompts for whatever the flags leave out: `--purpose`, `--by`, `--tags` and `--status`, as with `sf new`, and `--at` for when the directory was created. The prompt for `purpose` defaults to the first paragraph of the directory's README, and the one for the creation date to today. Use `sf edit` afterwards for anything else, such as `index` or fields of your own.

```
sf import a3f1c2 --purpose="..." --tags="x,y" --at=2024-03-06
```

sf doesn't look for metadata inside the directory. A `.meta.json` left over from an earlier version is ordinary content, and stays where it is.

If the directory is a marked copy of a key that is already registered, that root is recorded as holding a replica, and nothing else happens. A copy without a marker is refused, since sf can't tell it from an older version. The exception is the root that holds the primary: there sf restores the lost marker.

Prompting needs a terminal. With stdin redirected, a missing `--purpose` or `--at` is an error rather than a hang.

After importing, run `sf sync` to generate embeddings for search.

## Reserving old keys

```
sf reserve --scan /media/backup1
```

A drive may hold keyed directories that aren't registered yet, and a newly generated key could happen to match one of them. `sf reserve --scan` lists the keyed directories at the top level of the given path and records their keys in the registry, so that sf never generates them. You can run it again at any time; keys already reserved or registered are skipped. Importing a directory with a reserved key works as usual.

## Cloning repositories

```
sf clone https://github.com/myersm0/sf
```

`sf clone` is `git clone` followed by an import, with the repository landing directly in the contents root. The repository name is recorded in `created.from`, which is what `sf search --from` later matches on.

The metadata comes from the same flags and prompts as `sf import`, except that the creation time is simply now. A repository that carries a `.sf` marker is refused, since the marker would claim someone else's key.

If the clone succeeds but it can't be registered with `sf` for some reason (e.g. a blank purpose), then the clone is left in the contents root under the repository's own name, and `sf import <name>` finishes the job once you've fixed whatever problem was preventing registration.

## Validating metadata

```
sf validate            # every registered directory
sf validate a3f1c2     # one key
```

Findings come at three levels. **Errors**: an unsupported `schema`, a `created.at` with a time but no offset, an empty `purpose` (the primary search signal), an unrecognized `status`, an `index` entry that leads outside the directory, or a marker for a different key. **Warnings**: an empty `created.by`, an `index` entry naming a file that isn't there, a missing marker. **Notes** simply list fields sf doesn't recognize, since those are preserved deliberately and are not a fault.

The exit code is 1 if any errors were found, and 3 if none were found but some directories couldn't be reached, for instance because their drive isn't mounted, so that only their metadata was checked. Only 0 means that everything was checked and is free of errors. Warnings and notes do not affect the exit code.

## Embedding backends

Two backends are supported, selected by `embedding_backend` in the config.

**ollama** (the default) talks to a local ollama server at `ollama_url`. Requests are bounded by `ollama_timeout_seconds` so a wedged server can't hang sf indefinitely.

**openai** talks to an OpenAI-compatible embeddings endpoint, with the same connect and overall timeout treatment (its own `timeout_seconds`, default 120, covering both the token fetch and the embedding request). It authenticates via OAuth2 client credentials — the shape corporate API gateways typically require, and the reason this backend exists (for machines where running ollama isn't approved). Configure it like so:

```toml
embedding_backend = "openai"
embedding_model = "text-embedding-3-small"

[openai]
url = "https://your-gateway.example.com/v1/embeddings"
oauth2_token_url = "https://login.example.com/oauth2/v2.0/token"
oauth2_scope = "api://your-app/.default"
timeout_seconds = 120
```

Both URLs have to use `https`, since credentials are sent to them. The OAuth2 client id and secret are read from the `SF_OAUTH2_CLIENT_ID` and `SF_OAUTH2_CLIENT_SECRET` environment variables, never from the config file. Tokens are cached in memory and refreshed shortly before expiry.

Because embeddings record their backend and model, you can move a database between machines with different backends: embeddings your current config doesn't match are simply skipped in search until re-embedded. Two backends serving the same model name are treated as distinct vector spaces, since there is no guarantee the vectors are comparable.

## Configuration

Optional. Create a `config.toml` at the platform-appropriate config path:

- macOS: `~/Library/Application Support/sf/config.toml`
- Linux: `~/.config/sf/config.toml`

```toml
contents_path = "~/contents"
registry = "7d20be"
created_by = "myersm0"
embedding_backend = "ollama"
ollama_url = "http://localhost:11434"
embedding_model = "qwen3-embedding"
ollama_timeout_seconds = 120
max_embed_chars = 6000
min_similarity = 0.5
max_search_results = 15
warn_no_docs = true
coaccess_window = 3
```

To use a different config file, name it in the `SF_CONFIG` environment variable. Unlike the default file, a file named this way must exist. This is mainly useful for trying things out against a throwaway registry, in which case the file should set both `contents_path` and `db_path`, since anything it leaves out takes its usual default:

```bash
SF_CONFIG=/tmp/scratch/config.toml sf init
```

Paths in the config may use `~`, which is expanded to your home directory. A config file that exists but fails to parse is an error — sf will not silently fall back to defaults.

`registry` is the key of the registry in use, a directory in `contents_path`. `sf init` sets it.

`[backup]` holds the commands that `sf push` and `sf audit` run; see Making backups above. In the file it has to come after the settings outside any table.

`volume_paths` lists the folders under which drives are mounted, where sf looks for roots. The default is `/Volumes`, `/mnt`, `/media/$USER` and `/run/media/$USER`.

`created_by` supplies the `created.by` field for new directories. If it isn't set, sf falls back to `$USER`, and prompts only if that is unset too. The v0.2 name, `default_author`, still works.

`max_embed_chars` controls how much text is sent to ollama for embedding. Content beyond this limit is truncated. The right value depends on your embedding model's context window. The default of 6000 works well with `qwen3-embedding`; if using `nomic-embed-text`, try 2000.

`ollama_timeout_seconds` bounds how long sf waits for an ollama response before giving up (default 120, generous enough for cold model loads on slow hardware).

`min_similarity` sets a floor for semantic search results. Anything below this cosine similarity score is dropped before results are shown. The default of 0.5 is a reasonable starting point; tune it based on your experience with the embedding model.

The SQLite database lives in the platform data directory, unless `db_path` says otherwise:

- macOS: `~/Library/Application Support/sf/sf.db`
- Linux: `~/.local/share/sf/sf.db`

The database schema is versioned; sf migrates older databases automatically on startup, first saving a copy beside the original (such as `sf.db.v4-20261224T153000Z`), and refuses to touch a database created by a newer sf.

## Upgrading from v0.2

v0.3 starts with a new registry, and brings directories in one at a time as you `sf import` them. The first run against a v0.2 database saves a copy of it, then drops its directories and locations, since neither is in the registry yet. Visits are kept, and count again once their directories are imported. Your directories and their `.meta.json` files are not touched.

## Dependencies

- `git`, with a name and email configured
- For the default backend: [ollama](https://ollama.com) running locally, with an embedding model pulled (e.g. `ollama pull qwen3-embedding`)
- Alternatively: access to an OpenAI-compatible embeddings API behind an OAuth2 client-credentials gateway (see Embedding backends)
- For `sf push`: a backup program of your choice, such as restic, along with `jq` for the example configuration above

## Building

```
cargo build --release
```

The binary is at `target/release/sf`. Copy it somewhere in your `$PATH`.

## Shell setup

Add to your `.bashrc`, `.zshrc`, etc.:

```bash
source /path/to/sf/shell/sf.sh
```

This wraps `sf list`, `sf search` and `sf coaccess` so that selecting a directory actually `cd`s into it (the raw binary prints the path to stdout; the shell wrapper captures it).

## Roadmap

- Possibly, noticing unexpected changes to files, according to what kind of content a directory holds

## License
MIT

