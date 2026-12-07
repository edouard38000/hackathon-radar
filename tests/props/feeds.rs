//! iCalendar feeds as a calendar Source might serve them, well formed or not: lines and pieces
//! of lines that land on the reader's rules (folding, nesting, quoted parameters, escaping,
//! dates), in any order.

use std::fmt;

use ephyra::prelude::*;

const PIECES: &[&str] = &[
    "BEGIN:VCALENDAR\r\n",
    "END:VCALENDAR\r\n",
    "BEGIN:VEVENT\r\n",
    "END:VEVENT\r\n",
    "BEGIN:VALARM\r\n",
    "END:VALARM\r\n",
    "begin:vevent\n",
    "END: VEVENT \n",
    "SUMMARY:Hack\\, Build\\; Ship\r\n",
    "SUMMARY;ALTREP=\"https://x.test/a:b\":Real\r\n",
    "DESCRIPTION:line\\nnext\\\r\n",
    "DTSTART;VALUE=DATE:20261120\r\n",
    "DTEND;VALUE=DATE:20261123\r\n",
    "DTSTART;TZID=Europe/Brussels:20261120T090000\r\n",
    "DTEND:20261121T180000Z\r\n",
    "DTSTART:00000101\r\n",
    "DTEND;VALUE=DATE:99991231\r\n",
    "DTSTART:2026112é\r\n",
    "DTSTART:soon\r\n",
    "DTEND:\r\n",
    " folded\r\n",
    "\tfolded\r\n",
    " \r\n",
    "\r\n",
    "\n",
    "\r",
    ":",
    ";",
    "=",
    "\"",
    "\\",
    "\u{feff}",
    "é",
    "🎬",
    "\u{0}",
    "X-WR-CALNAME:hackathons\r\n",
    ";;;:\r\n",
    "\"unclosed:quote\r\n",
    "NAME;PARAM:value\r\n",
    "NAME;=:value\r\n",
];

/// A feed: pieces in the order drawn.
#[derive(Clone, PartialEq)]
pub struct Feed(pub Vec<&'static str>);

impl Feed {
    pub fn text(&self) -> String {
        self.0.concat()
    }
}

impl fmt::Debug for Feed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self.text())
    }
}

pub fn feed() -> BoxGen<Feed> {
    gens::vec(gens::pick_from(PIECES.to_vec()))
        .len(0..=30)
        .iso(Feed, |f: &Feed| f.0.clone())
        .boxed()
}
