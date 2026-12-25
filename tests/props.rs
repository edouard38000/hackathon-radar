//! Property tests with Ephyra (#64): the deadline calendar and the Sheet export read back what
//! they wrote, the calendar reader takes any feed, the Duplicate listing rules behave, and the
//! Eligibility facts kept with a judgement change only when an answer does.
//!
//! The defaults below keep CI fast. A longer local run:
//! `EPHYRA_TESTS=5000 EPHYRA_BUDGET_MS=60000 cargo test --test props`.
//! A failure prints an `EPHYRA_REPLAY=seed:iteration` line that reruns exactly that case.
//!
//! A normal run replays and saves its counterexamples in the tracked `.ephyra/regressions/`.
//! A long run (the ignored `__ephyra_check_*` tests Ephyra adds, run with
//! `cargo test --test props -- --ignored`) keeps its own in `.ephyra/long-runs/`, which git
//! ignores and normal runs don't read: see [`props`]. `EPHYRA_REGRESSIONS_DIR` overrides both.
//!
//! Readers that trim (`Event::text`, `Layout::cell`) are documented to, so the expected value of
//! a round trip is the written value trimmed, and `None` when nothing is left.

#[path = "support/mod.rs"]
mod support;

#[path = "props/feeds.rs"]
mod feeds;
#[path = "props/links.rs"]
mod links;
#[path = "props/listings.rs"]
mod listings;
#[path = "props/profile_errors.rs"]
mod profile_errors;
#[path = "props/schedule.rs"]
mod schedule;
#[path = "props/text.rs"]
mod text;

use std::collections::{HashMap, HashSet};
use std::path::Path;

use chrono::{Datelike, Days, NaiveDate, TimeZone, Utc, Weekday};
use ephyra::prelude::*;
use hackathon_radar::agent::TravelFunded;
use hackathon_radar::candidate::Candidate;
use hackathon_radar::deadlines::reminder_is_due;
use hackathon_radar::export::ics::{calendar, escape, fold};
use hackathon_radar::export::sheet::{row, sheet};
use hackathon_radar::fares::{FareQuery, FoundFare, Priced};
use hackathon_radar::ics::parse_events;
use hackathon_radar::judging::eligibility_asked;
use hackathon_radar::matching::compare::{
    compare, name_similarity, name_similarity_in, normalise_link,
};
use hackathon_radar::matching::merge;
use hackathon_radar::profile::Profile;
use hackathon_radar::report::Listed;
use hackathon_radar::sheet_layout::{
    Column, FareCell, GettingThere, Layout, NoteMarks, Row, RowError, TravelCovered, duration,
    parse_fare, read_csv,
};
use hackathon_radar::sources::Source;
use hackathon_radar::sources::cassini::{self, Cassini};
use hackathon_radar::sources::dev_events::{self, DevEvents};
use hackathon_radar::store::{ListingKey, Store, key_of};
use hackathon_radar::travel::{Trip, TripKind};

use feeds::Feed;
use links::{Link, flip_ascii};
use listings::{Found, Listing, base_day};
use support::{FakeAgent, FixtureHttp, date};
use text::{Text, text_up_to, trimmed};

// ---------------------------------------------------------------- config

/// Where a normal run replays and saves counterexamples: tracked, so a bug found once stays
/// checked on every run.
const REGRESSIONS: &str = ".ephyra/regressions";

/// Where a long run saves its counterexamples: ignored by git and never read by a normal run,
/// so a long run leaves no change a builder could commit by mistake.
const LONG_RUN_REGRESSIONS: &str = ".ephyra/long-runs";

/// The ignored test Ephyra adds for a property's long run is `__ephyra_check_<property>`, and
/// it builds its config from the same expression as the property. The test harness names the
/// thread a test runs on after the test, which is the only thing that tells the two apart.
fn regressions_dir() -> &'static str {
    let long_run = std::thread::current().name().is_some_and(|test| {
        test.rsplit("::")
            .next()
            .unwrap_or(test)
            .starts_with("__ephyra_check_")
    });
    if long_run {
        LONG_RUN_REGRESSIONS
    } else {
        REGRESSIONS
    }
}

/// The config of every property: `tests` inputs, with its counterexamples in the folder of the
/// run it's in ([`regressions_dir`]).
fn props(tests: u64) -> Config {
    Config::default()
        .tests(tests)
        .regressions_dir(regressions_dir())
}

#[test]
fn long_runs_keep_their_counterexamples_out_of_the_tracked_regressions() {
    for (thread, folder) in [
        (
            "props::__ephyra_check_written_text_reads_back",
            LONG_RUN_REGRESSIONS,
        ),
        (
            "__ephyra_check_written_text_reads_back",
            LONG_RUN_REGRESSIONS,
        ),
        ("written_text_reads_back", REGRESSIONS),
        ("a__ephyra_check_b", REGRESSIONS),
    ] {
        let dir = std::thread::Builder::new()
            .name(thread.into())
            .spawn(|| props(1).regressions.dir)
            .unwrap()
            .join()
            .unwrap();
        assert_eq!(dir, Path::new(folder), "on thread {thread}");
    }
    assert!(props(1).regressions.replay);
}

/// Every property takes its config from [`props`], so none has a long run that writes into the
/// tracked regressions.
#[test]
fn every_property_picks_its_regressions_folder() {
    let source = [
        include_str!("props.rs"),
        include_str!("props/profile_errors.rs"),
        include_str!("props/schedule.rs"),
    ]
    .concat();
    let attribute = concat!("#[ephyra", "::test(");
    let properties: Vec<&str> = source
        .lines()
        .filter(|l| l.trim_start().starts_with(attribute))
        .collect();
    assert!(
        properties.len() >= 12,
        "found {} properties",
        properties.len()
    );
    for line in properties {
        let config = &line.trim_start()[attribute.len()..];
        assert!(
            config.starts_with("config = props("),
            "a property without props(): {line}"
        );
    }
}

