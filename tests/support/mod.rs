//! The whole-Run harness: fakes for everything a Run touches, so tests drive a
//! real Run without the network. Later tickets add their fakes here.

#![allow(dead_code)] // Each test binary uses a different subset.

use std::cell::RefCell;
use std::path::Path;

use chrono::NaiveDate;
use tempfile::TempDir;

use hackathon_radar::agent::fares::FARES_SCHEMA;
use hackathon_radar::agent::travel::TRAVEL_SCHEMA;
use hackathon_radar::agent::{
    Agent, ApplicationStatus, JudgeRequest, Judgement, RECHECK_NOTE, ThemeFit, TravelFunded,
};
use hackathon_radar::alert::{Alert, AlertChannel};
use hackathon_radar::candidate::Candidate;
use hackathon_radar::clock::Clock;
use hackathon_radar::fares::{FareLookup, FareQuery, FoundFare};
use hackathon_radar::http::{HttpGet, HttpPost, PostRequest};
use hackathon_radar::matching::question;
use hackathon_radar::profile::{Eligibility, Profile};
use hackathon_radar::run::{self, RunDeps, RunOptions, RunOutcome};
use hackathon_radar::secrets::{Keychain, Secrets, Unavailable};
use hackathon_radar::sources::Source;
use hackathon_radar::sources::hackathon_be::{self, HackathonBe};
use hackathon_radar::store::Store;

pub fn date(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).unwrap()
}

pub fn fixture(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("reading {}: {e}", path.display()))
}

pub struct FixedClock(pub NaiveDate);

impl Clock for FixedClock {
    fn today(&self) -> NaiveDate {
        self.0
    }
}

/// Serves saved pages by URL and records every request. An unknown URL is an
/// error, so a test can't reach the network by accident.
pub struct FixtureHttp {
    pages: Vec<(String, String)>,
    pub requested: RefCell<Vec<String>>,
}

impl FixtureHttp {
    pub fn new(pages: &[(&str, String)]) -> Self {
        Self {
            pages: pages
                .iter()
                .map(|(url, body)| (url.to_string(), body.clone()))
                .collect(),
            requested: RefCell::new(Vec::new()),
        }
    }
}

impl HttpGet for FixtureHttp {
    fn get_text(&self, url: &str) -> anyhow::Result<String> {
        self.requested.borrow_mut().push(url.to_owned());
        self.pages
            .iter()
            .find(|(u, _)| u == url)
            .map(|(_, body)| body.clone())
            .ok_or_else(|| anyhow::anyhow!("no fixture for {url}"))
    }
}

/// The real hackathon.be Source, reading its saved calendar.
pub fn hackathon_be_from_fixture() -> Box<dyn Source> {
    let http = FixtureHttp::new(&[(
        hackathon_be::CALENDAR_URL,
        fixture("hackathon-be/calendar.ics"),
    )]);
    Box::new(HackathonBe::new(http))
}

/// A Source that returns canned Candidates, or fails.
pub struct FakeSource {
    pub name: String,
    pub result: Result<Vec<Candidate>, String>,
}

impl Source for FakeSource {
    fn name(&self) -> &str {
        &self.name
    }

    fn fetch(&self) -> anyhow::Result<Vec<Candidate>> {
        self.result.clone().map_err(anyhow::Error::msg)
    }
}

/// Records each Alert instead of sending it, or fails like an unreachable channel
/// while `fail_with` is set. With `print_only`, it behaves like the print
/// fallback: Alerts are recorded but reach no one.
#[derive(Default)]
pub struct RecordingChannel {
    pub sent: Vec<Alert>,
    pub fail_with: Option<String>,
    pub print_only: bool,
}

impl AlertChannel for RecordingChannel {
    fn send(&mut self, alert: &Alert) -> anyhow::Result<()> {
        if let Some(error) = &self.fail_with {
            anyhow::bail!("{error}");
        }
        self.sent.push(alert.clone());
        Ok(())
    }

    fn reaches_the_person(&self) -> bool {
        !self.print_only
    }
}

/// Records each POST and answers with `reply`, so an Alert channel's request
/// can be checked without the network.
pub struct RecordingPost {
    pub requests: RefCell<Vec<PostRequest>>,
    pub reply: Result<(), String>,
}

