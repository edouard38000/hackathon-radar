//! Hackathons as the exports list them ([`Listed`]), and batches of listings as Runs collect
//! them, for matching.

use std::fmt;

use chrono::{Days, NaiveDate};
use ephyra::prelude::*;
use hackathon_radar::agent::{ApplicationStatus, Judgement, TravelFunded};
use hackathon_radar::candidate::Candidate;
use hackathon_radar::report::Listed;
use hackathon_radar::travel::{Trip, TripKind};

use super::text::{Text, nonempty_text, text_up_to};

/// The day every generated date counts from.
pub fn base_day() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 11, 1).unwrap()
}

fn day(offset: u64) -> NaiveDate {
    base_day() + Days::new(offset)
}

// ---------------------------------------------------------------- one Listed

/// The parts of a [`Listed`] that the exports write as text from the web.
#[derive(Clone, PartialEq)]
pub struct Listing {
    pub name: Text,
    pub city: Option<Text>,
    pub country: Option<Text>,
    pub link: Option<Text>,
    pub eligibility: Option<Text>,
    pub travel: (u8, Option<Text>),
    pub sources: Vec<Text>,
    pub not_fitting: Option<Text>,
    pub fare: Option<Text>,
    pub trip_label: Option<Text>,
    /// The start's offset from [`base_day`], its length in days, the deadline's offset.
    pub days: (u64, u64, Option<u64>),
    pub devpost: bool,
    pub status: usize,
}

type Head = (
    Text,
    Option<Text>,
    Option<Text>,
    Option<Text>,
    Option<Text>,
    (u8, Option<Text>),
    Vec<Text>,
);
type Tail = (
    Option<Text>,
    Option<Text>,
    Option<Text>,
    (u64, u64, Option<u64>),
    bool,
    usize,
);

pub fn listing() -> BoxGen<Listing> {
    let opt = || gens::option(text_up_to(5));
    let head = (
        nonempty_text(6),
        opt(),
        opt(),
        opt(),
        opt(),
        (gens::int(0u8..=2), opt()),
        gens::vec(nonempty_text(3)).len(0..=3),
    );
    let tail = (
        opt(),
        opt(),
        opt(),
        (
            gens::int(0u64..=60),
            gens::int(0u64..=3),
            gens::option(gens::int(0u64..=60)),
        ),
        gens::bool(),
        gens::int(0usize..=5),
    );
    (head, tail)
        .iso(
            |((name, city, country, link, eligibility, travel, sources), tail): (Head, Tail)| {
                let (not_fitting, fare, trip_label, days, devpost, status) = tail;
                Listing {
                    name,
                    city,
                    country,
                    link,
                    eligibility,
                    travel,
                    sources,
                    not_fitting,
                    fare,
                    trip_label,
                    days,
                    devpost,
                    status,
                }
            },
            |l: &Listing| {
                (
                    (
                        l.name.clone(),
                        l.city.clone(),
                        l.country.clone(),
                        l.link.clone(),
                        l.eligibility.clone(),
                        l.travel.clone(),
                        l.sources.clone(),
                    ),
                    (
                        l.not_fitting.clone(),
                        l.fare.clone(),
                        l.trip_label.clone(),
                        l.days,
                        l.devpost,
                        l.status,
                    ),
                )
            },
        )
        .boxed()
}

impl fmt::Debug for Listing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Listing")
            .field("name", &self.name)
            .field("city", &self.city)
            .field("country", &self.country)
            .field("link", &self.link)
            .field("eligibility", &self.eligibility)
            .field("travel", &self.travel)
            .field("sources", &self.sources)
            .field("not_fitting", &self.not_fitting)
            .field("fare", &self.fare)
            .field("trip_label", &self.trip_label)
            .field("days", &self.days)
            .field("devpost", &self.devpost)
            .field("status", &self.status)
            .finish()
    }
}

fn text(t: &Option<Text>) -> Option<String> {
    t.as_ref().map(Text::get)
}

impl Listing {
    pub fn travel_funded(&self) -> TravelFunded {
        [
            TravelFunded::None,
            TravelFunded::Partial,
            TravelFunded::Full,
        ][usize::from(self.travel.0)]
    }

    /// The Listed, as `report::collect` would give it, with `key` as its listing key.
    pub fn listed(&self, key: usize) -> Listed {
        let (start, length, deadline) = self.days;
        let start = day(start);
        let status = ApplicationStatus::ALL[self.status % ApplicationStatus::ALL.len()];
        Listed {
            hackathon: Candidate {
                source: if self.devpost {
                    "devpost".into()
                } else {
                    "hackathon.be".into()
                },
                source_key: key.to_string(),
                name: self.name.get(),
                start,
                end: start + Days::new(length),
                city: text(&self.city),
                location: None,
                country: text(&self.country),
                link: text(&self.link),
            },
            judgement: Judgement {
                is_hackathon: true,
                eligible: true,
                eligibility_restriction: text(&self.eligibility),
                travel_funded: self.travel_funded(),
                travel_detail: text(&self.travel.1),
                deadline: deadline.map(day),
                status,
                reason: "Teams build software over a weekend.".into(),
                theme: None,
            },
            judged_on: base_day(),
            first_seen: Some(base_day()),
            last_seen: Some(base_day()),
            sources: self.sources.iter().map(Text::get).collect(),
            trip: self.trip_label.as_ref().map(|label| Trip {
                kind: TripKind::Train,
                train_minutes: None,
                airport: None,
                label: label.get(),
            }),
            fare_check: None,
            fare: text(&self.fare),
            status,
            not_fitting: text(&self.not_fitting),
        }
    }
}

