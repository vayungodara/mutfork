//! Reads the project under test: its files, its mutants and the archive to upload.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail, ensure};
use tar::{Builder, Header, HeaderMode};

use crate::mutate::{self, Mutant};

/// Names never sent to a machine: build output, history, and the state of a cluster,
/// which has its keys. Nor is any whose name starts with `.env`.
const LEFT_OUT: [&str; 3] = ["target", ".git", ".virtax-state"];

/// Gives every file an old and fixed time, so that the build in the machine is newer
/// than all of them, whatever this clock says.
const HEADER: HeaderMode = HeaderMode::Deterministic;

/// Lets no lint be more than a warning, in the compiler and in rustdoc, which compiles the
/// examples. A lint says nothing of what a program does, and one that is an error would
/// refuse a mutant or not by how it is made: `x >= 0` fails such a build, and the same
/// behind a switch does not. Cargo does this itself for crates from elsewhere.
const CAP: &str =
    "case \" $* \" in *\" --cap-lints\"*) ;; *) set -- \"$@\" --cap-lints=warn ;; esac";
/// Makes cargo use both. It asks for the compiler by two names, and a project may have a
/// wrapper of its own by one of them.
const CARGO: &str = "[build]\nrustc-wrapper = \".cargo/mutfork-rustc\"\n\
    rustc-workspace-wrapper = \".cargo/mutfork-rustc\"\n\
    rustdoc = \".cargo/mutfork-rustdoc\"\n";

/// A project as it was when it was read. Every run of it is with the same files, even
/// if they are changed meanwhile.
#[derive(Debug)]
pub struct Project {
    /// The name of its directory.
    pub name: String,
    pub mutants: Vec<Mutant>,
    /// All of its files, to unpack in a machine.
    pub archive: Vec<u8>,
    /// The Rust files. A link is none: what it leads to may be somebody else's, and is
    /// neither changed nor sent anywhere.
    pub sources: BTreeMap<String, String>,
}

impl Project {
    /// Reads the project in this directory, and finds the mutants of every Rust file
    /// under a `src` directory. With any `only`, that is every such file at or under
    /// one of these paths.
    ///
    /// # Errors
    ///
    /// Fails when a file cannot be read, a name is not UTF-8, a source file is not
    /// Rust, or a path of `only` is empty or has none.
    pub fn read(root: &Path, only: &[String]) -> Result<Self> {
        let mut builder = Builder::new(Vec::new());
        builder.mode(HEADER);
        builder.follow_symlinks(false);
        let mut sources = BTreeMap::new();
        for file in files(root)? {
            let path = root.join(&file);
            let unreadable = || format!("cannot read {}", path.display());
            let found = path.symlink_metadata().with_context(unreadable)?;
            if found.is_symlink() {
                builder
                    .append_path_with_name(&path, &file)
                    .with_context(unreadable)?;
                continue;
            }
            let bytes = fs::read(&path).with_context(unreadable)?;
            let mut header = Header::new_gnu();
            header.set_metadata_in_mode(&found, HEADER);
            header.set_size(bytes.len().try_into()?);
            builder.append_data(&mut header, &file, &*bytes)?;
            if file.ends_with(".rs") {
                match String::from_utf8(bytes) {
                    Ok(text) => drop(sources.insert(file, text)),
                    Err(error) if is_mutable(&file) => return Err(error).with_context(unreadable),
                    Err(_) => {}
                }
            }
        }
        let mut mutants = Vec::new();
        // `./src/` is `src`, and `.` is all of it. An empty one, such as from a variable that
        // is not set, would be all of it too.
        let only = only.iter().map(|given| {
            ensure!(!given.is_empty(), "a path to mutate is empty");
            let parts = Path::new(given).components();
            Ok((
                given,
                parts.filter(|part| *part != Component::CurDir).collect(),
            ))
        });
        let only = only.collect::<Result<Vec<(&String, PathBuf)>>>()?;
        let mut unused: Vec<_> = only.iter().collect();
        for (file, text) in sources.iter().filter(|(file, _)| is_mutable(file)) {
            // A whole name of a directory, and not only the start of one.
            let is_in = |(_, path): &(&String, PathBuf)| Path::new(file).starts_with(path);
            if only.is_empty() || only.iter().any(is_in) {
                unused.retain(|path| !is_in(path));
                mutants.extend(mutate::find(file, text)?);
            }
        }
        if let Some((path, _)) = unused.first() {
            bail!("no source file to mutate at {path} in {}", root.display());
        }
        let name = root.canonicalize()?;
        let name = name.file_name().unwrap_or_default().to_string_lossy();
        Ok(Self {
            name: name.into_owned(),
            mutants,
            archive: builder.into_inner()?,
            sources,
        })
    }
}

