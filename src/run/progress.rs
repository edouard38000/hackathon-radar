//! What a Run says while it goes on: a line for each Source it has read and one
//! before each question to the Agent, which can take minutes to answer.

use std::cell::Cell;

use chrono::NaiveDate;

use crate::agent::fares::FARES_SCHEMA;
use crate::agent::travel::TRAVEL_SCHEMA;
use crate::agent::{Agent, JudgeRequest, RECHECK_NOTE};
use crate::candidate::Candidate;
use crate::matching::question;

/// What to say about one Source, such as `devpost, 62 listings`. One that
/// answered with nothing to go to says so: a site that changed its pages, or a
/// calendar nobody keeps up, would otherwise go unnoticed.
pub(super) fn source_line(
    label: &str,
    fetched: &anyhow::Result<Vec<Candidate>>,
    today: NaiveDate,
) -> String {
    match fetched {
        Err(_) => format!("{label} could not be read; the Run goes on without it"),
        Ok(found) if found.is_empty() => format!("{label} answered, but has no listings"),
        Ok(found) if found.iter().all(|c| c.end < today) => {
            format!("{label} answered, but has only past listings")
        }
        Ok(found) => format!("{label}, {}", count(found.len(), "listing")),
    }
}

/// The Run's Agent, saying what it is about to be asked before each question.
pub(super) struct Narrated<'a> {
    agent: &'a dyn Agent,
    progress: &'a dyn Fn(&str),
    /// The most judging requests this Run makes.
    judging_requests: usize,
    /// How many it has made so far.
    judging_requests_made: Cell<usize>,
}

impl<'a> Narrated<'a> {
    pub(super) fn new(
        agent: &'a dyn Agent,
        progress: &'a dyn Fn(&str),
        judging_requests: usize,
    ) -> Self {
        Self {
            agent,
            progress,
            judging_requests,
            judging_requests_made: Cell::new(0),
        }
    }

    /// What `request` asks, to go after "Asking the Agent". Each kind of question
    /// has a schema of its own, except a recheck: that is a judging request with
    /// a note.
    fn question(&self, request: &JudgeRequest<'_>) -> String {
        let sent = request.candidates.len();
        match request.schema {
            TRAVEL_SCHEMA => "how to get to each new city".to_owned(),
            FARES_SCHEMA => "what the flights cost".to_owned(),
            question::SCHEMA => match sent / 2 {
                1 => "whether 1 pair of listings is the same Hackathon".to_owned(),
                pairs => format!("whether {pairs} pairs of listings are the same Hackathon"),
            },
            _ if request.prompt.contains(RECHECK_NOTE) => {
                format!("to recheck {}", count(sent, "known Hackathon"))
            }
            _ => {
                let nth = self.judging_requests_made.get() + 1;
                self.judging_requests_made.set(nth);
                format!(
                    "to judge {} (request {nth} of at most {})",
                    count(sent, "listing"),
                    self.judging_requests
                )
            }
        }
    }
}

impl Agent for Narrated<'_> {
    fn name(&self) -> &str {
        self.agent.name()
    }

    fn judge(&self, request: &JudgeRequest<'_>) -> anyhow::Result<String> {
        (self.progress)(&format!(
            "Asking the Agent {}. This can take several minutes.",
            self.question(request)
        ));
        self.agent.judge(request)
    }

    fn warning(&self) -> Option<&str> {
        self.agent.warning()
    }
}

/// `1 listing`, `2 listings`.
pub(super) fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}