// ---------------------------------------------------------------- helpers

/// What the calendar writer keeps of a TEXT value: everything but the control characters it
/// drops (`escape` writes a newline as `\n` and drops the rest).
fn kept_by_escape(value: &str) -> String {
    value
        .chars()
        .filter(|c| *c == '\n' || !c.is_control())
        .collect()
}

fn profile() -> Profile {
    support::profile(&["Belgium"])
}

fn listed(listings: &[Listing]) -> Vec<Listed> {
    listings
        .iter()
        .enumerate()
        .map(|(i, l)| l.listed(i))
        .collect()
}

/// The physical lines of a calendar file, without their CRLF; `None` when a line doesn't end
/// with CRLF.
fn physical_lines(text: &str) -> Option<Vec<&str>> {
    let body = text.strip_suffix("\r\n")?;
    let lines: Vec<&str> = body.split("\r\n").collect();
    lines
        .iter()
        .all(|l| !l.contains(['\r', '\n']))
        .then_some(lines)
}

/// The exported Sheet of `listed`, read back as `import-sheet` reads it: its layout and its
/// data rows.
fn read_back(listed: &[Listed]) -> Result<(Layout, Vec<Vec<String>>), String> {
    let sheet = sheet(listed, &profile(), base_day()).map_err(|e| format!("{e:#}"))?;
    let mut records = read_csv(&sheet.text).map_err(|e| format!("{e:#}"))?;
    if records.is_empty() {
        return Err("no header row".into());
    }
    let header = records.remove(0);
    let layout = Layout::from_header(&header)?;
    Ok((layout, records))
}

/// The cells of a Listed whose exported value is a field as the listing wrote it.
fn written_cells(l: &Listed) -> Vec<(Column, Option<String>)> {
    vec![
        (Column::Hackathon, Some(l.hackathon.name.clone())),
        (Column::City, l.hackathon.city.clone()),
        (Column::Country, l.hackathon.country.clone()),
        (
            Column::Eligibility,
            l.judgement.eligibility_restriction.clone(),
        ),
        (Column::Link, l.hackathon.link.clone()),
        (
            Column::GettingThere,
            l.trip.as_ref().map(|t| t.label.clone()),
        ),
        (Column::EstReturnFare, l.fare.clone()),
        (Column::FoundOn, Some(l.sources.join(", "))),
    ]
}

/// A cell starting with `'` and a formula character, which bug #65 (fixed) read back without its
/// apostrophe.
fn apostrophe_then_formula(value: &str) -> bool {
    value
        .strip_prefix('\'')
        .is_some_and(|rest| rest.starts_with(['=', '+', '-', '@', '\t', '\r']))
}

/// Checks that every written cell of every exported row reads back, skipping the cells `skip`
/// says to.
fn cells_read_back(listings: &[Listing], skip: impl Fn(&str) -> bool) -> TestResult {
    let listed = listed(listings);
    let (layout, records) = match read_back(&listed) {
        Ok(read) => read,
        Err(e) => return TestResult::fail(format!("the export didn't read back: {e}")),
    };
    if records.len() != listed.len() {
        return TestResult::fail(format!(
            "{} rows written, {} read",
            listed.len(),
            records.len()
        ));
    }
    for (l, cells) in listed.iter().zip(&records) {
        let written = row(l, &profile(), base_day());
        if *cells != written {
            return TestResult::fail(format!("the CSV changed a row: {written:?} → {cells:?}"));
        }
        for (column, value) in written_cells(l) {
            if value.as_deref().is_some_and(&skip) {
                continue;
            }
            let expected = value.as_deref().and_then(trimmed);
            let read = layout.cell(cells, column).map(str::to_owned);
            if read != expected {
                return TestResult::fail(format!(
                    "{column:?}: wrote {value:?}, read back {read:?}"
                ));
            }
        }
    }
    TestResult::Pass
}

// ---------------------------------------------------------------- 1. the calendar's text

/// A SUMMARY or DESCRIPTION written by the calendar writer (`escape`, then `fold`) reads back
/// through `parse_events` and `Event::text` as the value minus the control characters the
/// writer drops, trimmed (`Event::text` trims).
#[ephyra::test(config = props(500), gen = (text_up_to(12), gens::bool()))]
fn written_text_reads_back(input: (Text, bool)) -> TestResult {
    let (value, description) = input;
    let value = value.get();
    let name = if description {
        "DESCRIPTION"
    } else {
        "SUMMARY"
    };
    let feed = format!(
        "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\n{}END:VEVENT\r\nEND:VCALENDAR\r\n",
        fold(&format!("{name}:{}", escape(&value)))
    );
    let events = parse_events(&feed);
    if events.len() != 1 {
        return TestResult::fail(format!("{} events read", events.len()));
    }
    let expected = trimmed(&kept_by_escape(&value));
    classify(expected.is_none(), "blank");
    classify(value.contains('\n'), "newline");
    TestResult::check(
        events[0].text(name) == expected,
        format!("read {:?}, expected {expected:?}", events[0].text(name)),
    )
}

