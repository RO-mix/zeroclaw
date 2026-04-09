# User workspace Git (nested repo)

ZeroClaw keeps **two different Git concerns** separate:

1. **This repository** — the ZeroClaw source tree. Local state under `~/.zeroclaw/` is not tracked here (see root `.gitignore`).

2. **The agent workspace directory** — configured as `workspace_dir` (default `~/.zeroclaw/workspace`). On first `Config::load_or_init()`, if that directory has no `.git`, ZeroClaw runs `git init` there and writes a small default `.gitignore`.

### Where `config.toml` is read from

The daemon does **not** always use `~/.zeroclaw/config.toml`. If `ZEROCLAW_WORKSPACE` points at a directory that already contains `config.toml`, that file is the active config (workspace-root layout), and agent files live under `<workspace>/workspace/`. The same applies to `ZEROCLAW_CONFIG_DIR` and `active_workspace.toml`. See [Config path resolution](../reference/api/config-reference.md#config-path-resolution) in the config reference.

That nested repository is for **user projects and agent-made file edits**, not for upstream ZeroClaw development. It lets shell/git tools and workflows operate inside the workspace without touching the checkout that contains `Cargo.toml`.

Requirements:

- `git` must be on `PATH` for auto-init to succeed; if `git` is missing, init is skipped (logged at debug level).

- If you already manage `workspace_dir` with your own Git (or another VCS), leave or add a `.git` directory — ZeroClaw will not re-initialize.
