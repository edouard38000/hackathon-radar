//! The Run step that hands Candidates to the Agent (ADR 0002).
//!
//! Candidates that passed the data-only rules and have no judgement yet are
//! queued in the store, then sent to the Agent. Its answer is checked against
//! the schema and stored. When the Agent fails, or its answer doesn't match the
//! schema, the Candidates stay queued and go to the Agent again on the next Run;
//! the Run itself carries on.
//!
//! Each Run sends up to `agent.judging_requests_per_run` batches, one request
//! after another, each held to the Profile's step cap (ADR 0004). It stops
//! early once nothing is left to send, and after the first request that fails
//! or answers in the wrong shape: what earlier requests judged is kept, and the
//! rest wait for the next Run. A Candidate is sent at most once a Run, so one
//! the Agent leaves out of its answer also waits for the next Run.
//!
//! A "not eligible" verdict only holds for the Eligibility facts it was made
//! with ([`eligibility_asked`]). Once the person changes them, a Hackathon
//! refused with other facts counts as not judged yet: it waits with the rest
//! for its turn, and keeps its old verdict until the new one replaces it.
//! Hackathons they were eligible for aren't sent again here; their rechecks
//! ([`crate::deadlines`]) judge them with the new facts.
//!
//! A share of each batch is kept for Candidates outside Countries (which only
//! Fit when Travel-funded), so a long queue in Countries can't hold them back
//! Run after Run. Within each group the soonest go first, and a group's unused
//! share goes to the other. Candidates whose start date is past leave the queue
//! unjudged: by the time an Alert told the person, it would be too late to go.

use std::collections::{BTreeSet, HashSet};

use chrono::NaiveDate;
use serde::Serialize;

use crate::agent::{self, Agent, JudgeRequest};
use crate::candidate::{Candidate, Dates};
use crate::deadlines;
use crate::profile::Profile;
use crate::rules;
use crate::sheet_import;
use crate::store::{ListingKey, Store, key_of};

/// The most Candidates sent in one judging request, so the request fits
/// within the Profile's step cap (ADR 0004). The rest go in the Run's next
/// request, or wait for the next Run.
pub const MAX_CANDIDATES_PER_REQUEST: usize = 20;

/// The part of each batch kept for Candidates outside Countries while any
/// wait: a quarter. Most of the batch stays with those in Countries, which Fit
/// far more often; a quarter still gets through the soonest of those outside on
/// every Run.
pub const OUTSIDE_COUNTRIES_SHARE: usize = MAX_CANDIDATES_PER_REQUEST / 4;

/// A count of Candidates in the Profile's Countries and outside them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ByCountries {
    pub in_countries: usize,
    pub outside: usize,
}

impl ByCountries {
    pub fn total(self) -> usize {
        self.in_countries + self.outside
    }
}

/// How many Candidates the Agent judged on a Run and how many still wait, in
/// Countries and outside them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tally {
    pub judged: ByCountries,
    pub waiting: ByCountries,
}

impl Tally {
    /// The line `run` prints about judging.
    pub fn summary(&self) -> String {
        format!(
            "The Agent judged {} Candidates ({} in Countries, {} outside); \
             {} wait for the next Run ({} in Countries, {} outside).",
            self.judged.total(),
            self.judged.in_countries,
            self.judged.outside,
            self.waiting.total(),
            self.waiting.in_countries,
            self.waiting.outside,
        )
    }
}

#[derive(Debug)]
pub struct Judged {
    /// The Candidates the Agent judged to be Hackathons the person is eligible for.
    pub fitting: Vec<Candidate>,
    /// How many Candidates the Agent judged on this Run, over all its
    /// requests, and how many still wait for a judgement.
    pub tally: Tally,
    /// Why the Agent couldn't judge one of this Run's requests, if it
    /// couldn't; the Run sent no more after it.
    pub failure: Option<String>,
    /// How many of the Agent's Theme answers were normalised rather than
    /// taken as given ([`agent::ReadAnswer`]).
    pub themes_normalised: usize,
}