/// Every physical line `fold` writes is at most 75 octets, ends with CRLF, and a continuation
/// starts with a space; taking the folds out gives the line back. (A `String` can't hold half
/// a character, so that it never splits one is checked by the octet count: a split would have
/// panicked or made a line longer.)
#[ephyra::test(config = props(500), gen = text_up_to(40))]
fn folded_lines_stay_within_75_octets(value: Text) -> TestResult {
    let line = format!("DESCRIPTION:{}", escape(&value.get()));
    let folded = fold(&line);
    let Some(lines) = physical_lines(&folded) else {
        return TestResult::fail(format!("not CRLF lines: {folded:?}"));
    };
    classify(lines.len() > 1, "folded");
    if let Some(long) = lines.iter().find(|l| l.len() > 75) {
        return TestResult::fail(format!("{} octets: {long:?}", long.len()));
    }
    if lines[1..].iter().any(|l| !l.starts_with(' ')) {
        return TestResult::fail("a continuation without its leading space");
    }
    let unfolded: String = lines
        .iter()
        .enumerate()
        .map(|(i, l)| if i == 0 { *l } else { &l[1..] })
        .collect();
    TestResult::check(unfolded == line, "unfolding changed the line")
}

/// The deadline calendar of any Hackathons reads back: one event per deadline, each with its
/// `Apply: <name>` SUMMARY and its DESCRIPTION (place, dates, link) as written, its deadline as
/// a one-day all-day event, a UID of its own, and no line over 75 octets.
#[ephyra::test(config = props(200), gen = gens::vec(listings::listing()).len(0..=3))]
fn calendar_events_read_back(listings: Vec<Listing>) -> TestResult {
    let listed = listed(&listings);
    let now = Utc.with_ymd_and_hms(2026, 11, 1, 8, 0, 0).unwrap();
    let cal = calendar(&listed, &profile(), now);
    let Some(lines) = physical_lines(&cal.text) else {
        return TestResult::fail("not CRLF lines");
    };
    if let Some(long) = lines.iter().find(|l| l.len() > 75) {
        return TestResult::fail(format!("{} octets: {long:?}", long.len()));
    }
    let events = parse_events(&cal.text);
    let with_deadline: Vec<&Listed> = listed
        .iter()
        .filter(|l| l.judgement.deadline.is_some())
        .collect();
    classify(with_deadline.is_empty(), "no deadline");
    if events.len() != cal.events || events.len() != with_deadline.len() {
        return TestResult::fail(format!(
            "{} deadlines, {} events counted, {} read",
            with_deadline.len(),
            cal.events,
            events.len()
        ));
    }
    let mut uids = HashSet::new();
    for (l, event) in with_deadline.iter().zip(&events) {
        let summary = trimmed(&kept_by_escape(&format!("Apply: {}", l.hackathon.name)));
        if event.text("SUMMARY") != summary {
            return TestResult::fail(format!(
                "SUMMARY read {:?}, expected {summary:?}",
                event.text("SUMMARY")
            ));
        }
        let mut description = Vec::new();
        description.extend(l.place());
        description.push(l.dates());
        description.extend(l.hackathon.link.clone());
        let description = trimmed(&kept_by_escape(&description.join("\n")));
        if event.text("DESCRIPTION") != description {
            return TestResult::fail(format!(
                "DESCRIPTION read {:?}, expected {description:?}",
                event.text("DESCRIPTION")
            ));
        }
        let deadline = l.judgement.deadline;
        if event.start_date() != deadline || event.end_date() != deadline {
            return TestResult::fail(format!(
                "deadline {deadline:?} read as {:?}..{:?}",
                event.start_date(),
                event.end_date()
            ));
        }
        let Some(uid) = event.text("UID") else {
            return TestResult::fail("an event without a UID");
        };
        if !uids.insert(uid.clone()) {
            return TestResult::fail(format!("UID {uid:?} twice"));
        }
    }
    TestResult::Pass
}

// ---------------------------------------------------------------- 2. any feed

/// `parse_events`, and reading what it found, never panics, whatever a feed holds.
#[ephyra::test(config = props(1000), gen = feeds::feed())]
fn parse_events_never_panics(feed: Feed) -> bool {
    let events = parse_events(&feed.text());
    classify(events.is_empty(), "no event");
    classify(events.len() > 1, "several events");
    for event in &events {
        let _ = (event.start_date(), event.end_date());
        for property in &event.properties {
            let _ = event.text(&property.name);
            let _ = property.param("VALUE");
        }
    }
    true
}

// ---------------------------------------------------------------- 3. the Sheet

/// Every cell an exported Sheet row writes from a listing's own text reads back through
/// `read_csv` and `Layout::cell` as written (trimmed), and the CSV gives back each row exactly.
#[ephyra::test(config = props(300), gen = gens::vec(listings::listing()).len(1..=3))]
fn sheet_cells_read_back(listings: Vec<Listing>) -> TestResult {
    cells_read_back(&listings, |_| false)
}

/// Countries as Sources store them, which `parse_country` reads.
const COUNTRY_NAMES: &[Option<&str>] =
    &[None, Some("Belgium"), Some("United Kingdom"), Some("Japan")];
/// Trip labels as `travel.rs` writes them.
const TRIP_LABELS: &[Option<&str>] = &[
    None,
    Some("local"),
    Some("local, train ~30min"),
    Some("train ~2h"),
    Some("train ~1h30"),
    Some("fly BRU→MUC"),
    Some("no practical flight (train ~10h)"),
    Some("no practical train or flight"),
];
/// Fare slots as `report.rs` and `fares.rs` write them. "price not found" is only in
/// `parse_fare`'s own test, because a longer list here changes the rows that the counterexamples
/// saved in `.ephyra/regressions/` stand for.
const FARE_SLOTS: &[Option<&str>] = &[
    None,
    Some("travel paid"),
    Some("fare not looked up yet"),
    Some("fare checked closer to the date"),
    Some("~€185"),
    Some("~€96 from CRL (unverified)"),
];

/// A listing, with a country, Trip label and Fare slot of the forms the engine writes.
type RowInput = (
    Listing,
    Option<&'static str>,
    Option<&'static str>,
    Option<&'static str>,
);

