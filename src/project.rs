//! Reads the project under test: its files, its mutants and the archive to upload.

use std::fs;
use std::path::Path;

use anyhow::{Context, Result, anyhow};
use tar::{Builder, HeaderMode};

use crate::mutate::{self, Mutant};

/// Names never sent to a machine: build output, history and local secrets.
const LEFT_OUT: [&str; 3] = ["target", ".git", ".env"];

/// Lists the project's files, relative to it and sorted, without the names above.
///
/// # Errors
///
/// Fails when a directory cannot be read or a name is not UTF-8.
pub fn files(root: &Path) -> Result<Vec<String>> {
    let mut found = Vec::new();
    walk(root, "", &mut found)?;
    found.sort();
    Ok(found)
}

fn walk(dir: &Path, prefix: &str, found: &mut Vec<String>) -> Result<()> {
    let unreadable = || format!("cannot read {}", dir.display());
    for entry in fs::read_dir(dir).with_context(unreadable)? {
        let entry = entry.with_context(unreadable)?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|name| anyhow!("{} has a name that is not UTF-8", dir.join(name).display()))?;
        if LEFT_OUT.contains(&name.as_str()) {
            continue;
        }
        let kind = entry.file_type().with_context(unreadable)?;
        let path = format!("{prefix}{name}");
        if kind.is_dir() {
            walk(&entry.path(), &format!("{path}/"), found)?;
        } else if kind.is_file() || kind.is_symlink() {
            found.push(path);
        }
    }
    Ok(())
}

/// Finds the mutants of every Rust file under a `src` directory.
///
/// # Errors
///
/// Fails when a source file cannot be read or parsed.
pub fn mutants(root: &Path, files: &[String]) -> Result<Vec<Mutant>> {
    let mut found = Vec::new();
    for file in files.iter().filter(|file| is_mutable(file)) {
        if let Some(source) = source(root, file)? {
            found.extend(mutate::find(file, &source)?);
        }
    }
    Ok(found)
}

/// The text of one of the project's files, or `None` for a link: what it leads to
/// may be somebody else's, and is neither changed nor sent anywhere.
///
/// # Errors
///
/// Fails when the file cannot be read.
pub fn source(root: &Path, file: &str) -> Result<Option<String>> {
    let path = root.join(file);
    if path.is_symlink() {
        return Ok(None);
    }
    let text = fs::read_to_string(&path);
    text.map(Some)
        .with_context(|| format!("cannot read {}", path.display()))
}

fn is_mutable(file: &str) -> bool {
    let mut parts: Vec<&str> = file.split('/').collect();
    let name = parts.pop().unwrap_or_default();
    name.ends_with(".rs")
        && !["test.rs", "tests.rs"].contains(&name)
        && parts.contains(&"src")
        && !parts
            .iter()
            .any(|part| ["tests", "benches", "examples"].contains(part))
}

/// Packs the files as a tar archive whose times are old and fixed, so the build
/// in the machine is newer than every source file whatever this clock says.
///
/// # Errors
///
/// Fails when a file cannot be read.
pub fn archive(root: &Path, files: &[String]) -> Result<Vec<u8>> {
    let mut builder = Builder::new(Vec::new());
    builder.mode(HeaderMode::Deterministic);
    builder.follow_symlinks(false);
    for file in files {
        builder
            .append_path_with_name(root.join(file), file)
            .with_context(|| format!("cannot pack {file}"))?;
    }
    Ok(builder.into_inner()?)
}

#[cfg(test)]
mod tests {
    use super::is_mutable;

    #[test]
    fn only_shipped_rust_code_is_mutated() {
        for file in ["src/lib.rs", "src/a/b.rs", "crates/x/src/main.rs"] {
            assert!(is_mutable(file), "{file}");
        }
        for file in [
            "build.rs",
            "src/tests.rs",
            "src/tests/a.rs",
            "tests/src/a.rs",
            "examples/x/src/lib.rs",
            "src/notes.md",
        ] {
            assert!(!is_mutable(file), "{file}");
        }
    }
}
