# upload_to_gerrit

Rust-based CLI tool for batch uploading repo mirror repositories to a Gerrit server.

Replaces the original `upload_to_gerrit.sh` Bash script with significant improvements:

- **TOML config file** support with CLI overrides
- **Concurrent execution** via tokio async runtime
- **Automatic retry** with exponential backoff + jitter
- **Detailed logging** with per-project timing and transfer statistics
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

| Parameter | CLI flag | TOML key | Default |
|-----------|----------|----------|---------|
| Mode | `-m` | `mode` | `commit` |
| Source ref | `-s` | `source_ref` | `HEAD` |
| Concurrency | `--concurrency` | `concurrency` | `10` |
| Retry count | `--retry` | `retry_count` | `3` |
| Retry delay | `--retry-delay` | `retry_delay_secs` | `5` |
| Manifest repo path | `--manifest-repo` | `manifest_repo_path` | (none) |
| Manifest fetch URL | `--manifest-fetch` | `manifest_fetch_url` | (none) |
| Manifest review URL | `--manifest-review` | `manifest_review_url` | (none) |
| Auto commit | `--auto-commit` | `auto_commit_manifests` | `false` |
| Verbose | `-v` | — | `false` |
| Resume | `--resume` | — | `false` |
| Log file | `--log-file` | `log_file` | `upload.log` |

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
7. **Manifest modification** (optional) — Updates manifest XML, creates branches, commits

## Resume Support

If interrupted (Ctrl-C), progress is saved to `.upload_to_gerrit_state.json`. Resume with:

```bash
upload_to_gerrit --resume -c my_config.toml
```

If all projects complete successfully, the state file is automatically removed.

## Log Output

- **Terminal**: INFO level with color, showing progress
- **Log file**: DEBUG level with millisecond timestamps, for detailed post-mortem

All log output is in **English** only.

## Requirements

- Rust 1.85+ (2021 edition)
- Git and Git LFS installed on the system
- SSH access to the target Gerrit server

## Project Structure

```
src/
├── main.rs      — CLI parsing (clap), flow orchestration
├── config.rs    — TOML config + CLI merge
├── logger.rs    — File + terminal logging (fern)
├── manifest.rs  — Manifest XML parsing and modification
├── gerrit.rs    — Gerrit SSH operations
├── git_ops.rs   — Git/LFS command wrappers
├── task.rs      — Concurrent task execution, retry, state file
└── stats.rs     — Statistics collection and summary reporting
```
