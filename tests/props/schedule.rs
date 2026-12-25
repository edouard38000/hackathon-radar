//! The Profile's schedule against a slow twin that lists its Runs one by one: the longest gap
//! between two of them, and when a Run missed while the computer was off is made up.

use chrono::{Datelike, Days, Duration, NaiveDate, NaiveDateTime, NaiveTime, Weekday};
use ephyra::prelude::*;
use hackathon_radar::profile::Schedule;

use super::listings::base_day;
use super::props;

/// Which days of the week, one bit each from Monday, and the minute of the day.
type Parts = (u8, u32);

fn schedule((days, minute): Parts) -> Schedule {
    Schedule {
        days: (0..7u8)
            .filter(|day| days & (1 << day) != 0)
            .map(|day| Weekday::try_from(day).unwrap())
            .collect(),
        time: NaiveTime::from_hms_opt(minute / 60, minute % 60, 0).unwrap(),
    }
}

/// Every scheduled Run in the 5 weeks from `first`.
fn runs(schedule: &Schedule, first: NaiveDate) -> Vec<NaiveDateTime> {
    (0..35)
        .map(|n| first + Days::new(n))
        .filter(|day| schedule.days.contains(&day.weekday()))
        .map(|day| day.and_time(schedule.time))
        .collect()
}

/// Making up a Run costs the person some of their Agent plan. So one starts only when the last Run
/// is older than the longest gap, which means a scheduled one was missed, and never in the hour
/// before the next one, which would do the same work again.
///
/// The input puts "now" within 2 hours of a scheduled time on some day, and the last Run a number
/// of whole days before, give or take 2 minutes: near the edges of the rule.
#[ephyra::test(config = props(500), gen = (
    (gens::int(1u8..=127), gens::int(0u32..=1439)),
    (gens::int(0u64..=6), gens::int(-120i64..=120)),
    (gens::int(0i64..=14), gens::int(-2i64..=2)),
))]
fn a_run_is_made_up_only_after_a_missed_one(input: (Parts, (u64, i64), (i64, i64))) -> TestResult {
    let (parts, (day, minutes), (age_days, age_minutes)) = input;
    let schedule = schedule(parts);
    let day = base_day() + Days::new(day);
    let now = day.and_time(schedule.time) + Duration::minutes(minutes);
    let last = now - Duration::days(age_days) - Duration::minutes(age_minutes);

    let runs = runs(&schedule, day - Days::new(21));
    let gap = runs.windows(2).map(|two| two[1] - two[0]).max().unwrap();
    let missed = runs.iter().any(|run| last < *run && *run < now);
    let next_is_near = runs
        .iter()
        .any(|run| now <= *run && *run <= now + Duration::hours(1));

    let due = schedule.catch_up_due(last, now);
    classify(due, "made up");
    classify(missed && !due, "missed, not made up");
    if schedule.longest_gap_days() != gap.num_days() {
        return TestResult::check(false, format!("the longest gap is {gap}"));
    }
    TestResult::check(
        due == (now - last > gap && !next_is_near) && (missed || !due),
        format!("{schedule}: last Run {last}, now {now}, due: {due}"),
    )
}