/// Judges `passed` (the Candidates that passed the data-only rules), along with
/// any still queued from earlier Runs or refused with other Eligibility facts,
/// and returns those that Fit.
pub fn judge(
    agent: &dyn Agent,
    profile: &Profile,
    store: &mut Store,
    passed: Vec<Candidate>,
    today: NaiveDate,
) -> anyhow::Result<Judged> {
    let refused_before = refused_with_other_facts(store, profile)?;
    let considered = with_waiting(passed, &refused_before, profile, store, today)?;

    let mut in_countries = Vec::new();
    let mut outside = Vec::new();
    let mut off_the_queue = Vec::new();
    for c in &considered {
        let is_judged = store.judgement(&c.source, &c.source_key)?.is_some()
            && !refused_before.contains(&key_of(c));
        // Once started, it is too late to be any use.
        if is_judged || has_started(c, today) {
            off_the_queue.push(c);
        } else if rules::in_countries(c, profile) {
            in_countries.push(c.clone());
        } else {
            outside.push(c.clone());
        }
    }
    store.remove_unjudged(off_the_queue)?;
    for group in [&mut in_countries, &mut outside] {
        group.sort_by(|a, b| (a.start, &a.name).cmp(&(b.start, &b.name)));
        store.queue_unjudged(group, today)?;
    }

    // Each request takes the next batch from what this Run hasn't sent yet.
    let mut sent = ByCountries::default();
    let mut judged = ByCountries::default();
    let mut failure = None;
    let mut themes_normalised = 0;
    for _ in 0..profile.agent.judging_requests_per_run {
        let (from_countries, from_outside) = batch_sizes(
            in_countries.len() - sent.in_countries,
            outside.len() - sent.outside,
        );
        if from_countries + from_outside == 0 {
            break;
        }
        let batch: Vec<Candidate> = in_countries
            [sent.in_countries..sent.in_countries + from_countries]
            .iter()
            .chain(&outside[sent.outside..sent.outside + from_outside])
            .cloned()
            .collect();
        sent.in_countries += from_countries;
        sent.outside += from_outside;
        match ask(agent, profile, store, &batch, today)? {
            Ok(answered) => {
                judged.in_countries += answered.judged.in_countries;
                judged.outside += answered.judged.outside;
                themes_normalised += answered.themes_normalised;
            }
            Err(error) => {
                failure = Some(error);
                break;
            }
        }
    }

    let mut fitting = Vec::new();
    for c in considered {
        if store
            .judgement(&c.source, &c.source_key)?
            .is_some_and(|j| rules::fits(&c, &j, profile, today))
        {
            fitting.push(c);
        }
    }
    Ok(Judged {
        fitting,
        tally: Tally {
            judged,
            waiting: ByCountries {
                in_countries: in_countries.len() - judged.in_countries,
                outside: outside.len() - judged.outside,
            },
        },
        failure,
        themes_normalised,
    })
}

/// What one judging request answered.
struct Answered {
    judged: ByCountries,
    themes_normalised: usize,
}

/// Sends `batch` to the Agent in one request and stores the judgements it
/// answers, taking them off the queue. The outer error is the store's; the
/// inner one says why the Agent couldn't judge, after noting the failure on
/// the batch's queued Candidates.
fn ask(
    agent: &dyn Agent,
    profile: &Profile,
    store: &mut Store,
    batch: &[Candidate],
    today: NaiveDate,
) -> anyhow::Result<Result<Answered, String>> {
    let ids = agent::numbered_ids(batch.len());
    let request = JudgeRequest::new(batch, &ids, profile);
    let answer = agent
        .judge(&request)
        .map_err(|e| format!("{e:#}"))
        .and_then(|answer| request.read_answer(&answer).map_err(|e| e.to_string()));
    let read = match answer {
        Ok(read) => read,
        Err(error) => {
            store.note_failed_judging(batch, &error)?;
            return Ok(Err(error));
        }
    };
    let answered = read.judgements;
    store.save_judgements(agent.name(), &eligibility_asked(profile), &answered, today)?;
    store.remove_unjudged(answered.iter().map(|(c, _)| *c))?;
    let mut judged = ByCountries::default();
    for (c, _) in &answered {
        if rules::in_countries(c, profile) {
            judged.in_countries += 1;
        } else {
            judged.outside += 1;
        }
    }
    Ok(Ok(Answered {
        judged,
        themes_normalised: read.themes_normalised,
    }))
}

/// The facts about the person the Agent judges eligibility with, as the store
/// keeps them with each judgement: the same facts give the same text, whatever
/// order or case the Profile writes them in.
pub fn eligibility_asked(profile: &Profile) -> String {
    #[derive(Serialize)]
    struct Facts {
        lives_in: String,
        student: Option<bool>,
        nationalities: BTreeSet<String>,
        age: Option<u32>,
    }
    let plain = |text: &str| text.trim().to_lowercase();
    let facts = Facts {
        lives_in: plain(&profile.home.city),
        student: profile.eligibility.student,
        nationalities: profile
            .eligibility
            .nationalities
            .iter()
            .map(|n| plain(n))
            .collect(),
        age: profile.eligibility.age,
    };
    serde_json::to_string(&facts).expect("text and numbers always serialise")
}

