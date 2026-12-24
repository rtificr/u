//! File selections and in-memory entry points share the project resolver.
//! A named buffer overlays the exact source path without writing a script.
use clap::Args;
use miette::{IntoDiagnostic, Result, miette};
use std::{
    fs, io,
    path::{Path, PathBuf},
};
use u_project::Overlays;

#[derive(Args)]
pub struct Source {
    /// File to process, or - for UTF-8 source on standard input.
    #[arg(value_name = "PATH", conflicts_with = "code")]
    file: Option<PathBuf>,
    /// Supply U source directly, e.g. -c 'print(6 * 7)'.
    #[arg(short = 'c', long, value_name = "CODE", allow_hyphen_values = true)]
    code: Option<String>,
    /// Use this virtual file path for imports and diagnostics with -.
    #[arg(long, value_name = "PATH")]
    stdin_filename: Option<PathBuf>,
}

impl Source {
    pub fn argv0(&self) -> Option<&'static str> {
        if self.code.is_some() {
            Some("-c")
        } else if self.file.as_deref() == Some(Path::new("-")) {
            Some("-")
        } else {
            None
        }
    }

    pub fn path(&self) -> &Path {
        match self.argv0() {
            Some("-c") => Path::new("<command>.u"),
            Some(_) => self
                .stdin_filename
                .as_deref()
                .unwrap_or(Path::new("<stdin>.u")),
            None => self.file.as_deref().unwrap_or(Path::new(".")),
        }
    }

    pub fn read(self, allow_interface: bool) -> Result<(Option<PathBuf>, Overlays)> {
        if self.stdin_filename.is_some() && self.argv0() != Some("-") {
            return Err(miette!("--stdin-filename requires - as the input path"));
        }
        let Some(origin) = self.argv0() else {
            return Ok((self.file, Overlays::new()));
        };
        let path = std::path::absolute(self.path()).into_diagnostic()?;
        if self.stdin_filename.is_some() {
            if !path
                .extension()
                .is_some_and(|e| e == "u" || allow_interface && e == "ui")
            {
                let expected = if allow_interface { ".u or .ui" } else { ".u" };
                return Err(miette!("--stdin-filename must name a {expected} file"));
            }
            if !path.parent().is_some_and(Path::is_dir) {
                return Err(miette!(
                    "--stdin-filename needs an existing parent directory for {}",
                    path.display()
                ));
            }
        }
        // Do not let a symlink redirect an anonymous input's import directory.
        if let Ok(meta) = fs::symlink_metadata(&path)
            && (self.stdin_filename.is_none() || !meta.is_file())
        {
            return Err(miette!(
                "cannot use {} for {origin} input. Choose a different --stdin-filename with -",
                path.display()
            ));
        }
        let path = u_project::canonical(&path);
        let text = match self.code {
            Some(code) => code,
            None => stdin()?,
        };
        Ok((Some(path.clone()), Overlays::from([(path, text)])))
    }
}

pub fn stdin() -> Result<String> {
    io::read_to_string(io::stdin().lock())
        .map_err(|error| miette!("could not read UTF-8 source from standard input: {error}"))
}