impl RecordingPost {
    pub fn ok() -> Self {
        Self {
            requests: RefCell::new(Vec::new()),
            reply: Ok(()),
        }
    }
}

impl HttpPost for RecordingPost {
    fn post(&self, request: &PostRequest) -> anyhow::Result<()> {
        self.requests.borrow_mut().push(request.clone());
        self.reply.clone().map_err(anyhow::Error::msg)
    }
}

/// A request written the way the recorded fixtures are: the method and URL,
/// one header per line, a blank line, then the body.
pub fn render_request(request: &PostRequest) -> String {
    let mut text = format!("POST {}\n", request.url);
    for (name, value) in &request.headers {
        text.push_str(&format!("{name}: {value}\n"));
    }
    text.push('\n');
    text.push_str(&request.body);
    text
}

/// What the fake Agent does when asked.
pub enum FakeAnswer {
    /// Judges each Candidate with the verdict set for its name, or the default.
    Judge,
    /// Fails, as an Agent that errors, times out or runs out of steps does.
    Fail(String),
    /// Answers this text as it is, matching the schema or not.
    Raw(String),
}

/// An Agent that answers canned judgements and records what it was asked.
pub struct FakeAgent {
    pub answer: FakeAnswer,
    /// From the nth judging request on (counting from 1), answer this instead
    /// of `answer`, as an Agent that fails partway through a Run does.
    pub from_request: Option<(usize, FakeAnswer)>,
    /// Verdicts by Candidate name; any other Candidate gets `default`.
    pub verdicts: Vec<(String, Judgement)>,
    pub default: Judgement,
    /// Candidate names the answer leaves out.
    pub leave_out: Vec<String>,
    /// The names of the Candidates sent, one list per request.
    pub asked: RefCell<Vec<Vec<String>>>,
    /// The Eligibility facts sent with each request.
    pub eligibility: RefCell<Vec<Eligibility>>,
    /// How each Candidate relates to the Themes, by name, when a request asks
    /// about Themes; any other Candidate is open-themed.
    pub theme_fits: Vec<(String, ThemeFit)>,
    /// Raw `theme_fit` and `theme` fields by Candidate name, given instead of
    /// `theme_fits` when a request asks about Themes.
    pub sloppy_themes: Vec<(String, String, Option<String>)>,
    /// The Themes each judging or recheck request asked about, empty when it
    /// asked about none.
    pub themes_asked: RefCell<Vec<Vec<String>>>,
    /// Travel estimates by destination city: train hours and airport, `None`
    /// for no practical train or flight. Cities not listed are left out of the
    /// answer, so they get no Trip yet.
    pub estimates: Vec<(String, Option<f64>, Option<String>)>,
    /// When set, travel requests are answered with this text as it is.
    pub travel_raw: Option<String>,
    /// The destination cities sent, one list per travel request. Travel
    /// requests are not counted in `asked`.
    pub travel_asked: RefCell<Vec<Vec<String>>>,
    /// Answers about pairs of listings, by their names: whether they are the
    /// same Hackathon. Pairs not listed are answered "different".
    pub same_hackathon: Vec<(String, String, bool)>,
    /// The names of the listing pairs asked about, one list per question.
    pub pairs_asked: RefCell<Vec<Vec<(String, String)>>>,
    /// The names of the known Hackathons sent for a recheck, one list per
    /// request. Rechecks are answered like judging (from `verdicts`) but not
    /// counted in `asked`.
    pub rechecked: RefCell<Vec<Vec<String>>>,
    /// When set, rechecks fail with this error while judging still works.
    pub recheck_fails_with: Option<String>,
    /// Fare estimates by destination airport: the price, `None` for no price
    /// found, and the Home airport. Airports not listed are left out of the
    /// answer, so they get no Fare yet.
    pub fare_estimates: Vec<(String, Option<u32>, Option<String>)>,
    /// When set, Fare requests are answered with this text as it is.
    pub fare_raw: Option<String>,
    /// The destination airports sent, one list per Fare request. Fare
    /// requests are not counted in `asked`.
    pub fares_asked: RefCell<Vec<Vec<String>>>,
}

