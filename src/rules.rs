//! The Profile rules that can be checked from a listing's data alone, and Fit.
//!
//! Countries and the Train limit (ticket 07): a Hackathon in one of the
//! Profile's Countries is in scope when its trip is local or by train. Trips
//! over the Train limit are labelled as flights ([`crate::travel`]); the
//! Flight budget then decides them once their Fare is known
//! ([`crate::fares`], after the Agent has judged), so it isn't checked here.
//!
//! Countries can name regions ([`crate::countries`]): `Schengen` passes its
//! member countries, and `US West Coast` the Hackathons in California, Oregon
//! and Washington, by the US state their location or city gives.
//!
//! The Travel-funded rule (ticket 09): with `travel.travel_funded_anywhere`, a
//! Hackathon outside Countries passes the data-only rules too, because only the
//! Agent can tell whether it is Travel-funded; it Fits only once judged so.
//! The same rule lets a Travel-funded flight skip the Flight budget.
//!
//! Many listings name only a venue, which doesn't say the country
//! ([`crate::sources::devpost`]). Nobody can tell whether one is in Countries,
//! so it counts as outside them: the Travel-funded rule lets it through to the
//! Agent, and without that rule it is left out and counted ([`country_unknown`]).
//!
//! Themes (ticket 24, ADR 0010) need judgement, so the Agent answers them as
//! part of judging; [`fits_themes`] applies its answer.

use chrono::NaiveDate;

use crate::agent::{Judgement, ThemeFit, TravelFunded};
use crate::candidate::Candidate;
use crate::profile::Profile;
use crate::sources::places;

/// Keeps the Candidates that pass every data-only rule: not over yet, and in
/// one of the Profile's Countries, or anywhere, even in an unknown country,
/// when the Travel-funded rule allows.
pub fn apply(candidates: Vec<Candidate>, profile: &Profile, today: NaiveDate) -> Vec<Candidate> {
    candidates
        .into_iter()
        .filter(|c| passes(c, profile, today))
        .collect()
}

fn passes(candidate: &Candidate, profile: &Profile, today: NaiveDate) -> bool {
    candidate.end >= today
        && (in_countries(candidate, profile) || profile.travel.travel_funded_anywhere)
}

/// How many of `candidates` [`apply`] leaves out because their country is
/// unknown: none under the Travel-funded rule. One that is already over doesn't
/// count, as it is left out anyway.
pub fn country_unknown(candidates: &[Candidate], profile: &Profile, today: NaiveDate) -> usize {
    if profile.travel.travel_funded_anywhere {
        return 0;
    }
    candidates
        .iter()
        .filter(|c| c.country.is_none() && c.end >= today)
        .count()
}

/// The line a Run prints about the listings [`country_unknown`] counted, such
/// as `3 listings left out because their country is unknown.`; `None` when it
/// counted none.
pub fn country_unknown_line(count: usize) -> Option<String> {
    match count {
        0 => None,
        1 => Some("1 listing left out because its country is unknown.".to_owned()),
        n => Some(format!(
            "{n} listings left out because their country is unknown."
        )),
    }
}

/// Whether the Candidate is in one of the Profile's Countries, with regions
/// expanded; never when its country is unknown. A US Candidate whose state is
/// unknown is only in Countries when they include the whole United States, not
/// just some states.
pub fn in_countries(candidate: &Candidate, profile: &Profile) -> bool {
    candidate.country.as_deref().is_some_and(|country| {
        let state = places::us_state(candidate.city.as_deref(), candidate.location.as_deref());
        profile.countries().includes(country, state)
    })
}

/// Whether a judged Hackathon Fits: it passes the data-only rules, the Agent
/// judged it a Hackathon the person is eligible for, it is in Countries or
/// Travel-funded under the Travel-funded rule, and it Fits the Themes.
pub fn fits(
    candidate: &Candidate,
    judgement: &Judgement,
    profile: &Profile,
    today: NaiveDate,
) -> bool {
    passes(candidate, profile, today)
        && judgement.fits()
        && (in_countries(candidate, profile) || judgement.travel_funded != TravelFunded::None)
        && fits_themes(judgement, profile)
}

/// Whether a judged Hackathon Fits the Profile's Themes (ticket 24, ADR 0010):
/// with no Themes every subject does; with Themes, every Hackathon but one the
/// Agent judged off-Theme does, on-Theme and open-themed alike. A judgement
/// with no answer about the Profile's current Themes (made before they were
/// set, or about other Themes) Fits until a recheck answers about them.
pub fn fits_themes(judgement: &Judgement, profile: &Profile) -> bool {
    !matches!(theme_fit(judgement, profile), Some(ThemeFit::OffTheme))
}

/// The Theme a judged Hackathon is about, among the Profile's current Themes,
/// as an Alert entry shows it; `None` when it is open-themed or not judged on them.
pub fn matched_theme<'j>(judgement: &'j Judgement, profile: &Profile) -> Option<&'j str> {
    theme_fit(judgement, profile).and_then(ThemeFit::theme)
}

/// The judgement's answer about the Profile's current Themes, if it has one.
fn theme_fit<'j>(judgement: &'j Judgement, profile: &Profile) -> Option<&'j ThemeFit> {
    judgement
        .theme
        .as_ref()
        .filter(|answer| !profile.themes.is_empty() && answer.is_about(&profile.themes))
        .map(|answer| &answer.fit)
}
