# upload_to_gerrit

Rust-based CLI tool for batch uploading repo mirror repositories to a Gerrit server.

Replaces the original `upload_to_gerrit.sh` Bash script with significant improvements:

- **TOML config file** support with CLI overrides
- **Concurrent execution** via tokio async runtime
- **Progress display** — spinner bars for active tasks + overall progress bar + inline error messages
- **Automatic retry** with exponential backoff + jitter
- **Detailed file logging** with per-project timing and transfer statistics (DEBUG level, millisecond timestamps)
- **Multi-branch support** — create multiple branches from a single source reference
- **Automatic manifest XML modification** — update `fetch`, `review`, `revision` attributes
- **Resume support** — interrupt with Ctrl-C and resume with `--resume`

## Installation

```bash
cargo build --release
```

Binary is at `target/release/upload_to_gerrit`.

## Quick Start

### Using a config file (recommended):

```bash
# Copy the example config and edit it
cp config.example.toml my_config.toml
vim my_config.toml

# Run
upload_to_gerrit -c my_config.toml
```

### Using command-line arguments:

```bash
upload_to_gerrit \
    --mode commit \
    --gerrit-url ssh://admin@localhost:29418 \
    --parent test/projects \
    --manifest /path/to/default.xml \
    --mirror-root /path/to/mirror \
    --branch main \
    --branch develop \
    --source-ref HEAD
```

### Dry-run mode:

```bash
upload_to_gerrit --mode dry-run -c my_config.toml
```

## Configuration Reference

See `config.example.toml` for a complete example with all options and their descriptions.

### Required parameters:

| Parameter | CLI flag | TOML key | Description |
|-----------|----------|----------|-------------|
| Gerrit URL | `-g` | `gerrit_url` | SSH URL to Gerrit server |
| Parent project | `-p` | `parent_project` | Parent project path on Gerrit |
| Manifest path | `-f` | `manifest_path` | Path to repo manifest XML |
| Mirror root | `-r` | `mirror_root` | Local mirror directory |
| Target branches | `-b` (repeatable) | `target_branches` | Branch(es) to create |

### Optional parameters:

| Parameter | CLI flag | TOML key | Default | Note |
|-----------|----------|----------|---------|------|
| Mode | `-m` | `mode` | `commit` | |
| Source ref | `-s` | `source_ref` | `HEAD` | |
| Concurrency | `--concurrency` | `concurrency` | `10` | Max concurrent tasks; also controls spinner count in the UI |
| Retry count | `--retry` | `retry_count` | `3` | |
| Retry delay | `--retry-delay` | `retry_delay_secs` | `5` | Seconds; uses exponential backoff |
| Manifest repo path | `--manifest-repo` | `manifest_repo_path` | (none) | Local path to manifests git repo |
| Manifest fetch URL | `--manifest-fetch` | `manifest_fetch_url` | (none) | **Full URL** for `<remote fetch="...">` |
| Manifest review URL | `--manifest-review` | `manifest_review_url` | (none) | **Full URL** for `<remote review="...">` |
| Manifest push project | `--manifest-push-project` | `manifest_push_project` | `<parent>/manifests` | **Project path** (NOT a URL!) |
| Manifest push tag | `--manifest-push-tag` | `manifest_push_tag` | (none) | Tag name created/updated at the new commit |
| Auto commit | `--auto-commit` | `auto_commit_manifests` | `false` | |
| Force push | `--force-push` | `force_push` | `true` | |
| Skip validation | `--skip-validation` | `skip_validation` | `true` | |
| Verbose | `-v` | — | `false` | Enables detailed console output (file log is always DEBUG) |
| Resume | `--resume` | — | `false` | |
| Log file | `--log-file` | `log_file` | `upload.log` | Timestamp appended if exists |

## How It Works

1. **Config loading** — TOML file is read, CLI arguments override TOML values
2. **Parent project creation** — Creates the parent project hierarchy on Gerrit via SSH
3. **Manifest parsing** — Extracts all `<project>` elements, deduplicates by name
4. **Repo location** — Finds each project's local repo in the mirror directory (bare `.git` or workspace)
5. **Concurrent migration** — For each project:
   - Creates the Gerrit sub-project via SSH
   - Fetches LFS objects from origin, pushes to Gerrit
   - Pushes first branch (objects + tags + notes)
   - Pushes additional branches (ref only — objects already on server)