fn row_inputs() -> BoxGen<RowInput> {
    (
        listings::listing(),
        gens::pick_from(COUNTRY_NAMES.to_vec()),
        gens::pick_from(TRIP_LABELS.to_vec()),
        gens::pick_from(FARE_SLOTS.to_vec()),
    )
        .boxed()
}

/// An exported row reads back through `Row::parse`, column by column: its name, dates
/// (Start, End, Apply by, First seen, Last checked), country, Application status, Travel covered
/// (how and its detail), Getting there, fare, eligibility, link, Found on, and the Notes'
/// marks (the Doesn't Fit reason as written, and no notified, Ended or checked-fare mark the
/// export didn't write). A blank name is the one thing that doesn't read: `MissingName`.
#[ephyra::test(config = props(300), gen = row_inputs())]
fn exported_rows_read_back_through_row_parse(input: RowInput) -> TestResult {
    row_round_trip(input, |_| false)
}

/// [`exported_rows_read_back_through_row_parse`] with the cells bug #65 broke (fixed) skipped,
/// as it was written to show bug #68 (fixed) alone.
#[ephyra::test(config = props(300), gen = row_inputs())]
fn exported_notes_read_back(input: RowInput) -> TestResult {
    row_round_trip(input, apostrophe_then_formula)
}

fn row_round_trip(input: RowInput, skip: fn(&str) -> bool) -> TestResult {
    let (listing, country, label, fare) = input;
    let mut l = listing.listed(0);
    l.hackathon.country = country.map(Into::into);
    l.trip = label.map(|label| Trip {
        kind: TripKind::Train,
        train_minutes: None,
        airport: None,
        label: label.into(),
    });
    l.fare = fare.map(Into::into);
    let (layout, records) = match read_back(std::slice::from_ref(&l)) {
        Ok(read) => read,
        Err(e) => return TestResult::fail(format!("the export didn't read back: {e}")),
    };
    let parsed = Row::parse(&records[0], &layout);
    let Some(name) = trimmed(&l.hackathon.name) else {
        return TestResult::check(
            parsed == Err(RowError::MissingName),
            format!("a blank name read as {parsed:?}"),
        );
    };
    let row = match parsed {
        Ok(row) => row,
        // Bug #65 (fixed) stripped a name such as `'\r` down to a blank one.
        Err(RowError::MissingName) if skip(&l.hackathon.name) => return TestResult::Pass,
        Err(e) => return TestResult::fail(format!("the row didn't read: {e}")),
    };
    let detail = match l.judgement.travel_funded {
        TravelFunded::None => None,
        _ => l.judgement.travel_detail.as_deref().and_then(trimmed),
    };
    let travel = match l.judgement.travel_funded {
        TravelFunded::None => TravelCovered::No,
        TravelFunded::Partial => TravelCovered::Partial(detail),
        TravelFunded::Full => TravelCovered::Yes(detail),
    };
    let text_reads_back = |read: &Option<String>, written: &Option<String>| {
        written.as_deref().is_some_and(skip) || *read == written.as_deref().and_then(trimmed)
    };
    let checks: Vec<(&str, bool)> = vec![
        ("name", skip(&l.hackathon.name) || row.name == name),
        ("start", row.start == l.hackathon.start),
        ("end", row.end == l.hackathon.end),
        ("apply by", row.apply_by == l.judgement.deadline),
        ("first seen", row.first_seen == l.first_seen),
        ("last checked", row.last_checked == l.last_seen),
        ("country", row.country == country),
        ("status", row.status == l.status),
        ("travel covered", row.travel_covered == travel),
        (
            "getting there",
            row.getting_there == label.and_then(GettingThere::parse),
        ),
        ("fare", row.fare == fare.and_then(parse_fare)),
        (
            "eligibility",
            text_reads_back(&row.eligibility, &l.judgement.eligibility_restriction),
        ),
        ("link", text_reads_back(&row.link, &l.hackathon.link)),
    ];
    if let Some((what, _)) = checks.iter().find(|(_, ok)| !ok) {
        return TestResult::fail(format!("{what} didn't read back: {row:?} from {l:?}"));
    }
    let marks = row.marks();
    let expected = NoteMarks {
        ruled_out: l.not_fitting.as_deref().map(|why| why.trim().to_owned()),
        ..NoteMarks::default()
    };
    TestResult::check(
        marks == expected,
        format!(
            "Notes {:?} read as {marks:?}, expected {expected:?}",
            row.notes
        ),
    )
}

// ---------------------------------------------------------------- 4. durations and fares

/// A train journey written by `duration` (as `import-sheet` writes Trip labels) reads back as
/// the same minutes in each form Getting there takes. The reader takes 1 to 9,999 minutes.
#[ephyra::test(config = props(1000), gen = gens::int(1u32..=9_999))]
fn durations_read_back(minutes: u32) -> TestResult {
    let d = duration(minutes);
    classify(minutes.is_multiple_of(60), "whole hours");
    classify(minutes < 60, "under an hour");
    let train = GettingThere::parse(&format!("train {d}"));
    let local = GettingThere::parse(&format!("local, train {d}"));
    let none = GettingThere::parse(&format!("no practical flight (train {d})"));
    TestResult::check(
        train == Some(GettingThere::Train { minutes })
            && local
                == Some(GettingThere::Local {
                    train_minutes: Some(minutes),
                })
            && none
                == Some(GettingThere::NoPracticalFlight {
                    train_minutes: Some(minutes),
                }),
        format!("{d:?} read as {train:?}, {local:?}, {none:?}"),
    )
}

/// The currencies a Profile can count in, by symbol and by code, from small to large units.
const CURRENCIES: &[&str] = &[
    "EUR", "USD", "GBP", "JPY", "INR", "CAD", "AUD", "NZD", "CHF", "SEK", "IDR", "VND", "KRW",
];
const FROM_AIRPORTS: &[Option<&str>] = &[None, Some("BRU"), Some("CRL"), Some("AMS")];