/// What a machine's root directory gets beside the project, as an archive: cargo looks
/// for its settings in every directory above the one it runs in.
pub(crate) fn tools() -> Result<Vec<u8>> {
    let mut builder = Builder::new(Vec::new());
    let program = |run: &str| format!("#!/bin/sh\n{CAP}\nexec {run} \"$@\"\n");
    for (file, text, mode) in [
        (".cargo/config.toml", CARGO.to_owned(), 0o644),
        // The compiler is its first argument.
        (".cargo/mutfork-rustc", program(""), 0o755),
        (".cargo/mutfork-rustdoc", program("rustdoc"), 0o755),
    ] {
        let mut header = Header::new_gnu();
        header.set_mode(mode);
        header.set_size(text.len().try_into()?);
        builder.append_data(&mut header, file, text.as_bytes())?;
    }
    Ok(builder.into_inner()?)
}

/// Lists the project's files, relative to it and sorted, without the names above.
fn files(root: &Path) -> Result<Vec<String>> {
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
        if LEFT_OUT.contains(&name.as_str()) || name.starts_with(".env") {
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

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "a test fails by panicking")]
mod tests {
    use std::{env, process};

    use super::*;

    #[test]
    fn what_is_secret_or_built_is_not_sent() {
        let root = env::temp_dir().join(format!("mutfork-files-{}", process::id()));
        for file in [
            "Cargo.toml",
            "src/lib.rs",
            ".env",
            ".env.local",
            ".virtax-state/api-key",
            "deploy/.virtax-state/api-key",
            "target/debug/a",
            ".git/config",
        ] {
            let path = root.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "").unwrap();
        }
        let sent = files(&root).unwrap();
        fs::remove_dir_all(root).unwrap();
        assert_eq!(sent, ["Cargo.toml", "src/lib.rs"]);
    }

    #[test]
    fn only_what_is_asked_for_is_mutated_and_all_of_it_is_sent() {
        let root = env::temp_dir().join(format!("mutfork-only-{}", process::id()));
        for file in ["jobs/src/lib.rs", "jobs/src/run.rs", "jobs-api/src/lib.rs"] {
            let path = root.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "fn yes() -> bool { true }\n").unwrap();
        }
        let read = |only: &[&str]| {
            let only: Vec<String> = only.iter().map(|path| (*path).to_owned()).collect();
            let project = Project::read(&root, &only)?;
            assert_eq!(project.sources.len(), 3, "{only:?}");
            let files = project.mutants.into_iter().map(|mutant| mutant.file);
            anyhow::Ok(files.collect::<Vec<_>>())
        };
        let all = read(&[]).unwrap();
        let one = read(&["jobs/"]).unwrap();
        let two = read(&["jobs/src/run.rs", "jobs-api"]).unwrap();
        let none = read(&["jobs", "job"]).unwrap_err().to_string();
        let dots = read(&["./jobs/src/./run.rs"]).unwrap();
        let everything = read(&["."]).unwrap();
        let empty = read(&["jobs", ""]).unwrap_err().to_string();
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(everything, all);
        assert_eq!(dots, ["jobs/src/run.rs"]);
        assert_eq!(empty, "a path to mutate is empty");
        assert_eq!(one, ["jobs/src/lib.rs", "jobs/src/run.rs"]);
        assert_eq!(two, ["jobs-api/src/lib.rs", "jobs/src/run.rs"]);
        assert!(
            none.starts_with("no source file to mutate at job in "),
            "{none}"
        );
    }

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
