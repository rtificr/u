//! Report the same filesystem choices used by run, check and Python inspection.
//! No interpreter, executable or library is started to gather this information.
use crate::output;
use miette::{IntoDiagnostic, Result, miette};
use serde_json::json;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::ExitCode,
};

pub fn show(path: Option<PathBuf>, json: bool) -> Result<ExitCode> {
    let path = path.as_deref().unwrap_or(Path::new("."));
    match describe(path, json) {
        Ok(()) => Ok(ExitCode::SUCCESS),
        Err(error) if json && output::kind(&error).is_none() => {
            output::line(json!({"error":error.to_string()}))?;
            Ok(ExitCode::FAILURE)
        }
        Err(error) => Err(error),
    }
}

fn entry(root: &Path) -> PathBuf {
    let app = root.join("src/main.u");
    let lib = root.join("src/lib.u");
    if !app.is_file() && lib.is_file() {
        lib
    } else {
        app
    }
}

fn describe(path: &Path, json: bool) -> Result<()> {
    let path = path
        .canonicalize()
        .map_err(|error| miette!("{}: {error}", path.display()))?;
    let project = u_project::project_from(&path).into_diagnostic()?;
    let environment = u_project::python_environment(&path);
    let interpreter = u_project::python_interpreter(&path);
    let embedded = cfg!(feature = "python");
    let version = env!("CARGO_PKG_VERSION");
    if json {
        let project = project.as_ref().map(|p| {
            let entry = entry(&p.root);
            let dependencies = p
                .dependencies
                .iter()
                .map(|(name, src)| (name, src.to_string_lossy()))
                .collect::<BTreeMap<_, _>>();
            json!({
                "name":p.name,
                "version":p.version,
                "kind":if entry.ends_with("src/lib.u") {"library"} else {"application"},
                "locked":p.root.join("u.lock").is_file(),
                "root":p.root.to_string_lossy(),
                "entry":entry.to_string_lossy(),
                "entryExists":entry.is_file(),
                "dependencies":dependencies
            })
        });
        output::line(json!({
            "version":version,
            "path":path.to_string_lossy(),
            "project":project,
            "python":{
                "embedded":embedded,
                "environment":environment.as_ref().map(|p| p.to_string_lossy()),
                "interpreter":interpreter.to_string_lossy(),
            }
        }))?;
        return Ok(());
    }
    output::line(format_args!("U {version}"))?;
    output::line(format_args!("Context       {}", path.display()))?;
    if let Some(project) = project {
        let entry = entry(&project.root);
        output::line(format_args!("Project       {}", project.name))?;
        output::line(format_args!(
            "Manifest      {}",
            project.root.join("u.toml").display()
        ))?;
        output::line(format_args!(
            "Entry         {}{}",
            entry.display(),
            if entry.is_file() { "" } else { " (missing)" }
        ))?;
        for (name, src) in project.dependencies {
            output::line(format_args!("Dependency    {name}  {}", src.display()))?;
        }
    } else {
        output::line(format_args!("Project       standalone (no u.toml)"))?;
    }
    output::line(format_args!(
        "Python bridge {}",
        if embedded {
            "built in"
        } else {
            "disabled at build time"
        }
    ))?;
    let suffix = if let Some(environment) = environment {
        output::line(format_args!("Environment   {}", environment.display()))?;
        if interpreter.is_file() {
            ""
        } else {
            " (missing)"
        }
    } else {
        " (on PATH)"
    };
    output::line(format_args!(
        "Inspection    {}{suffix}",
        interpreter.display()
    ))?;
    Ok(())
}