// ---------------------------------------------------------------- batches for matching

const SOURCES: &[&str] = &["hackathon.be", "luma", "mlh", "devpost"];
const KEYS: &[&str] = &["1", "2", "3", "4"];
/// Names that are the same Hackathon, nearly, or not at all, by the Duplicate listing rules.
pub const NAMES: &[&str] = &[
    "AI Hackathon",
    "Since AI Hackathon 2026",
    "Since AI 2026",
    "Hack Brussels",
    "Climate Jam",
    // Unclear pairs: alike enough (0.5 to 0.8) for the Agent to decide.
    "Green Code",
    "Green Coding",
    "Open Data Week",
    "Open Source Week",
];
const CITIES: &[Option<&str>] = &[None, Some("Brussels"), Some("Bruxelles"), Some("Paris")];
const COUNTRIES: &[Option<&str>] = &[None, Some("Belgium"), Some("France"), Some("Finland")];
const LINKS: &[Option<&str>] = &[
    None,
    Some("https://lu.ma/bbh"),
    Some("https://luma.com/BBH?utm_source=x"),
    Some("https://example.org/hack"),
    Some("https://example.org/hack/"),
    Some("https://sinceai2026.devpost.com/"),
    Some("https://example.org/other"),
];

/// A listing as a Source gives it.
#[derive(Clone, PartialEq)]
pub struct Found {
    pub source: &'static str,
    pub key: &'static str,
    pub name: &'static str,
    /// The start's offset in days from [`base_day`], and the length in days.
    pub days: (u64, u64),
    pub city: Option<&'static str>,
    pub country: Option<&'static str>,
    pub link: Option<&'static str>,
}

type FoundParts = (
    &'static str,
    &'static str,
    &'static str,
    (u64, u64),
    Option<&'static str>,
    Option<&'static str>,
    Option<&'static str>,
);

pub fn found() -> BoxGen<Found> {
    (
        gens::pick_from(SOURCES.to_vec()),
        gens::pick_from(KEYS.to_vec()),
        gens::pick_from(NAMES.to_vec()),
        (gens::int(20u64..=21), gens::int(0u64..=2)),
        gens::pick_from(CITIES.to_vec()),
        gens::pick_from(COUNTRIES.to_vec()),
        gens::pick_from(LINKS.to_vec()),
    )
        .iso(
            |(source, key, name, days, city, country, link): FoundParts| Found {
                source,
                key,
                name,
                days,
                city,
                country,
                link,
            },
            |f: &Found| (f.source, f.key, f.name, f.days, f.city, f.country, f.link),
        )
        .boxed()
}

impl fmt::Debug for Found {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}/{} {:?} +{}d..{}d {:?} {:?} {:?}",
            self.source,
            self.key,
            self.name,
            self.days.0,
            self.days.1,
            self.city,
            self.country,
            self.link
        )
    }
}

impl Found {
    pub fn candidate(&self) -> Candidate {
        let start = day(self.days.0);
        Candidate {
            source: self.source.into(),
            source_key: self.key.into(),
            name: self.name.into(),
            start,
            end: start + Days::new(self.days.1),
            city: self.city.map(Into::into),
            location: None,
            country: self.country.map(Into::into),
            link: self.link.map(Into::into),
        }
    }
}

impl Found {
    /// The listing moved to `other`'s start day and city, so the name rules decide.
    pub fn at_venue_of(&self, other: &Found) -> Found {
        Found {
            days: (other.days.0, self.days.1),
            city: other.city,
            ..self.clone()
        }
    }
}

/// Runs of listings: each inner list is what one Run collected.
pub fn runs() -> BoxGen<Vec<Vec<Found>>> {
    gens::vec(gens::vec(found()).len(0..=6)).len(1..=3).boxed()
}

/// A plain Listed for `hackathon`, with its flight Trip and the Fare slot `fare`.
pub fn listing_for_fare(hackathon: &Candidate, trip: Trip, fare: &str) -> Listed {
    Listed {
        hackathon: hackathon.clone(),
        judgement: Judgement {
            is_hackathon: true,
            eligible: true,
            eligibility_restriction: None,
            travel_funded: TravelFunded::None,
            travel_detail: None,
            deadline: None,
            status: ApplicationStatus::Unknown,
            reason: "Teams build software over a weekend.".into(),
            theme: None,
        },
        judged_on: base_day(),
        first_seen: Some(base_day()),
        last_seen: Some(base_day()),
        sources: vec!["hackathon.be".into()],
        trip: Some(trip),
        fare_check: None,
        fare: Some(fare.to_owned()),
        status: ApplicationStatus::Unknown,
        not_fitting: None,
    }
}
