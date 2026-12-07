//! Text as listings on the web write it: names, places and details, built from tokens that
//! land on the rules of the calendar and Sheet writers (escaping, folding, CSV quoting, the
//! apostrophe that keeps a cell from being run as a formula) and on Unicode edges.

use std::fmt;

use ephyra::prelude::*;

/// Tokens a value is built from, a few at a time.
pub const TOKENS: &[&str] = &[
    "a",
    "Hack",
    "Brussels",
    "AI Hackathon 2026",
    "abcdefghijklmnopqrstuvwxyz0123456789",
    " ",
    "  ",
    ",",
    ", ",
    ";",
    ":",
    "\\",
    "\\n",
    "\"",
    "'",
    "=",
    "+",
    "-",
    "@",
    "~",
    "\n",
    "\r",
    "\r\n",
    "\t",
    "\u{0}",
    "\u{7}",
    "\u{1b}",
    "\u{7f}",
    "\u{85}",
    "\u{a0}",
    "\u{2028}",
    "\u{feff}",
    "é",
    "€",
    "日本",
    "🎬",
    "👩‍💻",
    "SUMMARY:",
    "BEGIN:VEVENT",
    "END:VEVENT",
    "https://x.test/a?b=1&c=2",
    "=HYPERLINK(\"x\")",
    "'=1+1",
    "Ended",
    "🔔 notified 2026-11-02",
    "fare checked via Google Flights",
];

/// A value made of [`TOKENS`]. It shrinks by dropping tokens and by trading a token for an
/// earlier one in the list.
#[derive(Clone, PartialEq)]
pub struct Text(pub Vec<&'static str>);

impl Text {
    pub fn get(&self) -> String {
        self.0.concat()
    }
}

impl fmt::Debug for Text {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self.get())
    }
}

/// Up to `max` tokens.
pub fn text_up_to(max: usize) -> BoxGen<Text> {
    gens::vec(gens::pick_from(TOKENS.to_vec()))
        .len(0..=max)
        .iso(Text, |t: &Text| t.0.clone())
        .boxed()
}

/// One to `max` tokens.
pub fn nonempty_text(max: usize) -> BoxGen<Text> {
    gens::vec(gens::pick_from(TOKENS.to_vec()))
        .len(1..=max)
        .iso(Text, |t: &Text| t.0.clone())
        .boxed()
}

/// What a reader that trims gives back of `value` once the writer has dropped the control
/// characters it drops: `None` when nothing is left.
pub fn trimmed(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}
