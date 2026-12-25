//! Seam 1: what a Run says while it goes on. A Run takes minutes, most of them
//! waiting for the Agent, so each Source it reads and each question it asks the
//! Agent gets a line; without them a first Run looks frozen.

mod support;

use hackathon_radar::candidate::Candidate;
use hackathon_radar::sources::Source;
use hackathon_radar::sources::calendar::IcsCalendar;
use hackathon_radar::sources::luma::{self, LumaCalendar};
use support::*;

const OWN_CALENDAR: &str = "https://calendar.example.org/ical/private-4f2a/basic.ics";

fn listing(source: &str, name: &str, city: &str, country: &str) -> Candidate {
    Candidate {
        source: source.into(),
        source_key: name.into(),
        name: name.into(),
        start: date(2027, 3, 12),
        end: date(2027, 3, 13),
        city: Some(city.into()),
        location: None,
        country: Some(country.into()),
        link: Some(format!("https://example.org/{}", name.replace(' ', "-"))),
    }
}

fn source(name: &str, result: Result<Vec<Candidate>, &str>) -> Box<dyn Source> {
    Box::new(FakeSource {
        name: name.into(),
        result: result.map_err(str::to_owned),
    })
}

#[test]
fn a_first_run_says_each_source_it_reads_and_each_question_to_the_agent() {
    let mut harness = Harness::new(travel_profile(
        &["Belgium", "Germany"],
        "[travel]\nflight_budget = 200\n",
    ));
    harness.agent = FakeAgent::approving()
        .with_estimate("Munich", Some(6.4), Some("MUC"))
        .with_fare_estimate("MUC", Some(120), Some("BRU"));
    let sources = [
        // Not Devpost: its listings don't say the event days, so no flight is priced.
        source(
            "dev.events",
            Ok(vec![
                listing("dev.events", "Brussels Hack", "Brussels", "Belgium"),
                listing("dev.events", "Munich Jam", "Munich", "Germany"),
            ]),
        ),
        source("mlh", Err("fetching https://mlh.example/: host not found")),
        source("hackathon.be", Ok(vec![])),
    ];

    harness.run(&sources, date(2027, 2, 1), DRY_RUN);

    assert_eq!(
        *harness.progress.borrow(),
        [
            "Reading 3 Sources.",
            "  1 of 3: dev.events, 2 listings",
            "  2 of 3: mlh could not be read; the Run goes on without it",
            "  3 of 3: hackathon.be answered, but has no listings",
            "Asking the Agent to judge 2 listings (request 1 of at most 3). This can take several minutes.",
            "Asking the Agent how to get to each new city. This can take several minutes.",
            "Asking the Agent what the flights cost. This can take several minutes.",
        ]
    );
}

#[test]
fn a_calendar_with_only_past_listings_gets_one_line_that_says_which_one() {
    let http = FixtureHttp::new(&[
        (luma::EUROPE_CALENDARS[0], fixture("luma/tech-europe.ics")),
        (
            luma::EUROPE_CALENDARS[1],
            fixture("luma/european-defense-tech-hub.ics"),
        ),
        (OWN_CALENDAR, fixture("ics/community.ics")),
    ]);
    let http = std::rc::Rc::new(http);
    let sources: [Box<dyn Source>; 3] = [
        Box::new(LumaCalendar::new(http.clone(), luma::EUROPE_CALENDARS[0])),
        Box::new(LumaCalendar::new(http.clone(), luma::EUROPE_CALENDARS[1])),
        Box::new(IcsCalendar::new(http, OWN_CALENDAR)),
    ];
    let mut harness = Harness::new(profile(&["Finland"]));

    // The last listing of the first and third calendars was on 3 Dec 2026; the
    // second still has a Hackathon in March.
    harness.run(&sources, date(2026, 12, 20), DRY_RUN);

    // The person's own calendar goes by its host: the rest of its address can be private.
    assert_eq!(
        *harness.progress.borrow(),
        [
            "Reading 3 Sources.",
            "  1 of 3: luma calendar cal-qyEpCltsspbMoJR answered, but has only past listings",
            "  2 of 3: luma calendar cal-QCQbg4FodJDriFO, 2 listings",
            "  3 of 3: your calendar on calendar.example.org answered, but has only past listings",
        ]
    );
}

#[test]
fn each_judging_request_says_which_one_it_is() {
    let mut harness = Harness::new(profile(&["Belgium"]));
    harness.profile.agent.judging_requests_per_run = 2;
    let many = (1..=21)
        .map(|n| {
            // A day each, so no two of them could be the same Hackathon.
            let day = date(2027, 3, n);
            Candidate {
                start: day,
                end: day,
                ..listing("devpost", &format!("Hack {n}"), "Brussels", "Belgium")
            }
        })
        .collect();

    harness.run(&[source("devpost", Ok(many))], date(2027, 2, 1), DRY_RUN);

    assert_eq!(
        harness.progress.borrow()[1..],
        [
            "  1 of 1: devpost, 21 listings",
            "Asking the Agent to judge 20 listings (request 1 of at most 2). This can take several minutes.",
            "Asking the Agent to judge 1 listing (request 2 of at most 2). This can take several minutes.",
        ]
    );
}

#[test]
fn a_later_run_says_when_it_compares_listings_and_rechecks_hackathons() {
    let mut harness = Harness::new(profile(&["Belgium"]));
    let camp = listing("hackathon.be", "Hacking Health Camp", "Brussels", "Belgium");
    // The same days and city, and names only somewhat alike: the rules can't tell.
    let weekend = listing("devpost", "Hacking Health Weekend", "Brussels", "Belgium");
    harness.agent = FakeAgent::approving().with_same_hackathon(
        "Hacking Health Camp",
        "Hacking Health Weekend",
        true,
    );
    harness.run(
        &[source("hackathon.be", Ok(vec![camp.clone()]))],
        date(2027, 2, 1),
        LIVE_RUN,
    );
    harness.progress.borrow_mut().clear();

    harness.run(
        &[
            source("hackathon.be", Ok(vec![camp])),
            source("devpost", Ok(vec![weekend])),
        ],
        date(2027, 3, 1),
        LIVE_RUN,
    );

    assert_eq!(
        *harness.progress.borrow(),
        [
            "Reading 2 Sources.",
            "  1 of 2: hackathon.be, 1 listing",
            "  2 of 2: devpost, 1 listing",
            "Asking the Agent whether 1 pair of listings is the same Hackathon. This can take several minutes.",
            "Asking the Agent to recheck 1 known Hackathon. This can take several minutes.",
        ]
    );
}