impl FakeAgent {
    /// Judges every Candidate a Hackathon the person is eligible for, not Travel-funded.
    pub fn approving() -> Self {
        Self {
            answer: FakeAnswer::Judge,
            from_request: None,
            verdicts: Vec::new(),
            default: hackathon(),
            leave_out: Vec::new(),
            asked: RefCell::new(Vec::new()),
            eligibility: RefCell::new(Vec::new()),
            theme_fits: Vec::new(),
            sloppy_themes: Vec::new(),
            themes_asked: RefCell::new(Vec::new()),
            estimates: Vec::new(),
            travel_raw: None,
            travel_asked: RefCell::new(Vec::new()),
            same_hackathon: Vec::new(),
            pairs_asked: RefCell::new(Vec::new()),
            rechecked: RefCell::new(Vec::new()),
            recheck_fails_with: None,
            fare_estimates: Vec::new(),
            fare_raw: None,
            fares_asked: RefCell::new(Vec::new()),
        }
    }

    /// Replaces the verdict for `name`, as when its page changes between Runs.
    pub fn set_verdict(&mut self, name: &str, judgement: Judgement) {
        self.verdicts.retain(|(n, _)| n != name);
        self.verdicts.push((name.to_owned(), judgement));
    }

    /// Answers that `name` relates to the Themes this way, when asked.
    pub fn with_theme_fit(mut self, name: &str, fit: ThemeFit) -> Self {
        self.set_theme_fit(name, fit);
        self
    }

    /// Replaces how `name` relates to the Themes, as when its page changes between Runs.
    pub fn set_theme_fit(&mut self, name: &str, fit: ThemeFit) {
        self.theme_fits.retain(|(n, _)| n != name);
        self.theme_fits.push((name.to_owned(), fit));
    }

    /// Answers the Theme question about `name` with these raw fields, which
    /// may be inconsistent, as a sloppy Agent's are.
    pub fn with_sloppy_theme(mut self, name: &str, theme_fit: &str, theme: Option<&str>) -> Self {
        self.sloppy_themes.push((
            name.to_owned(),
            theme_fit.to_owned(),
            theme.map(str::to_owned),
        ));
        self
    }

    pub fn recheck_requests(&self) -> usize {
        self.rechecked.borrow().len()
    }

    /// Estimates the Fare to `airport` at `price`, leaving from `from`.
    pub fn with_fare_estimate(
        mut self,
        airport: &str,
        price: Option<u32>,
        from: Option<&str>,
    ) -> Self {
        self.fare_estimates
            .push((airport.to_owned(), price, from.map(str::to_owned)));
        self
    }

    /// Answers a Fare request from `fare_estimates`, reading the Trips from
    /// the prompt as a real Agent would.
    fn estimate_fares(&self, request: &JudgeRequest<'_>) -> anyhow::Result<String> {
        let (_, listed) = request
            .prompt
            .rsplit_once("## Trips")
            .expect("a Fare prompt lists its Trips last");
        let trips: Vec<serde_json::Value> = serde_json::from_str(listed.trim()).unwrap();
        let airports: Vec<String> = trips
            .iter()
            .map(|t| t["to"].as_str().unwrap().to_owned())
            .collect();
        self.fares_asked.borrow_mut().push(airports);
        if let FakeAnswer::Fail(error) = &self.answer {
            anyhow::bail!("{error}");
        }
        if let Some(raw) = &self.fare_raw {
            return Ok(raw.clone());
        }
        let fares: Vec<serde_json::Value> = trips
            .iter()
            .filter_map(|t| {
                let (_, price, from) = self
                    .fare_estimates
                    .iter()
                    .find(|(airport, _, _)| airport == t["to"].as_str().unwrap())?;
                Some(serde_json::json!({ "id": t["id"], "price": price, "home_airport": from }))
            })
            .collect();
        Ok(serde_json::json!({ "fares": fares }).to_string())
    }

    pub fn fare_requests(&self) -> usize {
        self.fares_asked.borrow().len()
    }

    /// Answers that these two listings are, or aren't, the same Hackathon.
    pub fn with_same_hackathon(mut self, a: &str, b: &str, same: bool) -> Self {
        self.same_hackathon.push((a.to_owned(), b.to_owned(), same));
        self
    }

