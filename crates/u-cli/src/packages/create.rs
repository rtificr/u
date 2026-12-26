use super::files::{directory, present, replace};
use crate::output;
use clap::Args;
use miette::{IntoDiagnostic, Result, bail, miette};
use std::{env, fs, path::PathBuf};
use u_project::valid_name;

/// Package keys can include hyphens and older packages can expose individual
/// modules from src/. Only a library entry point needs an importable name.
pub(super) fn library_id(name: &str) -> Result<String> {
    let id = name.replace('-', "_");
    if u_syntax::parse("<library name>", &format!("use {id}")).is_err() {
        bail!(
            "{name:?} is not a valid U library import. Choose a different name with --name, for example --name {name}-lib."
        );
    }
    Ok(id)
}

#[derive(Args)]
pub(crate) struct Create {
    /// Project directory. Use --name with new paths containing '..'.
    #[arg(value_name = "PATH")]
    path: Option<PathBuf>,
    /// Package name. Start with a lowercase ASCII letter and use lowercase letters, digits, hyphens or underscores.
    #[arg(long)]
    name: Option<String>,
    /// Create src/lib.u and an integration test instead of a binary.
    #[arg(long, conflicts_with_all = ["bin", "bare"])]
    lib: bool,
    /// Create src/main.u (the default unless init finds an existing src/lib.u).
    #[arg(long, conflicts_with = "bare")]
    bin: bool,
    /// Only create project metadata. Leave existing sources in place.
    #[arg(long)]
    bare: bool,
    /// Also initialize uv's pyproject.toml for Python packages.
    #[arg(long)]
    python: bool,
    /// Create a workspace with packages/* members instead of a single project.
    #[arg(long, conflicts_with_all = ["lib","bin","bare","name","python"])]
    workspace: bool,
}

impl Create {
    pub(super) fn run(self, new: bool) -> Result<()> {
        let path = match self.path {
            Some(path) => path,
            None if new => {
                bail!("usage: ulang new <PATH> [--name NAME] [--lib] [--python]");
            }
            None => env::current_dir().into_diagnostic()?,
        };
        if self.workspace {
            return super::workspace::create(&path, new);
        }
        // Keep the original `new NAME` guard against using a package name
        // to write into a parent directory. A separate --name makes the
        // directory and project identifier unambiguous.
        if new
            && self.name.is_none()
            && path
                .components()
                .any(|part| part == std::path::Component::ParentDir)
        {
            bail!(
                "supply --name NAME when creating a project through a parent directory, or use an absolute path"
            );
        }
        let target = u_project::canonical(&path);
        let name = self
            .name
            .or_else(|| target.file_name()?.to_str().map(str::to_owned))
            .ok_or_else(|| miette!("use --name to supply a U package name"))?;
        if !valid_name(&name) {
            bail!(
                "project names start with a lowercase letter and use lowercase letters, digits, hyphens or underscores (try --name my-app)"
            );
        }
        if new && path.symlink_metadata().is_ok() {
            bail!(
                "cannot create {}: already exists. Use `ulang init` in an existing directory.",
                path.display()
            );
        }
        let exists = directory(&path, false)?;
        let src = path.join("src");
        let library = self.lib
            || (!self.bin
                && !self.bare
                && exists
                && directory(&src, false)?
                && !present(&src.join("main.u"))?
                && present(&src.join("lib.u"))?);
        let module = library.then(|| library_id(&name)).transpose()?;
        if !exists {
            fs::create_dir_all(&path).into_diagnostic()?;
        }
        let root = path.canonicalize().into_diagnostic()?;
        let config = root.join("u.toml");
        if present(&config)? {
            bail!("{} already exists", config.display());
        }
        let lock = root.join("u.lock");
        if !self.bare && present(&lock)? {
            bail!(
                "{} already exists. Restore its u.toml first.",
                lock.display()
            );
        }
        let starter = if library { "lib.u" } else { "main.u" };
        let source = root.join("src").join(starter);
        let test = root.join("tests").join(starter);
        if !self.bare {
            directory(&root.join("src"), true)?;
            directory(&root.join("tests"), true)?;
            present(&source)?;
            present(&test)?;
        }
        let ignore = root.join(".gitignore");
        let create_ignore = !self.bare && !present(&ignore)?;
        if self.python {
            super::python::init(&root, &name)?;
        }
        let metadata =
            format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n\n[dependencies]\n");
        replace(&config, None, &metadata)?;
        if !self.bare {
            let manifest =
                u_project::package::Manifest::parse(&config, &metadata).into_diagnostic()?;
            super::native::initial_lock(&lock, &manifest)?;
        }
        if !self.bare && !present(&source)? {
            let (program, example) = if let Some(id) = module {
                (
                    format!(
                        "## Adds two integers.\n##\n## # Examples\n## ```u\n## use {id}.add\n## assert(add(2, 3) == 5)\n## ```\n## @effect Computes\npub fn add(a: int, b: int) -> int {{\n    a + b\n}}\n"
                    ),
                    format!("use {id}.add\n\nassert(add(2, 3) == 5)\n"),
                )
            } else {
                (
                    "# Your U program starts here.\nprint(\"Hello from U!\")\n".to_owned(),
                    "assert(true)\n".to_owned(),
                )
            };
            replace(&source, None, &program)?;
            if !present(&test)? {
                replace(&test, None, &example)?;
            }
        }
        if create_ignore {
            replace(
                &ignore,
                None,
                "/.u/\n/.venv/\n/dist/\n__pycache__/\n*.py[cod]\n",
            )?;
        }
        output::diagnostic(format_args!(
            "created U package {name} in {}",
            root.display()
        ))?;
        if !self.bare {
            if new {
                output::diagnostic(format_args!("  cd {}", path.display()))?;
            }
            output::diagnostic(if library {
                "  ulang check"
            } else {
                "  ulang run"
            })?;
            if test.is_file() {
                output::diagnostic("  ulang test")?;
            }
        }
        Ok(())
    }
}
