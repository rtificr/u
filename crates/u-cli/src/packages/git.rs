//! Read pinned source directly from a temporary bare object database.
//! There is no worktree, Git checkout, submodule update or content filter.
#[cfg(test)]
mod tests;

use super::{
    cache,
    registry::{self, Archive},
};
use miette::{IntoDiagnostic, Result, WrapErr, bail, miette};
use std::{
    collections::BTreeMap,
    env, fs,
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    process::{Command, Stdio},
};
use url::Url;

const MAX_LIST: u64 = 16 * 1024 * 1024;

fn canonical(path: &Path, pinned: bool) -> Result<String> {
    let path = match fs::canonicalize(path) {
        Ok(path) if path.is_dir() => path,
        Ok(_) => {
            bail!("expected a local Git repository directory");
        }
        // A disconnected source can still have a verified full revision
        // in the shared cache. Git itself always requires an existing path.
        Err(err) if pinned && err.kind() == std::io::ErrorKind::NotFound => {
            cache::source_identity(path)?
        }
        Err(err) => {
            return Err(err)
                .into_diagnostic()
                .wrap_err("cannot find local Git repository");
        }
    };
    let path = path
        .into_os_string()
        .into_string()
        .map_err(|_| miette!("expected a UTF-8 repository path"))?;
    if path.chars().any(char::is_control) {
        bail!("invalid local Git path");
    }
    Ok(path)
}

fn ssh_part(part: &str) -> bool {
    !part.is_empty()
        && !part.starts_with('-')
        && part
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

fn ssh_path(path: &str) -> bool {
    let path = path.trim_start_matches('/');
    !path.is_empty()
        && !path.starts_with('-')
        && path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/._-+~".contains(&b))
}

/// Keep credentials and transient authentication parameters out of both
/// manifests and diagnostics. Unknown schemes must never reach a Git helper.
pub(super) fn normalize(input: &str) -> Result<String> {
    normalize_source(input, None)
}

pub(super) fn normalize_source(input: &str, revision: Option<&str>) -> Result<String> {
    let pinned = revision
        .is_some_and(|r| matches!(r.len(), 40 | 64) && r.bytes().all(|b| b.is_ascii_hexdigit()));
    if input.trim().is_empty() || input.starts_with('-') || input.chars().any(char::is_control) {
        bail!("invalid Git source");
    }
    if Path::new(input).is_absolute() || !input.contains(':') {
        return canonical(Path::new(input), pinned);
    }
    if !input.contains("://") {
        if let Some((authority, path)) = input.split_once(':')
            && let Some((user, host)) = authority.split_once('@')
            && ssh_part(user)
            && ssh_part(host)
            && ssh_path(path)
        {
            // SCP syntax is relative to the remote user's home directory.
            return Ok(input.to_owned());
        }
        bail!("expected an HTTPS, SSH or local Git repository");
    }
    let url = Url::parse(input).map_err(|_| miette!("invalid Git URL"))?;
    if input.contains('\\')
        || input.trim() != input
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || (url.scheme() != "ssh" && !url.username().is_empty())
    {
        bail!("Git URLs cannot contain credentials, queries or fragments");
    }
    if url.scheme() == "file" {
        let path = url
            .to_file_path()
            .map_err(|_| miette!("expected a local file URL"))?;
        if url.host_str().is_some() {
            bail!("nonlocal file URLs are unsupported");
        }
        return Url::from_file_path(canonical(&path, pinned)?)
            .map(String::from)
            .map_err(|_| miette!("invalid local Git repository path"));
    }
    if !matches!(url.scheme(), "https" | "ssh")
        || url
            .host_str()
            .is_none_or(|h| !ssh_part(h) && !matches!(url.host(), Some(url::Host::Ipv6(_))))
        || url.path().trim_matches('/').is_empty()
    {
        bail!("expected an HTTPS, SSH or local Git repository");
    }
    if url.scheme() == "ssh"
        && ((!url.username().is_empty() && !ssh_part(url.username())) || !ssh_path(url.path()))
    {
        bail!("invalid SSH Git source");
    }
    Ok(url.into())
}

/// Managed dependencies must not probe the consumer's filesystem. Reject
/// every spelling of a local source before normalize can canonicalize it.
pub(super) fn remote(input: &str) -> Result<()> {
    if Path::new(input).is_absolute()
        || !input.contains(':')
        || input
            .get(..5)
            .is_some_and(|s| s.eq_ignore_ascii_case("file:"))
    {
        bail!("local Git dependencies require a remote HTTPS or SSH URL for release");
    }
    normalize(input)?;
    Ok(())
}

struct Git<'a> {
    dir: &'a Path,
    protocol: &'static str,
}