    /// Answers whether a pair of listings is the same Hackathon.
    fn answer_pairs(&self, request: &JudgeRequest<'_>) -> anyhow::Result<String> {
        let names: Vec<(String, String)> = request
            .candidates
            .chunks(2)
            .map(|pair| {
                (
                    pair[0].candidate.name.clone(),
                    pair[1].candidate.name.clone(),
                )
            })
            .collect();
        self.pairs_asked.borrow_mut().push(names.clone());
        if let FakeAnswer::Fail(error) = &self.answer {
            anyhow::bail!("{error}");
        }
        let pairs: Vec<serde_json::Value> = names
            .iter()
            .enumerate()
            .map(|(n, (a, b))| {
                let same = self
                    .same_hackathon
                    .iter()
                    .find(|(x, y, _)| (x == a && y == b) || (x == b && y == a))
                    .is_some_and(|(_, _, same)| *same);
                serde_json::json!({
                    "id": (n + 1).to_string(),
                    "same": same,
                    "reason": if same { "Both link to the same event page." } else { "Different organisers." },
                })
            })
            .collect();
        Ok(serde_json::json!({ "pairs": pairs }).to_string())
    }

    pub fn failing(error: &str) -> Self {
        Self {
            answer: FakeAnswer::Fail(error.to_owned()),
            ..Self::approving()
        }
    }

    pub fn answering(raw: &str) -> Self {
        Self {
            answer: FakeAnswer::Raw(raw.to_owned()),
            ..Self::approving()
        }
    }

    pub fn with_verdict(mut self, name: &str, judgement: Judgement) -> Self {
        self.verdicts.push((name.to_owned(), judgement));
        self
    }

    pub fn requests(&self) -> usize {
        self.asked.borrow().len()
    }

    /// Estimates `city` at `train_hours` by train, flying to `airport`.
    pub fn with_estimate(
        mut self,
        city: &str,
        train_hours: Option<f64>,
        airport: Option<&str>,
    ) -> Self {
        self.estimates
            .push((city.to_owned(), train_hours, airport.map(str::to_owned)));
        self
    }

    /// Answers a travel request from `estimates`, reading the Destinations
    /// from the prompt as a real Agent would.
    fn estimate(&self, request: &JudgeRequest<'_>) -> anyhow::Result<String> {
        let (_, listed) = request
            .prompt
            .rsplit_once("## Destinations")
            .expect("a travel prompt lists its Destinations last");
        let destinations: Vec<serde_json::Value> = serde_json::from_str(listed.trim()).unwrap();
        let cities: Vec<String> = destinations
            .iter()
            .map(|d| d["city"].as_str().unwrap().to_owned())
            .collect();
        self.travel_asked.borrow_mut().push(cities);
        if let FakeAnswer::Fail(error) = &self.answer {
            anyhow::bail!("{error}");
        }
        if let Some(raw) = &self.travel_raw {
            return Ok(raw.clone());
        }
        let travel: Vec<serde_json::Value> = destinations
            .iter()
            .filter_map(|d| {
                let (_, train_hours, airport) = self
                    .estimates
                    .iter()
                    .find(|(city, _, _)| city == d["city"].as_str().unwrap())?;
                Some(serde_json::json!({
                    "id": d["id"],
                    "train_hours": train_hours,
                    "airport": airport,
                }))
            })
            .collect();
        Ok(serde_json::json!({ "travel": travel }).to_string())
    }

    pub fn travel_requests(&self) -> usize {
        self.travel_asked.borrow().len()
    }
}

impl Agent for FakeAgent {
    fn name(&self) -> &str {
        "fake"
    }

