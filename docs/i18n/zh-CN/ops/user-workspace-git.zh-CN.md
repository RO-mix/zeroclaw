# 用户工作区 Git（嵌套仓库）

ZeroClaw 将 **两类 Git 用途** 分开：

1. **本仓库** — ZeroClaw 源码树。`~/.zeroclaw/` 下的本地状态不应纳入此仓库（见根目录 `.gitignore`）。

2. **代理工作区目录** — 配置项 `workspace_dir`（默认 `~/.zeroclaw/workspace`）。在首次执行 `Config::load_or_init()` 时，若该目录下没有 `.git`，ZeroClaw 会在其中执行 `git init` 并写入一份简单的默认 `.gitignore`。

### `config.toml` 的读取位置

守护进程 **并非总是** 使用 `~/.zeroclaw/config.toml`。若 `ZEROCLAW_WORKSPACE` 指向的目录中已存在 `config.toml`，则使用该文件（workspace 根布局），代理文件位于 `<workspace>/workspace/`。`ZEROCLAW_CONFIG_DIR` 与 `active_workspace.toml` 同理。详见配置参考中的 [Config path resolution](../../reference/api/config-reference.md#config-path-resolution)。

该嵌套仓库用于 **用户项目与代理产生的文件修改**，而非上游 ZeroClaw 开发。这样 shell/git 工具可在工作区内操作，而不会影响包含 `Cargo.toml` 的源码检出。

要求：

- 若需自动初始化，`PATH` 中需有 `git`；若无 `git`，将跳过初始化（debug 级别日志）。

- 若您已用自有 Git（或其他版本系统）管理 `workspace_dir`，保留或添加 `.git` 即可 — ZeroClaw 不会再次初始化。