/// A stored Fare: currency, price, Home airport it leaves from, verified.
type StoredFare = (&'static str, u32, Option<&'static str>, bool);

fn stored_fares(amounts: BoxGen<u32>) -> BoxGen<StoredFare> {
    (
        gens::pick_from(CURRENCIES.to_vec()),
        amounts,
        gens::pick_from(FROM_AIRPORTS.to_vec()),
        gens::bool(),
    )
        .boxed()
}

/// The Fare slot as the exports write it: the real `Priced::fare_text` of a stored Fare,
/// written into a Sheet row, then read back by `Layout::cell` and `parse_fare`.
fn fare_round_trip(fare: StoredFare) -> TestResult {
    let (currency, price, from, verified) = fare;
    let text = format!(
        "currency = \"{currency}\"\ncountries = [\"Belgium\"]\n\n[home]\ncity = \"Brussels\"\n\
         airports = [\"BRU\", \"CRL\"]\n\n[travel]\nflight_budget = 200\n"
    );
    let profile = Profile::from_toml(&text, Path::new("props-profile.toml")).unwrap();
    let mut store = Store::open_in_memory().unwrap();
    let start = base_day() + Days::new(20);
    let hackathon = Candidate {
        source: "hackathon.be".into(),
        source_key: "1".into(),
        name: "Munich Hack".into(),
        start,
        end: start + Days::new(1),
        city: Some("Munich".into()),
        location: None,
        country: Some("Germany".into()),
        link: None,
    };
    let trip = Trip {
        kind: TripKind::Flight,
        train_minutes: None,
        airport: Some("MUC".into()),
        label: "fly BRU→MUC".into(),
    };
    store
        .save_trips(&[(&hackathon, Some(trip.clone()))])
        .unwrap();
    let query = FareQuery::for_hackathon(&profile, &hackathon, "MUC");
    let found = FoundFare {
        price,
        from_airport: from.map(Into::into),
    };
    store
        .save_fare(&query, Some(&found), verified, "props", base_day())
        .unwrap();
    let priced = Priced::from_store(
        &profile,
        &store,
        std::slice::from_ref(&hackathon),
        base_day(),
    )
    .unwrap();
    let Some(slot) = priced.fare_text(&hackathon) else {
        return TestResult::fail("no Fare slot");
    };
    let mut listed = listings::listing_for_fare(&hackathon, trip, &slot);
    listed.fare_check = priced.check(&hackathon).cloned();
    let (layout, records) = match read_back(std::slice::from_ref(&listed)) {
        Ok(read) => read,
        Err(e) => return TestResult::fail(format!("the export didn't read back: {e}")),
    };
    let cell = layout.cell(&records[0], Column::EstReturnFare);
    let read = cell.and_then(parse_fare);
    let from_airport = from.filter(|f| *f != "BRU").map(str::to_owned);
    classify(price >= 1_000_000, "a million or more");
    match read {
        Some(FareCell::Price {
            amount,
            from_airport: read_from,
            verified: read_verified,
            ..
        }) if amount == price && read_from == from_airport && read_verified == Some(verified) => {
            TestResult::Pass
        }
        other => TestResult::fail(format!("{slot:?} (cell {cell:?}) read as {other:?}")),
    }
}

/// `parse_fare` of an exported Fare gives the same amount, Home airport and verified mark, for
/// any price a Fare holds but `u32::MAX`: `parse_amount` reads amounts below `u32::MAX` only
/// (its range stops there, so a rounded amount always fits), and a Fare of 4,294,967,295 isn't
/// one a flight costs.
#[ephyra::test(config = props(300), gen = stored_fares(gens::int(1u32..=u32::MAX - 1).boxed()))]
fn exported_fares_read_back(fare: StoredFare) -> TestResult {
    fare_round_trip(fare)
}

// ---------------------------------------------------------------- Deadline reminders

/// A Profile's schedule days and `reminder_days`, how many days after [`base_day`] a Hackathon
/// becomes known, and how many days later it closes.
type ReminderInput = (Vec<Weekday>, u32, u64, u64);

fn reminder_inputs() -> BoxGen<ReminderInput> {
    use Weekday::{Fri, Mon, Sat, Sun, Thu, Tue, Wed};
    (
        gens::vec(gens::pick_from(vec![Mon, Tue, Wed, Thu, Fri, Sat, Sun])).len(1..=7),
        gens::int(0u32..=10),
        gens::int(0u64..=6),
        gens::int(0u64..=30),
    )
        .boxed()
}

/// Whatever days Runs happen on, a Deadline reminder goes out on the last Run that is at least
/// `reminder_days` before the deadline. For a Hackathon that becomes known too late for that, it
/// goes out on the first Run there is.
#[ephyra::test(config = props(1000), gen = reminder_inputs())]
fn a_reminder_goes_out_on_the_last_run_that_is_early_enough(input: ReminderInput) -> TestResult {
    let (days, reminder_days, known, closes) = input;
    let mut profile = profile();
    profile.schedule.days = days;
    profile.deadlines.reminder_days = reminder_days;
    let known = base_day() + Days::new(known);
    let deadline = known + Days::new(closes);
    let runs: Vec<NaiveDate> = known
        .iter_days()
        .take_while(|day| *day <= deadline)
        .filter(|day| profile.schedule.days.contains(&day.weekday()))
        .collect();

    let ahead = |run: &NaiveDate| (deadline - *run).num_days();
    let early_enough = runs
        .iter()
        .rfind(|run| ahead(run) >= i64::from(reminder_days));
    let expected = early_enough.or(runs.first());
    classify(runs.is_empty(), "no Run before the deadline");
    classify(early_enough.is_some(), "a Run early enough");

    let sent = runs
        .iter()
        .find(|run| reminder_is_due(&profile, deadline, **run));
    TestResult::check(
        sent == expected,
        format!("sent on {sent:?} instead of {expected:?}, for {deadline}"),
    )
}

