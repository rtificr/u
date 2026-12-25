# The `ulang` command

Build the CLI from the repository root with `cargo build --locked -p u-cli`. The [build guide](../../README.md#build-and-run) lists Python requirements and standalone options. Run `target/debug/ulang --help` to see every command.

- [Using U](../../docs/using-ulang.md) covers scripts, the REPL, testing and static checks.
- [Packages in U](../../docs/packages.md) shows how to create a project and install dependencies from PyPI, a local path, Git or a U registry.
- [Python packages](../../docs/python-packages.md) describes how uv manages Python versions, environments and shared caches.
- [U archives](../../docs/u-archives.md) covers the source package format and local publishing.

The CLI shares manifest and import resolution with the language server through `u-project`. Package commands live in `src/packages/`. Static analysis and formatting never install packages. The Python package integration tests use real uv with local wheels when uv is on `PATH`.

```sh
cargo test --locked -p u-cli --test native_packages --test git_packages --test uv_packages
```