/// The Hackathons the Agent judged the person not eligible for with other
/// Eligibility facts than the Profile has now, or with facts that aren't known.
/// One the person ruled out themselves in an imported Sheet isn't among them.
fn refused_with_other_facts(
    store: &Store,
    profile: &Profile,
) -> anyhow::Result<HashSet<ListingKey>> {
    let now = eligibility_asked(profile);
    Ok(store
        .judgements()?
        .into_iter()
        .filter(|j| {
            j.judgement.is_hackathon
                && !j.judgement.eligible
                && j.agent != sheet_import::SOURCE
                && j.eligibility_asked.as_ref() != Some(&now)
        })
        .map(|j| (j.source, j.source_key))
        .collect())
}

/// How many of the waiting Candidates in Countries and outside them go in the
/// next request's batch: those outside get up to [`OUTSIDE_COUNTRIES_SHARE`],
/// those in Countries the rest, and either group takes what the other doesn't use.
fn batch_sizes(in_countries: usize, outside: usize) -> (usize, usize) {
    let unused_in_countries = MAX_CANDIDATES_PER_REQUEST.saturating_sub(in_countries);
    let from_outside = outside.min(OUTSIDE_COUNTRIES_SHARE.max(unused_in_countries));
    let from_countries = in_countries.min(MAX_CANDIDATES_PER_REQUEST - from_outside);
    (from_countries, from_outside)
}

/// Whether the Hackathon's start date is past. One that starts today is still
/// judged, as a Run's Alert can reach the person in time for a local one. A
/// submission period (Devpost) opens before the event, so its start doesn't
/// say the event has started.
fn has_started(candidate: &Candidate, today: NaiveDate) -> bool {
    candidate.dates() == Dates::EventDays && candidate.start < today
}

/// Adds the Candidates that this Run's Sources didn't return and that wait for
/// a judgement: those queued by earlier Runs and those `refused_before`. Those
/// that no longer pass the data-only rules are left out and leave the queue.
fn with_waiting(
    mut passed: Vec<Candidate>,
    refused_before: &HashSet<ListingKey>,
    profile: &Profile,
    store: &mut Store,
    today: NaiveDate,
) -> anyhow::Result<Vec<Candidate>> {
    let mut found: HashSet<ListingKey> = passed.iter().map(key_of).collect();
    let queued = store.unjudged()?.into_iter().map(|u| u.candidate);
    let refused = deadlines::known(store)?
        .into_iter()
        .map(|k| k.hackathon)
        .filter(|c| refused_before.contains(&key_of(c)));
    let waiting: Vec<Candidate> = queued
        .chain(refused)
        .filter(|c| found.insert(key_of(c)))
        .collect();
    let still_passing = rules::apply(waiting.clone(), profile, today);
    let dropped: Vec<&Candidate> = waiting
        .iter()
        .filter(|c| !still_passing.contains(c))
        .collect();
    store.remove_unjudged(dropped)?;
    passed.extend(still_passing);
    Ok(passed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quarter_of_the_batch_is_kept_for_candidates_outside_countries() {
        assert_eq!(OUTSIDE_COUNTRIES_SHARE, 5);
        assert_eq!(batch_sizes(146, 120), (15, 5));
        assert_eq!(batch_sizes(20, 20), (15, 5));
    }

    #[test]
    fn a_group_s_unused_share_goes_to_the_other() {
        assert_eq!(batch_sizes(25, 0), (20, 0));
        assert_eq!(batch_sizes(25, 2), (18, 2));
        assert_eq!(batch_sizes(10, 30), (10, 10));
        assert_eq!(batch_sizes(0, 30), (0, 20));
        assert_eq!(batch_sizes(3, 4), (3, 4));
        assert_eq!(batch_sizes(0, 0), (0, 0));
    }

    #[test]
    fn the_summary_splits_judged_and_waiting_by_countries() {
        let tally = Tally {
            judged: ByCountries {
                in_countries: 15,
                outside: 5,
            },
            waiting: ByCountries {
                in_countries: 30,
                outside: 116,
            },
        };
        assert_eq!(
            tally.summary(),
            "The Agent judged 20 Candidates (15 in Countries, 5 outside); \
             146 wait for the next Run (30 in Countries, 116 outside)."
        );
    }
}