// ---------------------------------------------------------------- Source pages

/// One made-up event of dev.events' hackathon page: its name, whether it is a hackathon, its city
/// and country unless it is online, its first day counted from `base_day`, and its length in days.
type DevEvent = (Text, bool, Option<(&'static str, &'static str)>, (u64, u64));

fn dev_event() -> BoxGen<DevEvent> {
    (
        text_up_to(4),
        gens::bool(),
        gens::option(gens::pick_from(vec![
            ("Mannheim", "Germany"),
            ("Singapore", "Singapore"),
            ("Tempe", "United States"),
        ])),
        (gens::int(0u64..=400), gens::int(0u64..=20)),
    )
        .boxed()
}

/// Every in-person hackathon on dev.events' pages comes back once, as its page gives it, and
/// nothing else does.
#[ephyra::test(config = props(300), gen = gens::vec(gens::vec(dev_event()).len(0..=3)).len(1..=3))]
fn dev_events_gives_every_in_person_hackathon_on_its_pages(
    pages: Vec<Vec<DevEvent>>,
) -> TestResult {
    let mut expected = Vec::new();
    let mut site = vec![(dev_events::FEED_URL.to_owned(), "<rss></rss>".to_owned())];
    // The site repeats its sponsored event on top of every page.
    let mut sponsored = String::new();
    for (p, events) in (1..).zip(&pages) {
        let mut html = sponsored.clone();
        for (i, (name, hackathon, place, (first, days))) in events.iter().enumerate() {
            let start = base_day() + Days::new(*first);
            let end = start + Days::new(*days);
            let kind = if *hackathon {
                "hackathon"
            } else {
                "conference"
            };
            let link = format!("https://dev.events/conferences/event-{p}-{i}");
            let mut event = serde_json::json!({
                "@type": "EducationEvent",
                "name": name.get(),
                "eventAttendanceMode": "https://schema.org/OnlineEventAttendanceMode",
                "description": format!("Tech {kind} Online"),
                "startDate": format!("{start}T00:00:00.000+00:00"),
                "endDate": format!("{end}T00:00:00.000+00:00"),
                "url": link,
            });
            if let Some((city, country)) = place {
                let location = format!("{city}, {country}");
                event["eventAttendanceMode"] =
                    "https://schema.org/OfflineEventAttendanceMode".into();
                event["description"] = format!("Tech {kind} in {location}").into();
                event["location"] = serde_json::json!({
                    "address": {"addressLocality": city, "addressRegion": country},
                    "name": location,
                });
                if let (true, Some(name)) = (*hackathon, trimmed(&name.get())) {
                    expected.push(Candidate {
                        source: "dev.events".to_owned(),
                        source_key: format!("event-{p}-{i}"),
                        name,
                        start,
                        end,
                        city: Some((*city).to_owned()),
                        location: Some(location),
                        country: Some((*country).to_owned()),
                        link: Some(link),
                    });
                }
            }
            let row = format!("<script type=\"application/ld+json\">\n{event}</script>\n");
            html += &row;
            if (p, i) == (1, 0) {
                sponsored = row;
            }
        }
        if p < pages.len() {
            html += &format!(
                "<button hx-vals='{{\"page\": \"{}\"}}'>Show more</button>",
                p + 1
            );
        }
        let url = match p {
            1 => "https://dev.events/hackathons".to_owned(),
            p => format!("https://dev.events/hackathons?page={p}"),
        };
        site.push((url, html));
    }
    classify(expected.is_empty(), "no in-person hackathon");
    classify(pages.len() > 1, "several pages");

    let site: Vec<(&str, String)> = site.iter().map(|(u, b)| (u.as_str(), b.clone())).collect();
    let found = DevEvents::new(FixtureHttp::new(&site)).fetch();
    TestResult::check(
        found.as_ref().is_ok_and(|found| *found == expected),
        format!("found {found:?}, expected {expected:?}"),
    )
}

/// What the CASSINI page can say above its cities, with the edition it names and the dates it
/// gives that edition.
type Said = (
    &'static str,
    Option<&'static str>,
    Option<(NaiveDate, NaiveDate)>,
);

fn said_above_the_cities() -> Vec<Said> {
    let november = (date(2026, 11, 27), date(2026, 11, 29));
    let april = (date(2027, 4, 23), date(2027, 4, 25));
    vec![
        ("<h2>The CASSINI Hackathon locations</h2>", None, None),
        (
            "<p>Webinars: 1-15 March 2027. Apply by 1 April!</p>",
            None,
            None,
        ),
        (
            "<h2>Past Edition – 12th CASSINI Hackathon</h2>",
            Some("12th"),
            None,
        ),
        (
            "<p>Host the <strong>13th CASSINI Hackathon</strong> in your city</p>",
            Some("13th"),
            None,
        ),
        (
            "<p>The 12th CASSINI Hackathon took place across 10 different locations on 27-29 \
             November 2026. Discover the locations below!</p>",
            Some("12th"),
            Some(november),
        ),
        (
            "<p>The <strong>13th CASSINI Hackathon</strong> takes place on 23 - 25 April&nbsp;2027</p>",
            Some("13th"),
            Some(april),
        ),
    ]
}

