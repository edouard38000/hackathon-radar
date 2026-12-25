//! Keeps the README's generated blocks in step with the binary, so CI
//! catches a stale block without mdsh installed.
//!
//! mdsh fills each block that follows a `<!-- `$ cargo run --quiet -- <args>` -->`
//! line with that command's output. This test runs the built binary with the
//! same arguments and fails when the block differs; run `mdsh` to update it.
//!
//! It also checks that the commands a newcomer pastes from the README and the
//! setup guide do what the text around them says.

use std::process::Command;

const BINARY: &str = env!("CARGO_BIN_EXE_hackathon-radar");
const README: &str = include_str!("../README.md");
const SETUP_GUIDE: &str = include_str!("../docs/setup-guide.md");
const CONTRIBUTING: &str = include_str!("../CONTRIBUTING.md");
const MARKER_START: &str = "<!-- `$ cargo run --quiet -- ";
const MARKER_END: &str = "` -->";

/// Each generated block: the binary's arguments and the block's text.
fn generated_blocks(readme: &str) -> Vec<(Vec<String>, String)> {
    let lines: Vec<&str> = readme.lines().collect();
    let mut blocks = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        if !line.contains("`$ ") {
            continue;
        }
        // mdsh also fills blocks written other ways; refuse those, so none
        // can go stale without this test noticing.
        let args = line
            .strip_prefix(MARKER_START)
            .and_then(|rest| rest.strip_suffix(MARKER_END))
            .unwrap_or_else(|| {
                panic!(
                    "write the mdsh command on line {} as {MARKER_START}<args>{MARKER_END}",
                    i + 1
                )
            });
        assert!(
            !args.contains(['"', '\'', '\\']),
            "the mdsh block for `{args}` has quoted arguments, which this test can't split"
        );
        assert_eq!(
            lines.get(i + 1).copied(),
            Some("```"),
            "the mdsh block for `{args}` must start right after its marker"
        );
        let body: Vec<&str> = lines[i + 2..]
            .iter()
            .take_while(|l| **l != "```")
            .copied()
            .collect();
        assert!(
            i + 2 + body.len() < lines.len(),
            "the mdsh block for `{args}` is never closed"
        );
        let args = args.split_whitespace().map(str::to_owned).collect();
        blocks.push((args, body.join("\n")));
    }
    blocks
}

#[test]
fn the_readme_has_the_help_block() {
    let blocks = generated_blocks(README);
    assert!(
        blocks.iter().any(|(args, _)| args == &["--help"]),
        "the README should carry the generated `--help` block"
    );
}

#[test]
fn the_readme_generated_blocks_match_the_binary() {
    for (args, block) in generated_blocks(README) {
        let output = Command::new(BINARY)
            .args(&args)
            .env_remove("CLICOLOR_FORCE")
            .env("NO_COLOR", "1")
            .output()
            .expect("the binary runs");
        assert!(output.status.success(), "`{args:?}` failed");
        let actual = String::from_utf8(output.stdout).expect("UTF-8 output");
        assert_eq!(
            block,
            actual.trim_end(),
            "README.md's block for `hackathon-radar {}` is out of date; run `mdsh` to update it",
            args.join(" ")
        );
    }
}

#[test]
fn a_block_is_read_up_to_its_closing_fence() {
    let readme = "x\n<!-- `$ cargo run --quiet -- doctor --help` -->\n```\na\n\nb\n```\nafter\n";
    assert_eq!(
        generated_blocks(readme),
        vec![(
            vec!["doctor".to_owned(), "--help".to_owned()],
            "a\n\nb".to_owned()
        )]
    );
}

#[test]
#[should_panic(expected = "write the mdsh command")]
fn a_marker_this_test_cannot_read_fails() {
    generated_blocks("<!-- `$ cargo run -q -- init --help` -->\n```\nx\n```\n");
}

