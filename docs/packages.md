# Packages in U

If you know Cargo, start with `ulang new`, `ulang add`, `ulang run` and `ulang test`. **A bare package name selects PyPI.** Use `--path`, `--git` or `--native` to add a U library. For an existing directory, start with `ulang init`.

## Your first Python dependency

Put a [Python-enabled build of U](../README.md#build-and-run) and [uv](https://docs.astral.sh/uv/getting-started/installation/) on `PATH`. Start in a directory where you want to create a project.

```sh
ulang new lab
cd lab
ulang add numpy
cat > src/main.u <<'U'
use numpy as np
print(np.array([19, 23]).sum().item())
U
ulang run
ulang test
```

`ulang run` prints `42`. The first `add` creates a project environment automatically. No shell activation is required. Run `ulang python-info` to confirm the interpreter and `ulang tree` to see the selected versions.

For PyTorch, use `ulang add torch` or `ulang add torch --torch-cpu` for CPU wheels on Linux. The [Python package guide](python-packages.md) covers package indexes, dependency groups and extras. To try a Python package for just one invocation, use `ulang run --with pygments -c 'use pygments; print(pygments.__version__)'`.

## Your first U dependency

From inside `lab`, create a sibling library. The generated `src/lib.u` exports an `add` function.

```sh
ulang new ../vector-tools --lib --name vector-tools
ulang add --path ../vector-tools
ulang run -c 'use vector_tools; print(vector_tools.add(19, 23))'
ulang tree --native
```

The program prints `42`. U maps hyphens to underscores for the library import. Path dependencies use the live source tree, so edits take effect on the next run. Compare `lab/u.toml` with this manifest.

```toml
[package]
name = "lab"
version = "0.1.0"

[dependencies]
vector-tools = { path = "../vector-tools" }
```

Use `--name vec` when adding the library to import it as `use vec`. A U development dependency added with `--dev` goes in `[dev-dependencies]`. Consumers of your library do not inherit those requirements. Python requirements live in the adjacent `pyproject.toml` so other Python tools can read them.

Keeping both packages in one repository? A [workspace](workspaces.md) lets you select a package with `ulang -p lab run` or test every member with `ulang --workspace test`.

## Switch from a path to a release

Continuing in `lab`, publish into a directory you control. Pick a fresh registry for this exercise. A published name and version cannot be overwritten.

```sh
export ULANG_REGISTRY="$PWD/../u-registry"
(
    cd ../vector-tools
    ulang test
    ulang build --locked
    ulang publish --dry-run
    ulang publish
)
ulang search vector
ulang add --native 'vector-tools@^0.1'
ulang run -c 'use vector_tools; print(vector_tools.add(19, 23))'
```

The new requirement replaces the path entry under the same name. `ulang build` checks the sources and creates a portable `.upkg` source archive. `ulang publish` writes to a local registry directory. See [archives and registries](u-archives.md) for the file list, default location and trust model.

For a U library hosted in Git, use `ulang add --git "$REPO_URL" --tag v1.0.0` with your repository and tag. You can also select a branch with `--branch` or a commit with `--rev`. U records the exact commit in `u.lock`. Run `ulang update --native NAME` to advance a branch dependency.

## Day-to-day commands

| Task | Python | U |
| --- | --- | --- |
| Add a library | `ulang add numpy` | `ulang add --native vector-tools` |
| Pin an exact version | `ulang add numpy@2.3.1` | `ulang add --native --exact vector-tools@0.1.0` |
| Accept compatible versions | `ulang add 'numpy@^2.0'` | `ulang add --native 'vector-tools@^0.1'` |
| Update within the requirement | `ulang update numpy` | `ulang update --native vector-tools` |
| Focus on one dependency | `ulang tree -p numpy` | `ulang tree -p vector-tools` |
| Find dependents of a package | `ulang tree -p numpy --invert` | `ulang tree -p vector-tools --invert` |
| Remove a dependency | `ulang remove numpy` | `ulang remove --native vector-tools` |
| Show installed packages | `ulang list --python-only` | `ulang list --native` |
| Export resolved versions | `ulang export -o requirements.txt` | `ulang metadata` |
| Locate the shared cache | `ulang cache dir` | `ulang cache --native dir` |

U registry requirements follow Cargo’s SemVer rules. A version like `0.1.0` permits compatible releases by default. U selects one version or Git source per package name, so all constraints on that package must overlap. A full Python shorthand like `numpy@2.3.1` pins that release. Use `ulang update --dry-run` to preview updates across the project.

Use `ulang update -p NAME` or `ulang tree -p NAME` for either kind of dependency. In a mixed project, a matching U package or alias takes precedence. Use `--python-only` or `--native` to choose explicitly. Put `-p` **before** the command to select a workspace member, as in `ulang -p lab tree -p numpy`.

## After a clone or pull

Commit `u.toml` and `u.lock` alongside `src/` and `tests/`. For Python packages also commit `pyproject.toml` and `uv.lock`. Keep `.u/`, `.venv/` and `dist/` out of Git. A new machine needs any sibling path dependencies and access to the registry or Git sources that the lock references.

```sh
ulang sync --locked
ulang check
ulang test
ulang run
```

`sync --locked` refuses to change the locks. After intentionally editing a manifest, run `ulang sync` and review the lockfile diff. Use `ulang lock` for resolution without installing, `ulang lock --check` to check the locks and `ulang sync --check` to check the installed state. Static commands such as `ulang check` never install packages.

## Shared caches and offline use

Each project has its own `.venv/` for Python and `.u/packages/` for installed U sources. uv shares downloaded and built Python packages across projects. U shares archives by SHA-256 digest. Override the cache locations with `UV_CACHE_DIR` and `ULANG_CACHE_DIR`. Use `ulang cache --native size` to check disk usage and `ulang cache --native verify` to validate the archives.

uv can reuse cached wheel contents through copy-on-write clones or hard links. Keep the cache and environments on the same filesystem for the best disk reuse. Avoid editing installed packages directly.

Before disconnecting, run these commands on the target machine.

```sh
ulang fetch
ulang sync --locked --offline
ulang run --locked --offline
```

`fetch` checks the committed locks and fills both shared caches. It leaves the project’s `.venv` and installed U sources alone. uv prepares the selected wheels in a temporary environment for the current platform and CPython version. Builds from source can run build hooks, so use trusted dependencies. Keep local path dependencies available.

Use `ulang fetch --native` or `ulang fetch --python-only` for one ecosystem. Select the same groups and extras as the later sync, or prefetch optional dependencies with `ulang fetch --all-groups --all-extras` if they are mutually compatible. A new Python requirement may still need index metadata even if a compatible wheel is cached.

A U package downloaded from a registry can be added to another project with `ulang add --native --offline NAME` using the same registry path. For Git, U reuses downloaded commits per repository. An online branch or tag lookup checks its current tip. An offline remote lookup uses the last observed reference, if available. A committed `u.lock` pins the exact archive even after the branch moves.

Run `ulang vendor` to copy the locked U archives into a `vendor/` directory that can travel with the project. Restore them with `ulang sync --native --locked --offline --vendor vendor`. Python wheels and local path dependencies are separate.

## Diagnose a missing import

Run `ulang doctor` from the project or use `ulang doctor --project lab --json`. It verifies the installed U sources against `u.lock`, shows the shared cache locations, and checks that the selected Python environment matches the embedded CPython version. It reads package metadata and asks uv for its version and cache directory offline. It never installs packages or imports Torch.

The command exits with a failure status for errors such as a missing required lock or incompatible environment. Warnings leave the status successful. For example, a locked Torch package may belong to an unselected extra. A pure U project works without uv. Use `ulang sync --check` to verify Python dependency freshness.

If an import fails, check `ulang info`, `ulang python-info` and `ulang list` from the project root. If a U dependency is missing, run `ulang sync --native` and check the spelling of its import.

If `use torch` works in the terminal but VS Code still reports a missing import, compare the editor’s selected interpreter with `ulang python-info`. An explicit interpreter overrides automatic discovery. Select the project's `.venv` if needed and run **U: Refresh Python Imports**. The [VS Code extension](../editors/vscode-u/README.md#manage-project-packages) also provides **U: Sync Packages** in a trusted project.
