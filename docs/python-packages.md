# Python packages in a U project

Install [uv](https://docs.astral.sh/uv/getting-started/installation/) and put it on `PATH`, or set `ULANG_UV` to the executable's absolute path. Check it with `ulang uv --version`. These examples use uv 0.13.9.

```sh
ulang new experiment
cd experiment
ulang add numpy
ulang run -c 'use numpy; print(numpy.arange(4))'
ulang list
ulang check-env
```

The first `add` creates `pyproject.toml` beside `u.toml` if needed. uv resolves Python dependencies into `uv.lock` and installs them into the project's `.venv`. Commit both Python metadata files and ignore `.venv/`. U selects the CPython major and minor version linked into `ulang`. See `ulang python-info`. An incompatible environment needs to be moved aside before running `ulang sync`.

Projects share uv's download and build cache while keeping separate environments. Print the cache location with `ulang cache dir`. Set `UV_CACHE_DIR` to use a different shared cache. A cached compatible wheel can be reused during `ulang sync --offline`.

## Version constraints

U accepts ordinary Python requirements and a shorthand for numeric versions.

| Add command | Python requirement |
| --- | --- |
| `ulang add numpy@2.3.1` | `numpy==2.3.1` |
| `ulang add numpy@2.3` | `numpy==2.3.*` |
| `ulang add 'numpy@^2.0'` | `numpy>=2.0,<3` |
| `ulang add 'numpy@~2.3.1'` | `numpy>=2.3.1,<2.4` |
| `ulang add 'requests[socks]@^2.32'` | `requests[socks]>=2.32,<3` |
| `ulang add 'sample@^0.3.4'` | `sample>=0.3.4,<0.4` |
| `ulang add 'sample@^0.0.4'` | `sample>=0.0.4,<0.0.5` |

Extras work with the numeric shorthand. For markers, pre-releases, direct URLs or other constraints, use standard Python syntax such as `ulang add 'httpx[http2]>=0.28'`. Use `ulang add --exact numpy` to pin the version uv selects. The same numeric shorthand works with `ulang run --with`.

## PyTorch

On Linux, use `--torch-cpu` for CPU wheels from PyTorch’s official index. You can include ordinary PyPI packages in the same command.

```sh
ulang add torch numpy --torch-cpu
ulang run -c 'use torch; print(torch.arange(4))'
```

U configures the `pytorch-cpu` index with `explicit = true` in `pyproject.toml` before uv resolves dependencies. Only `torch` and any requested `torchvision` or `torchaudio` packages use that index. When you request either companion package with `--torch-cpu`, U includes `torch` as a direct dependency so uv selects the matching CPU build. You can pin versions as usual with `ulang add torch@2.16.0 --torch-cpu`. If you already have a different source for those packages, U asks you to review it before making changes.

Ordinary `--index NAME=URL` follows uv’s index priority rules. A repository with older copies of other packages can hide newer PyPI releases. If an existing `pytorch-cpu` entry should serve only its assigned packages, set `explicit = true` in its `[[tool.uv.index]]` table and run `ulang lock`. Use `ulang update requests` if an old Requests pin still points at that mirror. For other hardware and platforms see [uv's PyTorch guide](https://docs.astral.sh/uv/guides/integration/pytorch/).

## Everyday commands

| Goal | Command |
| --- | --- |
| Import existing requirements | `ulang add -r requirements.txt` |
| Pin a version | `ulang add "numpy==2.3.5"` |
| Add a development tool | `ulang add --dev pytest` |
| Add a named dependency group | `ulang add --group docs mkdocs` |
| Define an optional extra | `ulang add --optional plots matplotlib` |
| Install selected groups and extras | `ulang sync --group docs --extra plots` |
| Check the lock in CI | `ulang lock --check` |
| Cache the locked wheels before disconnecting | `ulang fetch --python-only` |
| Sync only if the lock is current | `ulang sync --locked` |
| Install from the existing lock and cache offline | `ulang sync --frozen --offline` |
| Inspect locked dependencies | `ulang tree` |
| Export pinned requirements | `ulang export -o requirements.txt` |
| Inspect installed distributions | `ulang list --format json` |
| Check for updates or known vulnerabilities | `ulang outdated` or `ulang audit` |
| Upgrade one package within its constraints | `ulang update numpy` |
| Upgrade all packages within their constraints | `ulang update` |
| Remove a dependency | `ulang remove numpy` |

Use `--offline` for cache-only operations. Auditing requires network access. `ulang tree`, `ulang export` and `ulang audit` read the existing Python lock by default. Run `ulang lock` after editing dependencies by hand.

## Project configuration and automatic setup

Edit the Python requirements directly in the existing `[project]` table of `pyproject.toml`. For example, these entries declare NumPy, a plotting extra and a testing group.

```toml
[project]
name = "u-experiment-env"
version = "0.1.0"
requires-python = ">=3.13,<3.15"
dependencies = ["numpy>=2,<3"]

[project.optional-dependencies]
plots = ["matplotlib"]

[dependency-groups]
tests = ["pytest"]
```

In `u.toml`, choose which groups and extras to install for `ulang sync`, `ulang update`, `ulang run`, `ulang test` and `ulang repl`. The same defaults apply to `ulang export`. The Python tree uses the selected groups and displays all extras. An explicit `--group` or `--extra` overrides that category. `--only-group` selects only the requested group.

```toml
[python]
auto-sync = true
groups = ["tests"]
extras = ["plots"]
```

U-generated Python projects opt in by default with `[tool.ulang]` and `managed = true` in `pyproject.toml`. Existing Python projects can opt in using the `u.toml` setting above. Set `auto-sync = false` to opt out.

Automatic setup uses the local cache and preserves unrelated packages. Use `ulang run --sync` to allow downloads, `--no-sync` to skip setup, or `--locked` to require current locks. Selecting a Python environment with `--python-env` or `ULANG_PYTHON_ENV` skips automatic Python setup.

Use `ulang run --with requests -c 'use requests; print(requests.__version__)'` for one invocation. Repeat `--with` for additional requirements. uv creates an isolated environment that includes the project's locked Python packages. These extra requirements leave the project dependencies and `.venv` unchanged. Run `ulang lock` before using `--locked` or `--frozen` in a new project.

## Environment ownership

`ulang venv` creates a project-local `.venv`. The first install or sync can create it automatically. U marks environments it creates with `.venv/.ulang-managed`. In these environments, a normal sync can remove unlisted packages. Use `ulang sync --inexact` to preserve them.

When a managed environment has configured groups or extras, `ulang remove` updates the lock and then syncs those selections. If the installation step fails, retry it with `ulang sync --locked`. To update dependencies and leave installed packages alone, use `ulang remove --no-sync NAME`.

In an existing, unmarked environment, `sync` and `update` preserve unrelated packages by default. `remove` updates the project and lock and leaves installed packages alone. **`ulang sync --exact` can remove everything outside the selected dependency set.** Review `ulang sync --exact --dry-run` first.

Use `ulang uv` for the complete uv command line, including shared uv workspaces. `ulang python`, `ulang pip`, `ulang tool` and `ulang cache` also forward directly to uv. These commands follow uv's normal environment selection. For example, direct `pip` operations can target an active shell environment and do not update project dependencies.