/// Whatever the CASSINI page says above its cities, they belong to the edition it names last, with
/// the dates it gives that edition there. When it gives none, the Source fails.
#[ephyra::test(config = props(500), gen = gens::vec(gens::pick_from(said_above_the_cities())).len(0..=6))]
fn cassini_cities_keep_the_edition_and_dates_named_above_them(said: Vec<Said>) -> TestResult {
    let mut page: String = said.iter().map(|(html, _, _)| *html).collect();
    page += "<div class=\"paragraph paragraph--type--hackathon-location \">\
             <div class=\"field--name-field-organiser-page\"><a href=\"https://x.test/bg\">Bulgaria</a>\
             </div><div class=\"field--name-field-description\"><p>Organised by:</p>\
             <p>Sofia, Bulgaria</p></div></div>";
    let expected = said
        .iter()
        .rev()
        .find_map(|(_, edition, dates)| edition.map(|edition| (edition, *dates)))
        .and_then(|(edition, dates)| {
            Some((format!("{edition} CASSINI Hackathon – Sofia"), dates?))
        });
    classify(expected.is_none(), "unclear");

    let found = Cassini::new(FixtureHttp::new(&[(cassini::PAGE_URL, page)])).fetch();
    let read = found.as_ref().ok().map(|found| {
        found
            .iter()
            .map(|c| (c.name.clone(), (c.start, c.end)))
            .collect::<Vec<_>>()
    });
    TestResult::check(
        read == expected.clone().map(|city| vec![city]),
        format!("found {found:?}, expected {expected:?}"),
    )
}

// ---------------------------------------------------------------- 5. matching

/// The Duplicate listing rules don't depend on the order of the two listings.
#[ephyra::test(config = props(1000), gen = (listings::found(), listings::found(), gens::bool()))]
fn compare_is_symmetric(pair: (Found, Found, bool)) -> TestResult {
    let (a, b, same_venue) = pair;
    let b = if same_venue { b.at_venue_of(&a) } else { b };
    let (a, b) = (a.candidate(), b.candidate());
    let (ab, ba) = (compare(&a, &b), compare(&b, &a));
    label(format!("{ab:?}").split('(').next().unwrap_or("").to_owned());
    TestResult::check(ab == ba, format!("{ab:?} one way, {ba:?} the other"))
}

/// Name similarity is symmetric, between 0 and 1, and 1 for a name and itself, with or without
/// the listings' cities.
#[ephyra::test(config = props(1000), gen = (text_up_to(6), text_up_to(6), gens::vec(text_up_to(2)).len(0..=2)))]
fn name_similarity_is_symmetric_and_bounded(input: (Text, Text, Vec<Text>)) -> TestResult {
    let (a, b) = (input.0.get(), input.1.get());
    let cities: Vec<String> = input.2.iter().map(Text::get).collect();
    let cities: Vec<&str> = cities.iter().map(String::as_str).collect();
    for (ab, ba, aa) in [
        (
            name_similarity(&a, &b),
            name_similarity(&b, &a),
            name_similarity(&a, &a),
        ),
        (
            name_similarity_in(&a, &b, &cities),
            name_similarity_in(&b, &a, &cities),
            name_similarity_in(&a, &a, &cities),
        ),
    ] {
        if ab != ba {
            return TestResult::fail(format!("{ab} one way, {ba} the other"));
        }
        if !(0.0..=1.0).contains(&ab) {
            return TestResult::fail(format!("similarity {ab}"));
        }
        if aa != 1.0 {
            return TestResult::fail(format!("a name and itself score {aa}"));
        }
    }
    TestResult::Pass
}

