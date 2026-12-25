//! What the Profile's errors say when its calendars are written wrong. Every command prints them,
//! so a scheduled Run logs them, and a calendar's address can hold a secret key.

use std::path::Path;

use ephyra::prelude::*;
use hackathon_radar::profile::{Profile, ProfileDocument};

use super::props;

const PIECES: &[&str] = &[
    "https://calendar.example.org/SECRET/basic.ics",
    "https://me:SECRET@calendar.example.org:8443?key=SECRET",
    "webcal://calendar.example.org/SECRET#SECRET",
    "calendar.example.org/SECRET/basic.ics",
    "SECRET/basic.ics",
    "[",
    "]",
    "\"",
    "'",
    "\"\"\"",
    ",",
    " ",
    "\n",
    "=",
    "#",
    "\\",
    "é",
    "ics",
];

/// Whatever is written after `ics = `, neither reader of the Profile (a Run's and `init`'s) shows
/// a part of an address that can be private.
#[ephyra::test(config = props(1000), gen = gens::vec(gens::pick_from(PIECES.to_vec())).len(1..=8))]
fn a_mistake_in_the_calendars_never_shows_an_address(pieces: Vec<&'static str>) -> TestResult {
    let text = format!(
        "countries = [\"Belgium\"]\n[home]\ncity = \"Lyon\"\nairports = [\"LYS\"]\n\
         [sources]\nics = {}\n",
        pieces.concat()
    );
    let path = Path::new("profile.toml");
    let errors = [
        Profile::from_toml(&text, path).err(),
        ProfileDocument::parse(&text, path).err(),
    ];
    classify(errors.iter().all(Option::is_none), "no mistake");
    for error in errors.iter().flatten() {
        let said = error.to_string();
        classify(said.contains(": line "), "says where");
        if said.contains("SECRET") {
            return TestResult::fail(said);
        }
    }
    TestResult::Pass
}
