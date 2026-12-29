//! That a mutant switched on in the one build does just what the same change to
//! the source does.
#![cfg(target_os = "linux")]

use std::collections::BTreeSet;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::symlink;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use mutfork::project::Project;
use mutfork::schemata::Schemata;

/// A program made of these files, or what the compiler said.
fn compiled(dir: &Path, files: &[(String, String)]) -> Result<PathBuf, String> {
    for (file, text) in files {
        let path = dir.join(file);
        fs::create_dir_all(path.parent().expect("it has a directory")).expect("it is made");
        fs::write(path, text).expect("it is written");
    }
    let ran = Command::new("rustc")
        .args(["--edition", "2024", "--cap-lints=allow", "-o", "program"])
        .arg("src/main.rs")
        .current_dir(dir)
        .output()
        .expect("rustc runs");
    if ran.status.success() {
        Ok(dir.join("program"))
    } else {
        Err(String::from_utf8_lossy(&ran.stderr).into_owned())
    }
}

/// What the program writes when it goes past every mutant but this one, as in the
/// captured VM and then in this mutant's fork, and which mutants it asked for.
fn run(program: &Path, mutant: usize) -> (String, BTreeSet<u32>) {
    let socket = program.with_file_name(format!("agent-{mutant}.sock"));
    let agent = UnixListener::bind(&socket).expect("it listens");
    let asked = thread::spawn(move || {
        let mut asked = BTreeSet::new();
        for test in agent.incoming() {
            let mut test = test.expect("a test asks");
            let mut wanted = [0; 4];
            // Only this file connects without a question, to end this.
            if test.read_exact(&mut wanted).is_err() {
                break;
            }
            let wanted = u32::from_le_bytes(wanted);
            asked.insert(wanted);
            let mutant = u32::try_from(mutant).expect("it is small");
            let answer = if wanted == mutant { mutant } else { 0 };
            test.write_all(&answer.to_le_bytes()).expect("it listens");
        }
        asked
    });
    // One that waits for itself fails here, by what it did not say.
    let ran = Command::new("timeout")
        .arg("20")
        .arg(program)
        .env("MUTFORK_HOOK", &socket)
        .output();
    let said = String::from_utf8(ran.expect("it runs").stdout).expect("it is text");
    drop(std::os::unix::net::UnixStream::connect(&socket));
    (said, asked.join().expect("the agent does not panic"))
}

/// The runtime needs `std`, and a link may lead to somebody else's file.
#[test]
fn crates_without_std_and_linked_files_are_left_as_they_are() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("schemata-left");
    let _ = fs::remove_dir_all(&root);
    let project = root.join("project");
    let text = "pub fn sum(a: i32, b: i32) -> i32 {\n    a + b\n}\n";
    for (file, text) in [
        ("tiny/src/lib.rs", format!("#![no_std]\nmod more;\n{text}")),
        ("tiny/src/more.rs", text.to_owned()),
        ("whole/src/lib.rs", text.to_owned()),
        ("../elsewhere.rs", text.to_owned()),
    ] {
        let path = project.join(file);
        fs::create_dir_all(path.parent().expect("it has a directory")).expect("it is made");
        fs::write(path, text).expect("it is written");
    }
    fs::create_dir_all(project.join("linked/src")).expect("it is made");
    symlink(root.join("elsewhere.rs"), project.join("linked/src/lib.rs")).expect("it is linked");

    let project = Project::read(&project).expect("it is read");
    let schemata = Schemata::new(&project).expect("it is rewritten");
    let mutants = project.mutants;
    let switched: Vec<&str> = schemata
        .embedded()
        .into_iter()
        .map(|number| &*mutants[number - 1].file)
        .collect();
    assert_eq!((mutants.len(), &*switched), (3, &["whole/src/lib.rs"][..]));
    let changed = schemata.files("no answer");
    let of = |name: &str| changed.iter().find(|(file, _)| file == name);
    assert_eq!(of("linked/src/lib.rs"), None);
    let tiny = of("tiny/src/lib.rs").map(|(_, text)| &**text);
    assert!(tiny.is_none_or(|text| !text.contains("__mutfork")));
    fs::remove_dir_all(root).expect("they are removed");
}

