# Development

## Architecture

`sf` is a single Rust binary that manages a flat directory hierarchy with semantic search. It follows the same design pattern as [cdm](https://github.com/myersm0/cdm): a compiled binary handles the logic and writes the selected path to stdout, while a thin shell wrapper captures that output and `cd`s into it. The picker UI goes to stderr so it doesn't interfere.

### Module layout

```
src/
├── main.rs              CLI definition (clap) and subcommand dispatch
├── backup.rs            Runs the configured backup commands, parses their listing
├── commands/
│   ├── fields.rs        Metadata flags and prompts shared by new, import and clone
│   ├── init.rs          Start a registry as a keyed directory
│   ├── new.rs           Create a new directory with random hex key
│   ├── import.rs        Bring an existing directory under management
│   ├── reserve.rs       Reserve the keys of unregistered directories
│   ├── clone.rs         git clone into the root, then adopt
│   ├── info.rs          Display metadata for a key
│   ├── search.rs        Semantic + metadata search, and the full list, with picker
│   ├── sync.rs          (Re)embed all directories via ollama
│   ├── coaccess.rs      NPMI co-access scoring over visit log
│   ├── edit.rs          Edit a key file in $EDITOR, commit, re-embed if changed
│   ├── push.rs          Back up primaries to connected roots, record replicas
│   ├── audit.rs         Scan connected roots, record copies, report problems
│   ├── roots.rs         Add, list and retire roots
│   └── validate.rs      Report metadata findings; exit code tells errors from gaps
├── config/
│   └── settings.rs      TOML config with platform-appropriate defaults
├── confine.rs           Resolves a file name within a directory, or refuses
├── db/
│   └── schema.rs        SQLite cache: schema and all database operations
├── embed/
│   ├── mod.rs           EmbeddingClient trait, backend dispatch, byte codec, truncation
│   ├── ollama.rs        ollama backend (HTTP client with request timeouts)
│   ├── openai.rs        OpenAI-compatible backend (OAuth2 client credentials)
│   ├── content.rs       Text gathering and content hashing
│   └── similarity.rs    Cosine similarity
├── git.rs               Runs the git binary
├── interrupt.rs         Keeps sf alive through a Ctrl-C while it commits
├── keys.rs              Key format, normalization and generation
├── marker.rs            The .sf file that identifies a keyed directory
├── meta/
│   ├── schema.rs        Key file serde struct
│   └── validate.rs      Schema checks beyond what serde enforces
├── picker/
│   └── menu.rs          Raw-mode terminal picker (ported from cdm)
├── prompt.rs            Line and yes/no prompts on stderr
├── registry.rs          The registry repo: reads, locked writes, one commit each
└── roots.rs             Root markers, and finding roots and keys on disk
```

### Data flow

**The three stores.** The registry repo holds what is authoritative: one TOML file per key. The marker in each directory holds only its key. The SQLite database is a cache of the registry, plus embeddings, visits, and where each root was last seen. Commands that change metadata write the registry first and the cache second, so a failure between the two leaves the cache behind, which the next `sf sync` repairs.

**Starting a registry:** `sf init` creates a keyed directory in the contents root, makes it a git repository, and commits its first files, among them its own key file and marker. It then sets `registry` in the config through `toml_edit`, so comments there survive. This is the only time sf writes to the config. Unlike other markers, the registry's own is committed, so that a clone of it is still self-identifying.

**Opening it:** many keyed directories are git repositories, so a wrong `registry` setting could easily name one, and sf would then commit to it. `Registry::open` therefore requires that the directory's marker names a key that has a file in its own `keys/`, which only a registry does.

**Writing to the registry.** Every write goes through `Registry::commit`, which writes the files, stages them, and commits only those paths, with the command and key as git trailers. Anything else that is modified or staged in the registry is left as it was.

The registry is also meant to be read and edited by hand, so `commit` checks that it isn't in the middle of something. It refuses when a file it is about to change has uncommitted edits, since those would be committed unvalidated under an unrelated summary, and a rollback would erase them. It refuses when HEAD is detached, as after checking out an old commit to look at it, because the new commit would be lost on switching back. And it refuses during a merge, rebase, cherry-pick or revert. Commands that prompt or download first make the second and third checks at the start too, so that no work is wasted. `audit`, `validate` and `sync` mention any of these conditions, and an audit that can't record what it found still gives its full report before failing.

If git refuses, because signing failed or no identity is configured, the files are put back as they were and the command fails. A failure while putting one back doesn't keep the others from being restored, and is reported along with the original error.

The same goes for an interruption. With signed commits, git may sit waiting for a hardware key, which is a natural moment to press Ctrl-C, and the terminal sends that to sf and git alike. `interrupt::hold` lets git die of it while sf survives to undo the change. Only `kill -9` or a power cut can leave a change half made.

A lock file inside the registry's `.git` serializes sf's own writers, and also covers upgrading the cache, since two processes starting at once would otherwise both try to migrate it.

**Creating a directory:** `sf new` settles and validates the metadata before touching the filesystem. Without a terminal on stdin it doesn't prompt, as with `import`. It then generates a random 6-digit hex key, creates the directory at the specified root (or default `contents_path`), writes the marker, and commits the key file. If the commit fails, the directory is removed again.

**Importing:** `sf import <target>` resolves its argument as a path first and then as a name under the root, so a key and a path are both accepted. If the directory is a copy of a key that is already registered, `register_copy` deals with it and nothing else happens; see the design note on markers below. Otherwise the key comes from the directory's name if that name is well-formed, and from `keys::generate_unique` with a rename if it isn't. The metadata comes from flags and prompts, through the same `Fields` that `new` and `clone` use, plus a creation date. sf can't know when an existing directory was created, so without a terminal `--at` is required rather than guessed.

Order within the command is chosen so that nothing is wasted or half-done. The rename confirmation comes before the metadata prompts, so declining costs no typing. The rename itself happens after the prompts, because the default `purpose` is read from the directory's README and the path must still be valid. Renaming, marking and committing are done together in `place`, which reverses the first two if the third fails.

Renaming is confined to `contents_path`, since renaming a backup copy would be wrong. Prompting requires a terminal, so a missing purpose under redirected stdin is an error rather than a hang.

No embedding happens at import time; `sf sync` picks it up.

**Reserving:** `sf reserve --scan <path>` costs one directory listing, and appends one line per new key to `reserved.log`, as `<timestamp> reserve <key>`. `*.log` files merge by union, so reservations made in two clones of the registry combine without a conflict, and a duplicate line is harmless. Nothing is written when a reserved key is imported: a key is taken if it is registered or reserved, so the two can overlap.

**Embedding:** `sf sync` first brings the cache in line with the registry. It drops rows whose key file is gone, then reads every key file, and updates rows that differ. This costs one small file read per key. Uncommitted changes in the registry are mentioned, and read like any others. Reconciliation runs before and independently of the embedding decision, since most fields are not embedding inputs and so never move the content hash. It then gathers text (purpose + README.md or index files), hashes it, and compares against the stored content hash and the recorded backend and model; if any of them changed, it sends the text to the configured backend and stores the resulting f32 vector as a blob in SQLite, stamped with the model that produced it. Directories without docs are skipped unless `--force` is used or `warn_no_docs` is set to false in config; if a directory's docs have vanished since the last sync, its `has_docs` flag is cleared so search marks its score as unreliable.

**Searching:** `sf search "query"` embeds the query via the configured backend, computes cosine similarity against stored embeddings, filters by `min_similarity`, caps at `max_search_results`, and presents the picker. Embeddings whose recorded backend or model differs from the configured one are skipped with a notice (never compared), as are rows with missing or corrupt embeddings. Metadata filters (by, from, since, status, tags) narrow the candidate set before scoring. Selecting a result records a timestamped visit in the `visits` table.

**Listing:** `sf list` shows every directory in the cache with the same picker. A bare `sf search` used to do this, and is now a usage error that points to `list`.

**Co-access:** `sf coaccess <key>` reads the visit log, computes NPMI over a sliding window, and surfaces directories frequently visited in the same session as the given key. Neighbors that aren't registered are left out before the list is cut to length, since visits outlive the directories they refer to.

**Editing:** `sf edit <key>` opens a copy of the key's file in `$EDITOR`, validates it on save, commits it, updates the cache, and re-embeds if the content hash changed. The directory itself needn't be reachable; if it isn't, or the embedding backend isn't, re-embedding is left to the next `sf sync`. Unsound metadata is never committed: the user can go back to the editor, and otherwise the edit is discarded.

The copy is a temporary file readable only by its owner. Editing the registry's own file would leave half-finished text there for another sf to read, and an editor can stay open for a long time. `Registry::replace` compares the file with what the edit started from, under the lock, and refuses if they differ, since an audit may have recorded a replica in the meantime. The edited copy is then kept, and named in the error. `$EDITOR` is run by a shell, as git runs it, so it can include arguments.

**Cloning:** `sf clone <url>` runs `git clone` into `<contents_path>/.sf-clone-<pid>` and then calls `import::adopt` with the repository name supplied explicitly. Cloning into the destination root rather than a temporary directory is deliberate: `/tmp` is frequently a different filesystem, and the rename that gives the directory its key would then be a cross-device move. Staging inside the root makes it a rename, and a hidden staging name means a failed clone leaves a hidden directory rather than a half-populated live key.

The name has to be passed in because the staging directory's name is synthetic — deriving it from the path, as `import` does, would record `.sf-clone-1234` as the provenance. This is the only reason `adopt` is a separate entry point from `import::run`: everything else about the two paths is identical, which is why `clone` needs no special-casing beyond it.

A clone that succeeds but fails to register is moved to `<contents_path>/<repository name>` rather than deleted or left hidden, so that the `sf import` suggested in the error message both finds it and derives the right `created.from` from it. If that name is taken, it stays at the staging path.

**Former names:** `created.from` records what a directory was called before sf renamed it to a key. `search --from` matches it case-insensitively and exactly. Nothing enforces uniqueness, and nothing resolves through it: two clones of one repository are two directories with the same former name, and a search reports both rather than picking one.

**Validating:** `sf validate` reports findings at three severities. `meta::validate::check` holds the checks that need only the struct; `check_in_directory` adds those that need the directory beside it. Keeping the split means the former unit-test without touching a filesystem, lets a key whose drive is unplugged still have its metadata checked, and keeps `DirMeta::parse` purely a serde operation.

Severity is assigned by consequence, not by tidiness. Errors are for metadata that would fail silently rather than loudly, such as a time without an offset, which would mean a different instant on another machine. Unrecognized fields are only notes, since preserving them is a documented feature; they are reported at all so that a typo'd field name is visible next to the legitimate custom ones.

The exit code separates "found errors" (1) from "found none, but couldn't look everywhere" (3), so a script doesn't take an unmounted drive for a clean bill of health. Errors take precedence when both apply. 2 is skipped because clap uses it for usage errors.

**Auditing:** `sf audit` lists each connected root and reads the marker in each directory, which costs one listing per root and one small read per directory. A directory whose marker matches its name is a copy, and any copy not yet in the key's file is recorded, all in one commit. It then goes through every key file and compares what is recorded with what was seen. On a root it scanned, a recorded copy counts only if its marker was found there, so a directory that has lost its marker, or been replaced by an empty one, is reported and not counted. Copies on roots it didn't look at are taken on trust. Keyed directories that are neither marked nor registered are only counted, since an old drive can hold hundreds.

If `list` is configured, the audit also runs it once on each root it scans, apart from the contents root. A recorded replica is then a copy if its marker was found or its key was listed. Where `list` fails, that root's replicas are taken on trust, since "couldn't look" shouldn't read as "everything is gone". Neither applies to a primary, which has to be a directory.

**Pushing:** `sf push` settles everything it can before running any backup: that the registry is ready, which roots to back up to, where each primary is, and, by running `list`, whether each root can be used at all. The last of these means that a missing repository or a wrong password is reported once per root rather than once per directory. It uses the recorded primary and never `Locator::find_key`, which would settle for a replica. A primary on a root that isn't connected is mentioned, but is only a failure if it was named, or if nothing at all was backed up. An unknown contents root is refused at the start, since every primary there would otherwise count as merely not connected.

The registry's lock isn't held while a backup runs, only for the commit afterwards. Before each directory, sf checks that every root still has its marker, because a program that creates missing folders could otherwise go on writing into the empty mount point of a drive that was pulled out. The cost is one start of the backup program per directory and root. With restic 0.20 this was measured at 0.6 seconds, or 0.85 with 400,000 blobs in the repository, on top of comparing the files, O(number of files).

A Ctrl-C ends sf and the backup command together. What was finished isn't recorded, but the next push repeats it cheaply and does record it.

**Finding roots and keys:** `roots::Locator` answers where a key's directory is. It tries the contents root first and stops there if it can, so everyday commands never touch a drive. After that it tries the primary, and then the replicas, of which only a marked directory will do. Otherwise it needs the connected roots, found by checking the contents root, then the path where each root was last seen, and only if some root is still unaccounted for, the drives under `volume_paths`: one listing of each such folder and of each drive that isn't itself a root. The result is kept for the rest of the command.

### SQLite schema

The database is a cache. Three tables:

- `directories` — key, purpose, tags (JSON), status, created_at, created_by, created_from, embedding (blob), embedding_backend, embedding_model, content_hash, has_docs
- `root_paths` — the path where each root was last seen, by root ID; a hint that saves searching the drives
- `visits` — append-only log of keys with UTC RFC 3339 timestamps (`visited_at`; rows predating the column are NULL)

Visits deliberately don't reference `directories`. They are the one thing here that can't be rebuilt, so they outlive a directory's row, including the wholesale clearing of v0.2 rows in the migration to version 6. `created_at` is stored as written, offset and all, and `--since` and the ordering of results compare parsed instants rather than text, which costs a parse per row.

The schema is versioned via `PRAGMA user_version`, with migrations applied on startup; a database stamped with a newer version than the binary understands is refused rather than touched. Before the first migration runs, the database is copied beside itself with `VACUUM INTO`, which gives a consistent snapshot whatever the journal mode. The copy is readable only by its owner and named for the version it holds and the time, so no upgrade overwrites an earlier copy. sf never deletes these. Migrations run under the registry's lock. The embedding is stored as little-endian f32 bytes. At the scale of hundreds to low thousands of directories, brute-force cosine similarity over all embeddings is fast enough that no approximate nearest neighbor index is needed.

### Embedding strategy

The input text for each directory is `purpose` concatenated with a content document. By default the content document is `README.md`; if the `index` field is set in the metadata, those files are used instead (as an override, not additive). The concatenated text is truncated to `max_embed_chars` before being sent to ollama.

The model used for embeddings is configurable. `qwen3-embedding` is the current default; it significantly outperforms `nomic-embed-text` on semantic depth, especially for domain-specific or proper-noun-heavy queries.

Content hashing (SHA-256) is used for change detection: `sf sync` skips directories whose content hasn't changed since the last embedding.

### Configuration

All settings have sensible defaults and are optionally overridden via a TOML file at the platform config directory (`~/.config/sf/config.toml` on Linux, `~/Library/Application Support/sf/config.toml` on macOS). The database lives at the platform data directory. `SF_CONFIG` names a different config file, which must exist: the default file's absence means "use the defaults", but a named file's absence means a mistyped path, and falling back would quietly act on the real registry. A set but empty `SF_CONFIG`, as an unset shell variable produces, is an error for the same reason.

## Design decisions

**Flat hierarchy with random keys.** The core premise. Meaning lives in metadata and documents, not in paths. This eliminates the organizational rot that comes with hierarchical filesystems and makes every directory address permanent.

**Key format in one place.** `keys::is_valid` is the sole definition of what a well-formed key looks like, and `keys::generate` the sole producer. Previously the format was asserted by a regex inside `audit` and reproduced by a formatting string inside `new`. Centralizing it dropped the `regex` dependency, whose only use was a six-character match. `keys::normalize` accepts either letter case, since on a case-insensitive filesystem `A3F1C2` and `a3f1c2` are the same directory; everything stored is lowercase.

**The row is shaped like the file.** `upsert_directory` takes a `&DirMeta` rather than a list of columns, and `DirectoryRow::mirrors` is the single definition of whether a row still agrees with a file. Several mirrored fields are strings that would be interchangeable at a call site with no type error, and a swap that compiles is exactly the bug the mirror should not have. With the struct passed whole, adding a mirrored field touches one file and no call site.

The cost is that `db` depends on `meta`. That direction is defensible — the table exists to mirror the file — but it is worth naming, since `db` also depends on `embed` for `EmbeddingIdentity` and the storage layer should not accumulate many more of these.

Search filters follow the same reasoning. `search_directories` takes a `DirectoryFilter`, which `main` builds from the command line and `search` passes along untouched, so a new filter is a field, a clause, and a flag.

**Status is a string in the file and an enum on the command line.** `DirMeta` holds whatever text the file has, and validation judges it, as with `created`; a typed field would turn a misspelled status into a parse failure for the whole file. An unrecognized status is an error rather than a warning because it fails silently, never matching any `--status` filter. The row stores the field as written, NULL included, and the query supplies the default of active, so `mirrors` still compares like with like.

**Metadata lives in one place.** Before v0.3, each directory carried its own `.meta.json`, so every copy had its own version and nothing said which was right. Now the registry's key file is the only one there is. sf never reads metadata from inside a directory, not even to import it, so a leftover `.meta.json` is ordinary content.

**The marker decides what is a copy.** A directory counts as a copy of a registered key only if its marker says so. The name alone isn't enough: the drives hold years of unregistered directories, and an old one that happens to share a registered key's name may have diverged long ago. So an unmarked copy is reported and never registered, with one exception: where the primary is recorded, the marker must have been lost since, as `git clean -fd` would do, and `sf import` puts it back. A root recorded as holding a replica doesn't get the same benefit of the doubt, because the replica may be a backup in some other form, with an unmarked older directory beside it. For the same reason a marker that arrives inside a cloned repository is refused.

**sf leaves other repositories to their owners.** A marker in a git repository shows up there as untracked. sf used to list it in the clone's `.git/info/exclude`, but that is the user's file, and git's own setting for ignoring a name everywhere does the same for all repositories at once. So the marker is the only thing sf adds to a directory, and the registry is the only repository it changes.

**The registry is one of the directories it tracks.** It has a key, so it can be searched for, visited, and referred to permanently, and several registries can sit side by side with the config naming the one in use. The cache mirrors one registry at a time, so switching takes an `sf sync`, which drops the rows of the previous one.

**Creating a registry is explicit.** `sf init` could have been implicit in the first `sf new`, but then a missing `registry` setting, or a new machine where the registry should have been cloned from a drive, would quietly start a second, unrelated history.

**TOML, edited in place.** Key files are read through serde, and sf writes one that way only when it composes it from nothing. Changing an existing file by serializing it would drop comments and custom formatting, so such changes go through `toml_edit`, which alters only the value in question. The hazard TOML brings is that a top-level field added below the `[created]` header silently becomes part of that table. `Created` therefore refuses unknown fields, unlike `DirMeta`, which keeps them.

**Key files can gain fields without a new schema number.** sf keeps top-level fields and tables that it doesn't know, and ignores files in the registry that it doesn't know, so a registry written by a later version still works with an earlier one. `schema` should go up only when an earlier sf would misread a file, since that sf then refuses it. A new value of `status` isn't such an addition: earlier versions report it as an error and skip the directory.

**sf has no opinion on signing.** Commits are made with a plain `git commit` in the registry, so `commit.gpgsign`, hooks and identity come from the user's git configuration, and can be set for the registry alone with `git config` there.

**SQLite over flat files.** The cache stores metadata, embeddings, and visits in a single file. This is simpler than managing multiple flat files and makes filtered queries trivial. The `rusqlite` crate with the `bundled` feature compiles SQLite into the binary, so there are no runtime dependencies.

**Embedding backends behind a trait.** Commands take a `&dyn EmbeddingClient`, constructed from config in `main`. `sf edit` constructs its own, and only once the edit is committed, so that missing credentials can't get in the way of editing. The ollama backend is the default; the openai backend exists for machines where running ollama isn't approved, and authenticates via OAuth2 client credentials (corporate-gateway style) with the id and secret taken from environment variables and tokens cached in memory. Requests are bounded by explicit connect and overall timeouts so a wedged server fails fast instead of hanging.

**Per-embedding backend and model tracking.** Every embedding records the backend and the model that produced it, as two columns rather than one qualified string. A single string was considered and rejected: ollama model names already use a colon for tags (`qwen3-embedding:8b`), so a `backend:model` stamp would need a split-on-first-colon rule, and rewriting existing values would mean guessing which backend produced rows written before the distinction existed. Separate columns make the migration an `ADD COLUMN`, leave every stored value untouched, and let mismatch messages name both halves.

Staleness is per row — content hash, backend, or model changed — so a switch of either re-embeds exactly what needs it on the next `sf sync`, and search refuses to compare vectors across identities. No global marker or bulk clear is needed. `EmbeddingIdentity` is the single place the pair is derived from config and compared against storage, so sync's notion of stale and search's notion of skippable cannot drift apart. Columns absent from older rows are grandfathered independently: a NULL backend matches any backend, a NULL model matches any model.

Two backends serving the same model name are treated as separate vector spaces. Qualifying further by gateway host would distinguish two OpenAI-compatible endpoints serving different vectors under one model name, but that stamp would churn whenever a URL changed, and the second column makes it cheap to revisit if it ever bites.

**Document reads stay inside the directory.** Whatever sf reads as a README or `index` file is sent to the embedding backend, which may be remote, and a cloned repository can bring its own symlinks. So `embed::content` reads only through `confine::resolve_file`, which canonicalizes both the directory and the target and refuses a target that isn't beneath it. Symlinks that stay inside, such as a README pointing into `docs/`, still work, and so does a keyed directory that is itself reached through a symlink. An escaping `index` entry is a validation error, since it is wrong in the metadata; an escaping README is only skipped, with a notice.

**Ollama over built-in models.** Embedding models are large and change rapidly. Delegating to ollama keeps the binary small and lets users swap models without recompiling. The tradeoff is a runtime dependency on ollama, but anyone running local AI tools likely already has it.

**A context for commands that need most of it.** The registry, the cache, the locator and the config are built once in `main`. Commands that need three or more of them take a `Context`, a copyable struct of references, and name what they use by destructuring it on their first line. Commands that need only one or two still take those directly, so a signature like `reserve`'s says that it can't touch the cache.

**Stdout/stderr separation.** The binary writes the selected path to stdout and all UI (picker, warnings, progress) to stderr. This lets shell wrappers capture the path cleanly while the user sees the interactive menu.

**No TUI framework.** The picker uses raw terminal mode directly via libc, same as cdm. This avoids a dependency on ratatui or similar and keeps the interaction model simple: print a numbered list, read a digit, done. Ctrl-C is read as a key like `q` rather than left to end sf, because bash doesn't restore the terminal when a program in a command substitution is killed.

**Visit tracking scoped to sf.** Unlike cdm which hooks into every `cd`, sf only records visits when a directory is selected through its own picker. This keeps the co-access graph focused on intentional navigation rather than incidental directory changes. However, integration with cdm's history is planned as an option (see future directions).

**Backups are made by a command in the config.** sf knows which directories there are, where each primary is, and which roots are connected. How to copy them is a matter of taste and circumstance, and what is available differs between machines. Building in restic would tie sf to one program, and a trait with one implementation would be a guess at what others need. A command and an exit code are enough for `push`, and lines of keys and times for `list`. The price is that sf can't explain a failure beyond passing on what the program printed. The commands are in the config rather than in the registry because they belong to the machine.

**A keyed directory tagged as a cache isn't backed up.** With `--exclude-caches`, restic saves only the tag of such a directory and exits with 0, so sf would record a replica that holds nothing. sf can't tell whether the configured command skips caches, so it refuses in either case: a needless refusal is visible and easily resolved, and an empty backup is neither. The signature is checked, as the specification asks. The cost is one attempt to open a file per directory.

**Only a push records a backup.** An audit records the marked directories it finds, but not the backups that `list` reports. restic exits with 3 if it couldn't read some of the files, yet keeps the snapshot, and nothing in its listing distinguishes that from a complete one. Only the exit code does, and only the push sees it.

**Locations are observed, not configured.** The lists of roots in a key's file record where copies were found or made. An early draft of the plan had a registry-wide list of default replicas instead, but a list of what should exist says nothing about what does, and the two would have needed reconciling. sf adds to the lists but never removes from them: a copy that has disappeared from a connected root is exactly what an audit is for.

**One primary by construction.** `primary` is a single name and `replicas` an array, both plain top-level fields. The plan's array of tables, each with a role, could have expressed two primaries, and would have needed a check to forbid it.

**Roots have an ID and a name.** The ID identifies the root on disk, since paths and volume names change. The name is what people read, and is all that key files contain. `roots.toml` maps one to the other. Renaming a root would mean rewriting every key file that mentions it, so there is no command for that.

**A lost root can be reattached.** `.sf-root` lies beside the keyed directories and not in one, so no backup has it. After a restore, the primaries would all be recorded on a root that no longer exists, and adding the new place under a new name would record them as replicas. So `sf roots add` with the name of a root that isn't connected gives the new place the old ID. It asks first and shows how many directories are recorded and how many were found, because sf can't tell a restored root from an unrelated folder while the real one is unplugged. When the contents root is unknown, messages suggest the name under which the registry records its own primary.

## Building

```
cargo build --release
```

### Running tests

```
cargo test
```

Unit tests live alongside the modules they cover: NPMI co-access semantics, cosine similarity, text truncation and the embedding byte codec, metadata parsing, and database behavior (migrations, filters, model-currency rules) against in-memory SQLite.

End-to-end tests are in `tests/cli.rs`. Each runs the real binary against its own throwaway registry, named through `SF_CONFIG`, with git's configuration isolated from the machine's, and a fake ollama server on a local port, which embeds a text as its word counts and records what it was sent. The binary is run without a controlling terminal, so the picker prints its list and returns instead of waiting for a key; selecting from the picker is still only tested by hand. Backups are made by a small shell script that copies directories, so neither restic nor `jq` is needed.

`tests/install.rs` runs `install.sh` against a local folder in place of a release, with a fake `curl` that copies from it. The installer moves the new binary into place instead of writing over the old one, because macOS remembers the signature of the old file and may kill the new program.

CI runs all of these on Linux and macOS.

### Making a release

Tag and push:

```
git tag v0.1.0
git push origin v0.1.0
```

The GitHub Actions release workflow builds for Linux x86_64, macOS x86_64, and macOS aarch64, then publishes tarballs to a GitHub release, along with their checksums in `SHA256SUMS`. `install.sh` refuses to install anything that doesn't match them. That catches a damaged or swapped tarball, but not a compromised release, since both come from the same place. The installer fetches the latest release, so its version on `main` must not expect files that the latest release doesn't have yet.

The workflows use only GitHub's own actions, each pinned to a full commit SHA, since a tag can be moved to different code. The Rust toolchain and the release itself are handled by `rustup` and `gh`, which the runners already have. Only the job that publishes can write to the repository, and it runs no code from it. To update an action, look up the commit of its new version and change the SHA and the comment together.

## Future directions

**Topic modeling.** Clustering directories by embedding similarity to discover emergent groupings. Two complementary signals: semantic clustering (HDBSCAN over embedding vectors) and behavioral clustering (community detection over the NPMI co-access graph). Could surface as `sf topics`, or as search boosting within clusters, or as tag suggestions.

**Multi-resolution embeddings for topic modeling.** The primary embedding (purpose + README, truncated) is optimized for search. Additional documents listed in the `index` field could feed separate embeddings used only for clustering — a directory becomes a cloud of points in embedding space. Two directories whose primary embeddings are distant might share document-level embeddings that link them in topic space.

**Co-access via cdm history.** Read `~/.cd_history` from cdm, filter to paths matching managed directories, normalize paths across drives to the same key, and feed into NPMI computation. Config option: `coaccess_source = "cdm" | "sf" | "both"`. Advantages: ~2 years of existing history; path normalization across mount points (sf knows that `~/contents/abc123` and `/Volumes/drive/contents/abc123` are the same key).

**Variable co-access windows.** The current NPMI uses a fixed small window (default 3) for workflow neighbors. A larger window (50-100) would capture temporal co-occurrence — directories developed during the same period. Could be exposed as `sf coaccess <key> --wide`.

**Hybrid search.** Combining semantic search with literal substring matching on the purpose field. Catches cases where the embedding model doesn't recognize domain-specific terms but the word appears verbatim in metadata.

**Maturity/health scoring.** Automatically distinguish active projects from abandoned ones. Signals: doc completeness, file modification recency, git commit activity, co-access recency. Could surface in `sf info` or as a search filter (`sf search --active`).

**Query caching.** Cache recent query embeddings in SQLite to avoid hitting ollama on repeated searches. Low priority — cold start is ~2 seconds (model reload), subsequent queries are fast.
