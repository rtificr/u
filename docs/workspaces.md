# U workspaces

Use a workspace to develop applications and libraries together. This example creates an application that imports the starter library and prints `42`.

```sh
ulang new suite --workspace
cd suite
ulang new packages/math-tools --lib
ulang new packages/app
ulang -p app add --path ../math-tools
ulang run -p app -c 'use math_tools; print(math_tools.add(17, 25))'
ulang workspace list
ulang test --workspace
```

The root `u.toml` groups the projects. Each package has its own `u.toml`, `u.lock` and `src/`. The app declares a path dependency on the sibling package. For a permanent import, put the same code in `packages/app/src/main.u` and run `ulang run -p app`.

## Choose a package

`-p app` and `--package app` select the member whose `[package].name` is `app`. Names are unique within a workspace. For `run`, `test`, `check`, `doc` and `fmt`, either position works. For example, `ulang run -p app` and `ulang -p app run` run the same application. Use `ulang test --workspace`, `ulang check --workspace` or `ulang fmt --workspace --check` to visit all members.

For package management, put the member selector **before** the command. If your app uses a U library from a registry, `ulang -p app update -p vector-tools` selects the application first, then updates the `vector-tools` dependency. Relative paths are resolved inside the selected member. In the example above, `../math-tools` is relative to `packages/app`. Arguments after `--` go to the program unchanged.

| Goal | Command |
| --- | --- |
| List names, versions and paths for tools | `ulang workspace list --json` |
| Add a PyPI library just to the app | `ulang -p app add numpy` |
| Run the app with arguments | `ulang run -p app -- --epochs 5` |
| Remove a U library by its dependency key | `ulang -p app remove --native math-tools` |
| Verify the member locks | `ulang --workspace lock --check` |
| Install every member from current locks | `ulang --workspace sync --locked` |
| Browse one member’s [API reference](documentation.md) | `ulang doc -p math-tools --open` |
| Test every member’s examples | `ulang test --doc --workspace` |
| Check and test every member | `ulang check --workspace` then `ulang test --workspace` |

`--workspace` runs each command in package-name order and stops on the first failure. Earlier successful operations remain in place. It supports `check`, `test`, `doc`, `fmt`, `info`, `sync`, `lock`, `fetch`, `update`, `tree`, `list`, `build`, `metadata`, `check-env`, `outdated` and `audit`. Select a single member to run a program, edit dependencies or publish a package.

Commit each member's lockfiles. Members share the central [U package cache](packages.md) and [uv cache](python-packages.md). Python projects keep their own `pyproject.toml`, `uv.lock` and `.venv/`, so different members can require different versions. One workspace command invokes the same resolver and environment selection as each ordinary member command.

## Select a manifest directly

Use `--manifest-path` with `run`, `test`, `check`, `doc` or `fmt` to select a package without discovering its workspace. The path is relative to your current directory. U runs the command from the selected package directory, so source paths are relative to that package. Choose one of `--manifest-path`, `-p` and `--workspace` for the invocation.

```sh
ulang run --manifest-path packages/app/u.toml
ulang check --manifest-path packages/app/u.toml src/main.u
```

## Configure membership

Run `ulang init --workspace` in an existing folder without a manifest. Both workspace creation commands generate an empty `packages/` directory and this virtual root manifest.

```toml
[workspace]
members = ["packages/*"]
```

To include an existing root package, add a `[workspace]` section to its `u.toml`. A root with `[package]` automatically participates unless you add `"."` to `exclude`.

```toml
[workspace]
members = ["apps/*", "libs/*", "tools/generate"]
exclude = ["apps/scratch"]
```

A star matches one directory level. Globs skip hidden directories and non-project folders. Explicit members require `u.toml`. Use relative paths with forward slashes. Symlinks, parent traversal and duplicate members are rejected. The closest ancestor declaring `[workspace]` governs the command. From another directory, `ulang workspace list --project suite` lists that workspace without changing directories.