impl Git<'_> {
    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new("git");
        // Inherited config can rewrite URLs, install helpers, enable tracing
        // or redirect the object database to the caller's active project.
        for (key, _) in env::vars_os() {
            let name = key.to_string_lossy().to_ascii_uppercase();
            if name.starts_with("GIT_")
                && !matches!(name.as_str(), "GIT_SSL_CAINFO" | "GIT_SSL_CAPATH")
            {
                cmd.env_remove(key);
            }
        }
        let empty = self.dir.join("disabled");
        cmd.current_dir(self.dir)
            .env("HOME", self.dir)
            .env("XDG_CONFIG_HOME", self.dir)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", &empty)
            .env(
                "GIT_CEILING_DIRECTORIES",
                self.dir.parent().unwrap_or(self.dir),
            )
            .env("GIT_ALLOW_PROTOCOL", self.protocol)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .env("GIT_ATTR_NOSYSTEM", "1")
            .env_remove("SSH_ASKPASS")
            .env_remove("SSH_ASKPASS_REQUIRE")
            .args(["-c", "credential.helper=", "-c", "core.fsmonitor=false"])
            .args([
                "-c",
                "fetch.fsckObjects=true",
                "-c",
                "http.followRedirects=false",
            ])
            .args(["-c", "core.hooksPath=disabled"])
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if self.protocol == "ssh" {
            let null = if cfg!(windows) { "NUL" } else { "/dev/null" };
            cmd.env("GIT_SSH_COMMAND", format!(
                "ssh -F {null} -o BatchMode=yes -o StrictHostKeyChecking=yes -o ForwardAgent=no -o ClearAllForwardings=yes"
            ));
        }
        cmd
    }

    fn run(&self, args: &[&str], message: &str) -> Result<()> {
        let status = self
            .command(args)
            .status()
            .into_diagnostic()
            .wrap_err("could not start Git. Is git installed and on PATH?")?;
        if !status.success() {
            bail!("{message}");
        }
        Ok(())
    }

    fn output(&self, args: &[&str], message: &str) -> Result<Vec<u8>> {
        let mut child = self
            .command(args)
            .stdout(Stdio::piped())
            .spawn()
            .into_diagnostic()
            .wrap_err("could not start Git")?;
        let mut data = Vec::new();
        let read = child
            .stdout
            .take()
            .unwrap()
            .take(MAX_LIST + 1)
            .read_to_end(&mut data);
        if read.is_err() || data.len() as u64 > MAX_LIST {
            let _ = child.kill();
        }
        let status = child.wait().into_diagnostic()?;
        read.into_diagnostic()?;
        if data.len() as u64 > MAX_LIST {
            bail!("Git reference or tree listing exceeds 16 MiB");
        }
        if !status.success() {
            bail!("{message}");
        }
        Ok(data)
    }

    fn resolve(&self, url: &str, reference: &str) -> Result<(String, Option<Archive>)> {
        let revision =
            (7..=64).contains(&reference.len()) && reference.bytes().all(|b| b.is_ascii_hexdigit());
        if !revision && reference != "HEAD" {
            let name = reference
                .strip_prefix("refs/heads/")
                .or_else(|| reference.strip_prefix("refs/tags/"));
            if name.is_none_or(|name| name.is_empty() || name.starts_with('-')) {
                bail!("expected a Git branch, tag, HEAD or 7-64 digit hexadecimal revision");
            }
            self.run(
                &["check-ref-format", reference],
                "invalid Git branch or tag",
            )?;
        }
        // An empty repository must use the same object format as its remote.
        let mut query = vec!["ls-remote", "--exit-code", "--quiet", "--", url];
        let peeled = format!("{reference}^{{}}");
        if !revision {
            query.push(reference);
            if reference.starts_with("refs/tags/") {
                query.push(&peeled);
            }
        }
        let refs = self.output(
            &query,
            "could not read Git reference. Check the repository, reference and access permissions",
        )?;
        let oid = refs.split(|b| *b == b'\t').next().unwrap_or_default();
        if !matches!(oid.len(), 40 | 64) || !oid.iter().all(u8::is_ascii_hexdigit) {
            bail!("invalid object ID from Git repository");
        }
        if revision && reference.len() > oid.len() {
            bail!("requested revision exceeds the repository object ID length");
        }
        // Named refs still check the live tip. Reuse an already verified
        // snapshot of that commit without fetching and unpacking Git objects.
        if !revision {
            let find = |name: &str| {
                refs.split(|b| *b == b'\n').find_map(|line| {
                    let mut parts = line.splitn(2, |b| *b == b'\t');
                    let id = parts.next()?;
                    (parts.next()? == name.as_bytes()).then(|| std::str::from_utf8(id).ok())?
                })
            };
            if let Some(id) = find(&peeled).or_else(|| find(reference))
                && id.len() == oid.len()
                && let Some((commit, archive)) = cache::git::lookup(url, id, false)?
            {
                return Ok((commit, Some(archive)));
            }
        }
        let lowercase;
        let reference = if revision {
            lowercase = reference.to_ascii_lowercase();
            lowercase.as_str()
        } else {
            reference
        };
        let mut init = vec!["init", "--bare", "--quiet", "--template="];
        if oid.len() == 64 {
            init.push("--object-format=sha256");
        }
        self.run(&init, "could not initialize isolated Git repository")?;
        let mut args = vec![
            "fetch",
            "--quiet",
            "--no-tags",
            "--no-recurse-submodules",
            "--no-auto-gc",
        ];
        let short = revision && reference.len() < oid.len();
        if short {
            // Git cannot fetch an abbreviated hash directly. Resolve it in
            // fetched history, keeping branch names out of rev-parse's way.
            args.extend([
                "--",
                url,
                "refs/heads/*:refs/ulang/heads/*",
                "refs/tags/*:refs/ulang/tags/*",
            ]);
        } else {
            args.extend(["--depth=1", "--", url, reference]);
        }
        self.run(
            &args,
            "could not fetch Git reference. Check the repository and revision",
        )?;
        let rev = if short { reference } else { "FETCH_HEAD" };
        let commit = self.output(
            &[
                "rev-parse",
                "--verify",
                "--end-of-options",
                &format!("{rev}^{{commit}}"),
            ],
            "Git reference does not identify a unique commit",
        )?;
        let commit = std::str::from_utf8(&commit).into_diagnostic()?.trim();
        if commit.len() != oid.len()
            || !commit.bytes().all(|b| b.is_ascii_hexdigit())
            || (revision && !commit.starts_with(reference))
        {
            bail!("fetched Git commit does not match the requested revision");
        }
        Ok((commit.to_owned(), None))
    }

    fn archive(&self, commit: &str) -> Result<Archive> {
        let data = self.output(
            &["ls-tree", "-rz", "--full-tree", commit],
            "could not list Git tree",
        )?;
        let mut objects = BTreeMap::new();
        for record in data.split(|c| *c == 0).filter(|r| !r.is_empty()) {
            let record = std::str::from_utf8(record)
                .into_diagnostic()
                .wrap_err("non-UTF-8 Git path")?;
            let (header, path) = record
                .split_once('\t')
                .ok_or_else(|| miette!("invalid Git tree entry"))?;
            let mut fields = header.split(' ');
            let ordinary =
                matches!(fields.next(), Some("100644" | "100755")) && fields.next() == Some("blob");
            let id = header.rsplit(' ').next().unwrap();
            if id.len() != commit.len()
                || !id.bytes().all(|b| b.is_ascii_hexdigit())
                || objects.insert(path, (ordinary, id)).is_some()
            {
                bail!("invalid Git tree entry");
            }
        }
        let mut child = self
            .command(&["cat-file", "--batch"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .into_diagnostic()?;
        let mut input = child.stdin.take().unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap());
        let entries = objects.iter().map(|(&path, &(regular, _))| (path, regular));
        let result = registry::git_snapshot(entries, |path, limit| {
            let id = objects[path].1;
            writeln!(input, "{id}").into_diagnostic()?;
            let mut header = String::new();
            output
                .by_ref()
                .take(128)
                .read_line(&mut header)
                .into_diagnostic()?;
            let size = header
                .strip_prefix(&format!("{id} blob "))
                .and_then(|s| s.strip_suffix('\n'))
                .and_then(|s| s.parse::<usize>().ok())
                .ok_or_else(|| miette!("invalid Git blob header"))?;
            if size > limit {
                bail!("Git file exceeds package size limit: {path:?}");
            }
            let mut bytes = vec![0; size + 1];
            output.read_exact(&mut bytes).into_diagnostic()?;
            if bytes.pop() != Some(b'\n') {
                bail!("invalid Git blob");
            }
            Ok(bytes)
        });
        drop(input);
        drop(output);
        if result.is_err() {
            let _ = child.kill();
        }
        let status = child.wait().into_diagnostic()?;
        let archive = result?;
        if !status.success() {
            bail!("could not read Git files");
        }
        Ok(archive)
    }
}

pub(super) fn fetch(url: &str, reference: &str) -> Result<(String, Archive)> {
    let url = normalize(url)?;
    let protocol = if Path::new(&url).is_absolute() || url.starts_with("file://") {
        "file"
    } else if url.starts_with("https://") {
        "https"
    } else {
        "ssh"
    };
    let mut builder = tempfile::Builder::new();
    builder.prefix(".u-git-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    let dir = builder.tempdir().into_diagnostic()?;
    let root = dir.path().canonicalize().into_diagnostic()?;
    let git = Git {
        dir: &root,
        protocol,
    };
    let (commit, cached) = git.resolve(&url, reference)?;
    let archive = match cached {
        Some(archive) => archive,
        None => git.archive(&commit)?,
    };
    Ok((commit, archive))
}
