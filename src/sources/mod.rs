//! Sources: places hackathon listings are collected from. Each one turns its
//! listings into Candidates behind the same small interface.

pub mod calendar;
pub mod cassini;
pub mod dev_events;
pub mod devpost;
pub mod ethglobal;
pub mod hackathon_be;
pub mod hackathonhub;
pub mod luma;
pub mod mlh;
pub mod packs;
pub mod places;
pub mod polite;

use crate::candidate::Candidate;

pub trait Source {
    /// A short, stable name, stored with each Candidate.
    fn name(&self) -> &str;

    /// What the person sees while a Run reads it: its name, or for a calendar,
    /// which one it is.
    fn label(&self) -> String {
        self.name().to_owned()
    }

    /// Collects the Source's current listings as Candidates.
    fn fetch(&self) -> anyhow::Result<Vec<Candidate>>;
}