/// The shell commands in a Markdown text: each `sh` block, also one in a list
/// or a quote.
fn shell_blocks(markdown: &str) -> Vec<String> {
    let mut blocks = Vec::new();
    let mut lines = markdown
        .lines()
        .map(|l| l.trim_start_matches([' ', '>']).trim_end());
    while let Some(line) = lines.next() {
        if line == "```sh" {
            let block: Vec<&str> = lines.by_ref().take_while(|l| *l != "```").collect();
            blocks.push(block.join("\n"));
        }
    }
    blocks
}

/// "Try it" is the first thing a visitor pastes, often with nothing but a
/// released binary. The block runs here in a real shell where `init` is the
/// real one and `run`, which would use the network and their Agent, is only
/// written down.
#[cfg(unix)]
#[test]
fn try_it_needs_only_the_binary_and_keeps_out_of_the_visitors_own_files() {
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    let section = README
        .split_once("\n### Try it\n")
        .expect("the README has a Try it section")
        .1;
    let section = section.split("\n### ").next().unwrap();
    let block = &shell_blocks(section)[0];

    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| {
        let path = dir.path().join(name);
        std::fs::create_dir(&path).unwrap();
        path
    };
    let (bin, home, throwaway) = (path("bin"), path("home"), path("throwaway"));
    let ran = dir.path().join("ran");
    let program = |name: &str, script: String| {
        let file = bin.join(name);
        std::fs::write(&file, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    program("mktemp", format!("echo '{}'", throwaway.display()));
    program(
        "hackathon-radar",
        format!(
            "[ \"$1\" = run ] || exec '{BINARY}' \"$@\"\nprintf '%s\\n' \"$@\" > '{}'",
            ran.display()
        ),
    );
    let output = Command::new("sh")
        .args(["-ec", block])
        .current_dir(dir.path())
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("HOME", &home)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "Try it fails when it is pasted:\n{block}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let ran = std::fs::read_to_string(ran).expect("Try it does a Run");
    let args: Vec<&str> = ran.lines().collect();
    let path_after = |flag: &str| {
        let at = args.iter().position(|a| *a == flag);
        Path::new(args[at.unwrap_or_else(|| panic!("the Run has no {flag}: {args:?}")) + 1])
    };
    assert!(args.contains(&"--dry-run"), "{args:?}");
    assert!(path_after("--db").starts_with(&throwaway), "{args:?}");
    assert!(path_after("--profile").starts_with(&throwaway), "{args:?}");
    hackathon_radar::profile::Profile::load(path_after("--profile")).unwrap();
    assert_eq!(
        std::fs::read_dir(&home).unwrap().count(),
        0,
        "Try it wrote in the visitor's home folder"
    );
}

/// Commands that are alternatives or undo each other: a block holding two of a
/// group does both when it is pasted whole.
const ONE_PER_BLOCK: &[&[&str]] = &[
    &["cargo install "],
    &["hackathon-radar doctor"],
    &["hackathon-radar import-sheet"],
    &[
        "hackathon-radar schedule install",
        "hackathon-radar schedule uninstall",
    ],
];

#[test]
fn every_command_block_can_be_pasted_whole() {
    for (file, text) in [
        ("README.md", README),
        ("docs/setup-guide.md", SETUP_GUIDE),
        ("CONTRIBUTING.md", CONTRIBUTING),
    ] {
        for block in shell_blocks(text) {
            // zsh, the shell on macOS, takes a typed or pasted `# comment` as
            // more arguments, so the command it follows fails.
            assert!(
                !block
                    .lines()
                    .any(|l| l.starts_with('#') || l.contains(" # ")),
                "{file} has a comment in a command block; say it in the text instead:\n{block}"
            );
            for group in ONE_PER_BLOCK {
                let found = |line: &&str| group.iter().any(|command| line.contains(command));
                assert!(
                    block.lines().filter(found).count() <= 1,
                    "{file} mixes {group:?} in one block; give each its own:\n{block}"
                );
            }
        }
    }
}