6. **Summary report** — Success/failure counts, LFS transfer sizes, timing
7. **Manifest modification** (optional) — Updates `<remote>` and `<default>` elements in manifest XML, commits each branch, pushes to a **new Gerrit project** (not back to the original origin remote), and optionally creates/updates a tag at the new commit

## Terminal Display

During concurrent execution, the terminal shows a progress display:

```
--- Starting migration ---

  ⠋ parent/projectA                              LFS push to Gerrit
  ⠙ parent/projectB                              Creating Gerrit project
  ⠹ parent/projectC                              Pushing branch 'main' (full + tags + notes)

ERROR: parent/projectZ failed after 3 retries: connection timed out
WARNING: parent/projectX failed (attempt 1/3) - retrying in 5.0s...

Process [========>              ] 45/100 (ETA: 2m 30s)
```

- **Spinner bars** — one per concurrent worker slot, showing the current project name and stage
- **Main progress bar** — overall completion count with ETA
- **Inline errors/warnings** — appear above the bars without disrupting them, using `ERROR:` (red) and `WARNING:` (yellow) prefixes
- File logging continues at **DEBUG** level with millisecond timestamps for post-mortem analysis

## Manifest Modification (Repo Migration)

This is the core purpose of the tool: migrating repositories along with their repo manifests from an old server to Gerrit. The manifest modification feature:

1. Checks out each target branch in the local manifests repository
2. Updates the `<remote fetch="...">`, `<remote review="...">`, and `<default revision="...">` attributes
3. Commits the changes
4. Pushes to a **new project on Gerrit** — specifically `{gerrit_url}/{manifest_push_project}`
5. Optionally creates or moves a tag (`--force`) at the new commit and pushes it to Gerrit — useful when you want to preserve a release tag after modifying the manifest XML

### URL fields vs Project Path field

| Field | Type | Example |
|-------|------|---------|
| `manifest_fetch_url` | Full URL | `ssh://admin@gerrit.example.com:29418/my/projects` |
| `manifest_review_url` | Full URL | `http://gerrit.example.com:8080/my/projects` |
| `manifest_push_project` | **Project path** | `my/projects/manifests` |
| `manifest_push_tag` | Project tag | `my-release-tag` |

The first two (`fetch_url`, `review_url`) are written directly into the manifest XML's `<remote>` element as attribute values — they are **full URLs**.

`manifest_push_project` is a **Gerrit project path** used to construct the push destination:
`{gerrit_url}/{manifest_push_project}` → e.g. `ssh://admin@gerrit.example.com:29418/my/projects/manifests`

> **Common mistake:** Writing a full URL in `manifest_push_project` (e.g. `ssh://host:port/path`).
> The program will now automatically detect and strip the URL prefix, but for clarity it's best
> to use a plain project path. All examples in this document and `config.example.toml` show the correct format.

## Resume Support

If interrupted (Ctrl-C), progress is saved to `.upload_to_gerrit_state.json`. Resume with:

```bash
upload_to_gerrit --resume -c my_config.toml
```

If all projects complete successfully, the state file is automatically removed.

## Log Output

- **Terminal**: Progress bars during concurrent execution; startup messages, summary, and manifest-modification output use plain `println!`/`eprintln!`. Errors and warnings display inline above the progress bars without disrupting them.
- **Log file**: Full DEBUG-level output with millisecond timestamps — all project details, git/LFS command traces, and error diagnostics are written here for post-mortem review.

All log output is in **English** only.

## Requirements

- Rust 1.85+ (2021 edition)
- Git and Git LFS installed on the system
- SSH access to the target Gerrit server

## Project Structure

```
src/
├── main.rs      — CLI parsing (clap), thin entry point
├── lib.rs       — Core orchestration: run(), manifest modification
├── config.rs    — TOML config + CLI merge + path normalization
├── gerrit.rs    — Gerrit SSH operations (create-project)
├── git_ops.rs   — Git/LFS command wrappers (push, fetch, locate)
├── logger.rs    — File logging (fern, file-only) + log rotation
├── manifest.rs  — Manifest XML parsing and modification
├── stats.rs     — Statistics collection and summary reporting
├── task.rs      — Concurrent execution, retry, state file
└── ui.rs        — Terminal progress UI (TerminalUi + TaskUi)
```