/// Normalising a link's key again (as a link) gives the key back, and the key ignores
/// `utm_*` parameters, the letter case of the scheme, host and path, and trailing slashes.
/// (A query's case does count: query values such as ids are case-sensitive, RFC 3986 6.2.2.1,
/// and `normalise_link` keeps them as written.)
#[ephyra::test(config = props(1000), gen = (links::link(), gens::pick_from(links::UTM.to_vec()), gens::int(0usize..=4)))]
fn normalise_link_is_idempotent_and_ignores_utm_case_and_slashes(
    input: (Link, &'static str, usize),
) -> TestResult {
    let (link, utm, at) = input;
    let key = normalise_link(&link.render());
    classify(key.is_none(), "no key");
    let Some(key) = key else {
        return TestResult::Pass;
    };
    let again = normalise_link(&format!("https://{key}"));
    if again.as_deref() != Some(key.as_str()) {
        return TestResult::fail(format!("{key:?} normalised again is {again:?}"));
    }
    let mut params = link.params.clone();
    params.insert(at.min(params.len()), utm);
    let variants = [
        ("utm", link.render_with(str::to_owned, &params)),
        ("case", link.render_with(flip_ascii, &link.params)),
        (
            "slash",
            Link {
                slashes: link.slashes + 1,
                ..link.clone()
            }
            .render(),
        ),
    ];
    for (what, variant) in variants {
        let other = normalise_link(&variant);
        if other.as_deref() != Some(key.as_str()) {
            return TestResult::fail(format!("{what}: {variant:?} gives {other:?}, not {key:?}"));
        }
    }
    TestResult::Pass
}

/// An Agent for the merge property: answers every unclear pair "different", fails, or answers
/// every one "same".
fn merge_agent(answer: u8) -> FakeAgent {
    match answer {
        0 => FakeAgent::approving(),
        1 => FakeAgent::failing("the Agent is down"),
        _ => {
            let mut agent = FakeAgent::approving();
            for a in listings::NAMES {
                for b in listings::NAMES {
                    agent = agent.with_same_hackathon(a, b, true);
                }
            }
            agent
        }
    }
}

/// Over several Runs on one store, `merge` keeps every listing in exactly one Hackathon: each
/// listing found is stored once, each stored listing's Hackathon is a stored listing that is
/// its own Hackathon, and the Hackathons a Run returns are distinct, one per group of the
/// listings it found that isn't waiting for the Agent, with the rest of those listings counted
/// as Duplicate listings.
#[ephyra::test(config = props(150), gen = (listings::runs(), gens::int(0u8..=2)))]
fn merge_puts_every_listing_in_exactly_one_hackathon(input: (Vec<Vec<Found>>, u8)) -> TestResult {
    let (runs, answer) = input;
    let agent = merge_agent(answer);
    let profile = support::profile(&["Belgium", "France", "Finland"]);
    let mut store = Store::open_in_memory().unwrap();
    for (n, run) in runs.iter().enumerate() {
        let found: Vec<Candidate> = run.iter().map(Found::candidate).collect();
        let today = base_day() + Days::new(n as u64);
        let merged = match merge(&agent, &profile, &mut store, found.clone(), today) {
            Ok(merged) => merged,
            Err(e) => return TestResult::fail(format!("Run {n}: merge failed: {e:#}")),
        };
        classify(merged.duplicates > 0, "duplicates");
        classify(merged.waiting > 0, "waiting");
        if let Err(problem) = check_groups(&store, &found, &merged) {
            return TestResult::fail(format!("Run {n}: {problem}"));
        }
    }
    TestResult::Pass
}

fn check_groups(
    store: &Store,
    found: &[Candidate],
    merged: &hackathon_radar::matching::Merged,
) -> Result<(), String> {
    let listings = store.listings().map_err(|e| format!("{e:#}"))?;
    let mut hackathon_of: HashMap<ListingKey, ListingKey> = HashMap::new();
    for l in &listings {
        if hackathon_of.insert(l.key(), l.hackathon.clone()).is_some() {
            return Err(format!("{:?} stored twice", l.key()));
        }
    }
    for (key, hackathon) in &hackathon_of {
        if hackathon_of.get(hackathon) != Some(hackathon) {
            return Err(format!(
                "{key:?} belongs to {hackathon:?}, which isn't its own Hackathon ({:?})",
                hackathon_of.get(hackathon)
            ));
        }
    }
    let found_keys: HashSet<ListingKey> = found.iter().map(key_of).collect();
    let mut roots: HashMap<&ListingKey, usize> = HashMap::new();
    for key in &found_keys {
        let Some(root) = hackathon_of.get(key) else {
            return Err(format!("{key:?} was found but not stored"));
        };
        *roots.entry(root).or_default() += 1;
    }
    let returned: Vec<ListingKey> = merged.hackathons.iter().map(key_of).collect();
    let distinct: HashSet<&ListingKey> = returned.iter().collect();
    if distinct.len() != returned.len() {
        return Err(format!("a Hackathon returned twice: {returned:?}"));
    }
    let mut in_returned = 0;
    for key in &returned {
        match roots.get(key) {
            Some(n) => in_returned += n,
            None => {
                return Err(format!(
                    "{key:?} returned but no listing found belongs to it"
                ));
            }
        }
    }
    if returned.len() + merged.waiting != roots.len() {
        return Err(format!(
            "{} Hackathons returned and {} waiting, from {} groups",
            returned.len(),
            merged.waiting,
            roots.len()
        ));
    }
    if merged.duplicates != in_returned - returned.len() {
        return Err(format!(
            "{} duplicates counted, {} listings in {} Hackathons",
            merged.duplicates,
            in_returned,
            returned.len()
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------- 6. Eligibility facts

/// The Eligibility facts a Profile gives the Agent: Home's city, student, nationalities, age.
type Facts = (&'static str, Option<bool>, Vec<&'static str>, Option<u32>);

/// Few enough answers that two sets of facts often share some of them.
fn facts() -> BoxGen<Facts> {
    (
        gens::pick_from(vec!["Brussels", "São Paulo"]),
        gens::option(gens::bool()),
        gens::vec(gens::pick_from(vec!["Belgian", "French", "Côte d'Ivoire"])).len(0..=3),
        gens::option(gens::int(17u32..=18)),
    )
        .boxed()
}

fn profile_with(facts: &Facts) -> Profile {
    let (city, student, nationalities, age) = facts;
    let mut profile = profile();
    profile.home.city = (*city).to_owned();
    profile.eligibility.student = *student;
    profile.eligibility.nationalities = nationalities.iter().map(|n| (*n).to_owned()).collect();
    profile.eligibility.age = *age;
    profile
}

/// The same answer in the other letter case, with spaces around it.
fn other_way(answer: &str) -> String {
    format!(" {}\t", flip_ascii(answer))
}

/// The text a judgement keeps of the Eligibility facts changes when an answer does, so a refusal
/// is judged again. It doesn't when the person only writes the same answers another way:
/// nationalities in another order or twice, in another letter case, or with spaces around them.
#[ephyra::test(config = props(500), gen = (facts(), facts(), gens::bool()))]
fn eligibility_facts_change_only_when_an_answer_does(input: (Facts, Facts, bool)) -> TestResult {
    let (before, after, same) = input;
    let after = if same { before.clone() } else { after };
    let set = |facts: &Facts| facts.2.iter().copied().collect::<HashSet<_>>();
    let unchanged =
        (before.0, before.1, set(&before), before.3) == (after.0, after.1, set(&after), after.3);
    classify(unchanged, "the same answers");

    let mut rewritten = profile_with(&after);
    rewritten.home.city = other_way(&rewritten.home.city);
    let nationalities = &mut rewritten.eligibility.nationalities;
    nationalities.extend(nationalities.first().cloned());
    *nationalities = nationalities.iter().rev().map(|n| other_way(n)).collect();

    let (was, now) = (
        eligibility_asked(&profile_with(&before)),
        eligibility_asked(&rewritten),
    );
    TestResult::check(
        (was == now) == unchanged,
        format!("{was} before, {now} after"),
    )
}