    fn judge(&self, request: &JudgeRequest<'_>) -> anyhow::Result<String> {
        if request.schema == TRAVEL_SCHEMA {
            return self.estimate(request);
        }
        if request.schema == FARES_SCHEMA {
            return self.estimate_fares(request);
        }
        if request.schema == question::SCHEMA {
            return self.answer_pairs(request);
        }
        let names = request
            .candidates
            .iter()
            .map(|c| c.candidate.name.clone())
            .collect();
        if request.prompt.contains(RECHECK_NOTE) {
            self.rechecked.borrow_mut().push(names);
            if let Some(error) = &self.recheck_fails_with {
                anyhow::bail!("{error}");
            }
        } else {
            self.asked.borrow_mut().push(names);
        }
        self.eligibility
            .borrow_mut()
            .push(request.eligibility.clone());
        self.themes_asked.borrow_mut().push(request.themes.to_vec());
        let answer = match &self.from_request {
            Some((nth, answer))
                if !request.prompt.contains(RECHECK_NOTE) && self.requests() >= *nth =>
            {
                answer
            }
            _ => &self.answer,
        };
        match answer {
            FakeAnswer::Fail(error) => anyhow::bail!("{error}"),
            FakeAnswer::Raw(text) => Ok(text.clone()),
            FakeAnswer::Judge => {
                let judgements: Vec<serde_json::Value> = request
                    .candidates
                    .iter()
                    .filter(|sent| !self.leave_out.contains(&sent.candidate.name))
                    .map(|sent| {
                        let j = self
                            .verdicts
                            .iter()
                            .find(|(name, _)| *name == sent.candidate.name)
                            .map_or(&self.default, |(_, j)| j);
                        let mut answer = serde_json::json!({
                            "id": sent.id,
                            "is_hackathon": j.is_hackathon,
                            "eligible": j.eligible,
                            "eligibility_restriction": j.eligibility_restriction,
                            "travel_funded": j.travel_funded,
                            "travel_detail": j.travel_detail,
                            "application_deadline": j.deadline.map(|d| d.to_string()),
                            "application_status": j.status,
                            "reason": j.reason,
                        });
                        // Only a request that asks about Themes gets an answer about them.
                        if !request.themes.is_empty() {
                            let fit = self
                                .theme_fits
                                .iter()
                                .find(|(name, _)| *name == sent.candidate.name)
                                .map_or(&ThemeFit::OpenThemed, |(_, fit)| fit);
                            let (theme_fit, theme) = match fit {
                                ThemeFit::OnTheme(theme) => ("on_theme", Some(theme.as_str())),
                                ThemeFit::OpenThemed => ("open_themed", None),
                                ThemeFit::OffTheme => ("off_theme", None),
                            };
                            answer["theme_fit"] = theme_fit.into();
                            answer["theme"] = theme.into();
                            if let Some((_, fit, theme)) = self
                                .sloppy_themes
                                .iter()
                                .find(|(name, _, _)| *name == sent.candidate.name)
                            {
                                answer["theme_fit"] = fit.as_str().into();
                                answer["theme"] = theme.clone().into();
                            }
                        }
                        answer
                    })
                    .collect();
                Ok(serde_json::json!({ "judgements": judgements }).to_string())
            }
        }
    }
}

/// Looks up Fares from canned prices by destination airport, as SerpApi
/// would, and records each query. An airport not listed has no flight.
#[derive(Default)]
pub struct FakeFares {
    /// The price to each airport and the Home airport it leaves from.
    pub fares: Vec<(String, u32, String)>,
    /// When set, every lookup fails with this error.
    pub fail_with: Option<String>,
    pub asked: RefCell<Vec<FareQuery>>,
}

impl FakeFares {
    pub fn with(mut self, airport: &str, price: u32, from: &str) -> Self {
        self.fares
            .push((airport.to_owned(), price, from.to_owned()));
        self
    }

    pub fn lookups(&self) -> usize {
        self.asked.borrow().len()
    }

    /// The destination airports looked up, in order.
    pub fn airports(&self) -> Vec<String> {
        self.asked.borrow().iter().map(|q| q.to.clone()).collect()
    }
}

impl FareLookup for FakeFares {
    fn lookup(&self, query: &FareQuery) -> anyhow::Result<Option<FoundFare>> {
        self.asked.borrow_mut().push(query.clone());
        if let Some(error) = &self.fail_with {
            anyhow::bail!("{error}");
        }
        Ok(self
            .fares
            .iter()
            .find(|(airport, _, _)| *airport == query.to)
            .map(|(_, price, from)| FoundFare {
                price: *price,
                from_airport: Some(from.clone()),
            }))
    }
}

/// A Hackathon the person is eligible for, not Travel-funded.
pub fn hackathon() -> Judgement {
    Judgement {
        is_hackathon: true,
        eligible: true,
        eligibility_restriction: None,
        travel_funded: TravelFunded::None,
        travel_detail: None,
        deadline: None,
        status: ApplicationStatus::Unknown,
        reason: "Teams build software over a weekend.".into(),
        theme: None,
    }
}

/// A Hackathon the person is eligible for, open for applications until `deadline`.
pub fn open_until(deadline: NaiveDate) -> Judgement {
    Judgement {
        deadline: Some(deadline),
        status: ApplicationStatus::Open,
        ..hackathon()
    }
}

