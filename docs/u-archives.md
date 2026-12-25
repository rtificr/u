# U source archives and local registries

A `.upkg` carries a U project's portable source. You can build it, inspect the exact bytes, and publish a version into a directory you control. Publishing writes to that directory only. Python packages and interpreters remain separate from the archive.

## Build and inspect a release

Start with a library in a new directory.

```sh
ulang new mathkit --lib
cd mathkit
ulang build
ulang build --json
```

The default file is `dist/mathkit-0.1.0.upkg`. The second build reuses it if the contents match byte for byte. After editing a source, use `ulang build --out-dir /path/to/another/directory` or change the version. A build never overwrites a different file. The JSON report includes the file path and SHA-256 digest.

Inspect the file names and release manifest without executing package code. For example, with `jq` installed, run

```sh
jq -r '.files | keys[]' dist/mathkit-0.1.0.upkg
jq -r '.files["u.toml"]' dist/mathkit-0.1.0.upkg
```

Set `[package].version` to a full semantic version such as `1.2.0` or `1.2.0-rc.2`. For a project with native dependencies, run `ulang sync --native` before building. Build and publish check the installed dependencies offline and statically analyze the packaged U sources and interfaces. Use `--locked` or `--frozen` to require a current `u.lock` even for a project without dependencies. Run tests separately with `ulang test`.

## Publish and consume locally

From the same library, choose a directory outside the project and preview the publication.

```sh
export ULANG_REGISTRY="$PWD/../u-registry"
ulang publish --dry-run
ulang publish
ulang search math --json
cd ..
ulang new demo
cd demo
ulang add --native 'mathkit@^0.1.0'
```

For one command, `--registry DIRECTORY` takes precedence over `ULANG_REGISTRY`. The default is `$XDG_DATA_HOME/ulang/registry` when the XDG location is an absolute path. Otherwise U uses `$HOME/.local/share/ulang/registry`. The example stores `mathkit/0.1.0.upkg` under the selected registry. Published versions are immutable. Search lists matching names and versions in ascending order and accepts a case-insensitive substring. It reads the directory listing. Package validation happens when loading an archive.

## What ships

- The root `u.toml` and at least one `.u` or `.ui` file under `src/`. The release manifest excludes development requirements. The project's own manifest stays unchanged. Regular dependencies must use registry versions or portable HTTPS or SSH Git sources. Replace a local `path` or local Git repository before releasing.
- Under `src/`, U also includes Python companions ending in `.py` or `.pyi` and `py.typed`. Source files are included regardless of `.gitignore`. Review them, the manifest and documentation for secrets before publishing.
- Root documents named `README`, `LICENSE`, `LICENCE`, `LICENSE-MIT`, `LICENSE-APACHE`, `COPYING` or `NOTICE`, with an optional `.md`, `.rst` or `.txt` extension, case-insensitively.

The archive excludes tests outside `src/`, lockfiles, Python packaging metadata, model weights, datasets and other assets. Hidden entries and directories named `__pycache__`, `node_modules`, `venv`, `target`, `dist` or `build` are skipped. Directories containing `pyvenv.cfg`, `CACHEDIR.TAG` or another `u.toml` are excluded. Keep runtime data outside the package and make the consuming project's Python dependencies explicit.

## Git sources

`ulang add --git URL` accepts HTTPS, `ssh://git@host/path`, `git@host:owner/repo.git`, a local repository path or a local `file:///` URL. A local path can point to a bare repository or a working tree. Only committed contents are read. Choose `--branch NAME`, `--tag NAME`, or `--rev COMMIT`. The default is `HEAD`. The lock stores the full commit ID and archive digest. Prefer full commit IDs for reproducible pins. Resolving an abbreviated ID of at least seven hexadecimal digits may require fetching the entire branch and tag history.

Git must be on `PATH`. U uses an isolated bare repository and reads tree entries and blobs directly. It performs no checkout, submodule update or Python import. Normal Git URL rewrites, credential helpers, prompts and HTTP redirects are disabled. SSH uses noninteractive authentication and requires a known host key. Use a trusted repository and avoid secrets in URLs. Git snapshots preserve the committed manifest and default an omitted package version to `0.0.0`. A release requires an explicit version.

## Format and integrity

Version 1 is compact UTF-8 JSON with no trailing newline. The top-level fields, in order, are `format`, `files_sha256` and `files`. The file map has lexicographically sorted relative paths and original UTF-8 source strings. `files_sha256` hashes the exact compact JSON encoding of the file map. Here is a complete example.

```json
{"format":1,"files_sha256":"577297fbcaa080cbee29b49758991eac8a74ea005ad4d7ce512ac2b9c224f1f7","files":{"src/lib.u":"pub let n = 1\n","u.toml":"[package]\nname = \"mathkit\"\nversion = \"1.0.0\"\n"}}
```

The lock records SHA-256 of the **entire archive**. Compare it with `sha256sum FILE` on Linux or `shasum -a 256 FILE` on macOS. The embedded digest detects corruption. A trusted lock detects replacement. Neither authenticates a publisher. Review sources on the first install and when updating. Use trusted parent directories for the registry, cache and project.

The loader rejects duplicate entries, noncanonical JSON, unknown fields, invalid digests, unsupported paths, NUL bytes and case-insensitive name collisions. Paths use `/` separators. Components use ASCII letters, digits, underscores, hyphens, dots and spaces, with no leading or trailing dot or space, device names, empty components or traversal. The archive carries no host paths as file names, timestamps, ownership or executable bits. U rejects source symlinks and, on Unix, hard-linked source files. Extraction validates all entries before staging a fresh directory and refuses to merge with existing contents.

Limits are 4,096 files, 16 MiB per file, 32 MiB combined source content, 64 MiB encoded, 512 bytes per relative path, 255 bytes per component and 32 components per path. The Git reference listing and recursive tree listing each have a 16 MiB limit. The size of a Git repository download can exceed the size of the selected source.
