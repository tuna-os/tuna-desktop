//! Two pull requests that each add a named feature merge in either order
//! (#2662), with no text conflict and nothing to renumber.

// The generator `build.rs` runs, so the merged tree is read as a build reads it.
#[path = "../build/features.rs"]
mod generator;

use std::path::Path;
use std::process::Command;

/// Runs git in `repo`, with nothing from the user's or system's
/// configuration, and returns its output.
fn git(repo: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(repo)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .args([
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?}: {}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// All a pull request does to the schema crate to add the message `name`.
fn add_feature(repo: &Path, name: &str) {
    let source = format!(
        r#"//! A fixture feature.

use serde::{{Deserialize, Serialize}};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Payload {{
    pub on: bool,
}}

impl crate::Feature for Payload {{
    const NAME: &'static str = "{name}";

    fn is_valid(&self) -> bool {{
        true
    }}
}}
"#
    );
    std::fs::write(repo.join(format!("src/features/{name}.rs")), source).unwrap();
}

#[test]
fn two_branches_that_each_add_a_message_merge_in_both_orders() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path();
    let krate = Path::new(env!("CARGO_MANIFEST_DIR"));
    for tree in ["src", "build"] {
        copy_tree(&krate.join(tree), &repo.join(tree));
    }
    for file in ["Cargo.toml", "README.md", "build.rs"] {
        std::fs::copy(krate.join(file), repo.join(file)).unwrap();
    }
    git(repo, &["init", "--quiet", "--initial-branch=main"]);
    git(repo, &["add", "."]);
    git(repo, &["commit", "--quiet", "-m", "base"]);

    // The names sort next to each other, where a shared list would conflict.
    let names = ["zz_fixture_one", "zz_fixture_two"];
    for name in names {
        git(repo, &["checkout", "--quiet", "-b", name, "main"]);
        add_feature(repo, name);
        git(repo, &["add", "."]);
        git(repo, &["commit", "--quiet", "-m", name]);
    }

    let mut trees = Vec::new();
    for (order, merges) in [("first", names), ("second", [names[1], names[0]])] {
        git(repo, &["checkout", "--quiet", "-b", order, "main"]);
        for name in merges {
            // Fails, and so panics, on a conflict.
            git(repo, &["merge", "--quiet", "--no-ff", "--no-edit", name]);
        }
        let found = generator::names(&repo.join("src/features")).unwrap();
        for name in names {
            assert!(found.iter().any(|f| f == name), "{name} not in {found:?}");
        }
        assert!(found.is_sorted());
        trees.push(git(repo, &["rev-parse", "HEAD^{tree}"]));
    }
    assert_eq!(trees[0], trees[1], "the merge order changed the result");
}

#[test]
fn the_generator_lists_sorted_modules_and_ignores_the_readme() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("src/features")).unwrap();
    let features = root.join("src/features");
    let empty = generator::generate(&features).unwrap();
    assert!(
        empty.contains("pub const FEATURES: &[&str] = &[];"),
        "{empty}"
    );
    std::fs::write(features.join("README.md"), "no feature").unwrap();
    assert_eq!(generator::generate(&features).unwrap(), empty);

    add_feature(root, "beta");
    add_feature(root, "alpha_2");
    let both = generator::generate(&features).unwrap();
    assert!(both.contains(r#"&["alpha_2", "beta"]"#), "{both}");
    assert!(both.contains("pub mod alpha_2;") && both.contains("pub mod beta;"));
}

#[test]
fn the_generator_refuses_a_name_the_wire_would_not_carry() {
    for name in ["Upper", "2fast", "with-dash", &"a".repeat(65)] {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src/features")).unwrap();
        add_feature(dir.path(), name);
        let refused = generator::generate(&dir.path().join("src/features"));
        assert!(refused.is_err(), "{name}");
    }
    // The wire name is the file name: `NAME` may not say otherwise.
    let dir = tempfile::tempdir().unwrap();
    let features = dir.path().join("src/features");
    std::fs::create_dir_all(&features).unwrap();
    add_feature(dir.path(), "right");
    std::fs::rename(features.join("right.rs"), features.join("wrong.rs")).unwrap();
    let refused = generator::generate(&features).unwrap_err();
    assert!(refused.contains("wrong.rs"), "{refused}");
}