pub fn not_a_hackathon() -> Judgement {
    Judgement {
        is_hackathon: false,
        reason: "A pitch competition; nothing is built.".into(),
        ..hackathon()
    }
}

pub fn ineligible(restriction: &str) -> Judgement {
    Judgement {
        eligible: false,
        eligibility_restriction: Some(restriction.into()),
        reason: "Only open to others.".into(),
        ..hackathon()
    }
}

pub fn travel_funded(how: TravelFunded, detail: &str) -> Judgement {
    Judgement {
        travel_funded: how,
        travel_detail: Some(detail.into()),
        ..hackathon()
    }
}

/// A Profile with Home in Brussels, Belgium, flying from BRU or CRL, and
/// `travel` appended (such as a `[travel]` section).
pub fn travel_profile(countries: &[&str], travel: &str) -> Profile {
    let countries = countries
        .iter()
        .map(|c| format!("{c:?}"))
        .collect::<Vec<_>>()
        .join(", ");
    let text = format!(
        "countries = [{countries}]\n\n[home]\ncity = \"Brussels\"\ncountry = \"Belgium\"\n\
         airports = [\"BRU\", \"CRL\"]\n{travel}"
    );
    Profile::from_toml(&text, Path::new("test-profile.toml")).unwrap()
}

/// A Profile in Belgium, like [`profile`], with these Themes.
pub fn themed_profile(countries: &[&str], themes: &[&str]) -> Profile {
    let list = |items: &[&str]| {
        items
            .iter()
            .map(|c| format!("{c:?}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let text = format!(
        "countries = [{}]\nthemes = [{}]\n\n[home]\ncity = \"Brussels\"\nairports = [\"BRU\", \"CRL\"]\n",
        list(countries),
        list(themes)
    );
    Profile::from_toml(&text, Path::new("test-profile.toml")).unwrap()
}

pub fn profile(countries: &[&str]) -> Profile {
    let countries = countries
        .iter()
        .map(|c| format!("{c:?}"))
        .collect::<Vec<_>>()
        .join(", ");
    let text = format!(
        "countries = [{countries}]\n\n[home]\ncity = \"Brussels\"\nairports = [\"BRU\", \"CRL\"]\n"
    );
    Profile::from_toml(&text, Path::new("test-profile.toml")).unwrap()
}

/// Everything one or more Runs share: a Profile, a temporary database on disk,
/// a recording Alert channel and a fake Agent (which approves every Candidate
/// unless a test sets it up otherwise). Each Run gets its own Sources and clock.
pub struct Harness {
    pub profile: Profile,
    pub store: Store,
    pub channel: RecordingChannel,
    pub agent: FakeAgent,
    /// The Fare lookup, standing in for a SerpApi key; `None` means no key.
    pub fares: Option<FakeFares>,
    /// What the Runs said while they went on, in order.
    pub progress: RefCell<Vec<String>>,
    _dir: TempDir,
}

impl Harness {
    pub fn new(profile: Profile) -> Self {
        let dir = TempDir::new().unwrap();
        let store = Store::open(&dir.path().join("hackathon-radar.sqlite")).unwrap();
        Self {
            profile,
            store,
            channel: RecordingChannel::default(),
            agent: FakeAgent::approving(),
            fares: None,
            progress: RefCell::default(),
            _dir: dir,
        }
    }

    pub fn run(
        &mut self,
        sources: &[Box<dyn Source>],
        today: NaiveDate,
        options: RunOptions,
    ) -> RunOutcome {
        self.try_run(sources, today, options)
            .expect("the Run failed")
    }

    pub fn try_run(
        &mut self,
        sources: &[Box<dyn Source>],
        today: NaiveDate,
        options: RunOptions,
    ) -> anyhow::Result<RunOutcome> {
        run::run(
            RunDeps {
                profile: &self.profile,
                sources,
                clock: &FixedClock(today),
                store: &mut self.store,
                channel: &mut self.channel,
                agent: &self.agent,
                fares: self.fares.as_ref().map(|f| f as &dyn FareLookup),
                progress: &|line| self.progress.borrow_mut().push(line.to_owned()),
            },
            options,
        )
    }

    /// A Run with another Agent than the harness's fake, such as a real adapter
    /// driven by a fake process runner.
    pub fn run_with_agent(
        &mut self,
        agent: &dyn Agent,
        sources: &[Box<dyn Source>],
        today: NaiveDate,
        options: RunOptions,
    ) -> RunOutcome {
        run::run(
            RunDeps {
                profile: &self.profile,
                sources,
                clock: &FixedClock(today),
                store: &mut self.store,
                channel: &mut self.channel,
                agent,
                fares: self.fares.as_ref().map(|f| f as &dyn FareLookup),
                progress: &|line| self.progress.borrow_mut().push(line.to_owned()),
            },
            options,
        )
        .expect("the Run failed")
    }

    /// The stored Trip label of the Hackathon listed under this name by the fake Source.
    pub fn trip_label(&self, name: &str) -> Option<String> {
        self.store
            .trip("fake", name)
            .unwrap()
            .map(|trip| trip.label)
    }

    /// A Run with another Alert channel than the harness's recording one, such
    /// as a real channel driven by a fake process runner.
    pub fn try_run_with_channel(
        &mut self,
        channel: &mut dyn AlertChannel,
        sources: &[Box<dyn Source>],
        today: NaiveDate,
        options: RunOptions,
    ) -> anyhow::Result<RunOutcome> {
        run::run(
            RunDeps {
                profile: &self.profile,
                sources,
                clock: &FixedClock(today),
                store: &mut self.store,
                channel,
                agent: &self.agent,
                fares: self.fares.as_ref().map(|f| f as &dyn FareLookup),
                progress: &|line| self.progress.borrow_mut().push(line.to_owned()),
            },
            options,
        )
    }

    pub fn unjudged_names(&self) -> Vec<String> {
        self.store
            .unjudged()
            .unwrap()
            .into_iter()
            .map(|u| u.candidate.name)
            .collect()
    }

    pub fn stored_names(&self) -> Vec<String> {
        self.store
            .hackathons()
            .unwrap()
            .into_iter()
            .map(|h| h.name)
            .collect()
    }

    /// The stored Hackathons an Alert has announced, soonest first.
    pub fn announced_names(&self) -> Vec<String> {
        self.store
            .hackathons()
            .unwrap()
            .into_iter()
            .filter(|h| h.announced_on.is_some())
            .map(|h| h.name)
            .collect()
    }
}

pub const DRY_RUN: RunOptions = RunOptions { dry_run: true };
pub const LIVE_RUN: RunOptions = RunOptions { dry_run: false };

/// A keychain held in memory, standing in for the macOS Keychain or the
/// Secret Service so no test touches the real one. Clones share entries, so a
/// test keeps one to look inside. While `unavailable` is set, it fails like a
/// headless Linux machine with no keychain.
#[derive(Clone, Default)]
pub struct FakeKeychain {
    pub entries: std::rc::Rc<RefCell<std::collections::BTreeMap<String, String>>>,
    pub unavailable: bool,
}

impl FakeKeychain {
    pub fn unavailable() -> Self {
        Self {
            unavailable: true,
            ..Self::default()
        }
    }

    pub fn with(self, account: &str, value: &str) -> Self {
        self.entries
            .borrow_mut()
            .insert(account.to_owned(), value.to_owned());
        self
    }

    pub fn get(&self, account: &str) -> Option<String> {
        self.entries.borrow().get(account).cloned()
    }
}

impl Keychain for FakeKeychain {
    fn get(&self, account: &str) -> Result<Option<String>, Unavailable> {
        if self.unavailable {
            return Err(Unavailable("no keychain on this machine".into()));
        }
        Ok(self.entries.borrow().get(account).cloned())
    }

    fn set(&self, account: &str, value: &str) -> Result<(), Unavailable> {
        if self.unavailable {
            return Err(Unavailable("no keychain on this machine".into()));
        }
        self.entries
            .borrow_mut()
            .insert(account.to_owned(), value.to_owned());
        Ok(())
    }
}

/// A secret store over this keychain, an owner-only file in `dir`, and these
/// environment variables instead of the process's own.
pub fn secrets_in(keychain: &FakeKeychain, dir: &Path, env: &[(&str, &str)]) -> Secrets {
    let env: Vec<(String, String)> = env
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    Secrets::new(
        Box::new(keychain.clone()),
        dir.join("secrets.toml"),
        Box::new(move |name| env.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone())),
    )
}