/// The compiler takes this, so the tool has to.
#[test]
fn deeply_nested_source_is_read() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("schemata-deep");
    fs::create_dir_all(root.join("src")).expect("it is made");
    let (open, close) = ("(".repeat(1024), ")".repeat(1024));
    let text = format!("pub fn f() -> i32 {{ {open}2 + 1{close} }}\n");
    fs::write(root.join("src/lib.rs"), text).expect("it is written");
    let ran = Command::new(env!("CARGO_BIN_EXE_mutfork"))
        .arg("mutants")
        .arg(&root)
        .output()
        .expect("it runs");
    let said = String::from_utf8_lossy(&ran.stdout);
    assert!(said.ends_with("\n1 mutants\n"), "{ran:?}");
    fs::remove_dir_all(root).expect("it is removed");
}

#[test]
fn a_mutant_switched_on_is_the_same_as_the_changed_source() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("schemata");
    let _ = fs::remove_dir_all(&root);
    let project = root.join("project");
    fs::create_dir_all(project.join("src")).expect("it is made");
    fs::write(
        project.join("src/main.rs"),
        include_str!("schemata/sample.rs"),
    )
    .expect("it is written");

    let project = Project::read(&project).expect("it is read");
    let mut schemata = Schemata::new(&project).expect("it is rewritten");
    let mutants = project.mutants;
    let possible = schemata.embedded();
    // Until what does not compile is out of it, as in the VM.
    let program = loop {
        match compiled(&root.join("all"), &schemata.files("no answer")) {
            Ok(program) => break program,
            Err(said) => {
                let blamed = schemata.blamed(&said);
                assert!(blamed.len() < 4, "a few at a time: {said}");
                schemata.leave_out(&blamed);
            }
        }
    };
    let embedded = schemata.embedded();

    let (plain, _) = run(&program, 0);
    let next = AtomicUsize::new(0);
    let check = || {
        while let index = next.fetch_add(1, Ordering::Relaxed)
            && index <= mutants.len()
        {
            // Number 0 is the project as it is.
            let (name, text) = match index.checked_sub(1) {
                None => ("no mutant".to_owned(), mutants[0].source().to_owned()),
                Some(index) => (mutants[index].to_string(), mutants[index].mutated()),
            };
            let alone = root.join(format!("alone-{index}"));
            let changed = compiled(&alone, &[("src/main.rs".to_owned(), text)]);
            if index > 0 && !embedded.contains(&index) {
                // Left out for a reason: it is no mutant, or not one to switch.
                assert!(changed.is_err() || !possible.contains(&index), "{name}");
                continue;
            }
            let changed = changed.unwrap_or_else(|said| panic!("{name}: {said}"));
            let ran = Command::new(changed).output().expect("it runs");
            let expected = String::from_utf8(ran.stdout).expect("it is text");
            if index == 0 {
                assert_eq!(plain, expected, "{name}");
                continue;
            }
            let (said, asked) = run(&program, index);
            assert_eq!(said, expected, "{name}");
            // Asked for wherever it matters: else it would be called a survivor.
            if said != plain {
                let index = u32::try_from(index).expect("it is small");
                assert!(asked.contains(&index), "{name}");
            }
        }
    };
    thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(check);
        }
    });

    let left_out: Vec<String> = (1..=mutants.len())
        .filter(|number| !embedded.contains(number))
        .map(|number| mutants[number - 1].to_string())
        .collect();
    println!(
        "{} of {} switched; not {left_out:#?}",
        embedded.len(),
        mutants.len()
    );
    assert!(embedded.len() > 45, "{}", embedded.len());
    fs::remove_dir_all(root).expect("the builds are removed");
}
