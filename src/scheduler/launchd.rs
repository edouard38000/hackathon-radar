//! macOS: a LaunchAgent plist in `~/Library/LaunchAgents`, loaded with
//! `launchctl bootstrap gui/<uid>` and removed with `launchctl bootout`.
//!
//! launchd runs a calendar job missed while the Mac slept when it wakes, but not
//! one missed while it was shut down. So a second plist ([`render_catch_up_plist`])
//! asks at each login whether to make up for one ([`catch_up_due`]).

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::Context as _;
use chrono::{DateTime, Local, Timelike as _, Utc, Weekday};

use super::{
    CommandRunner, Installed, LABEL, ScheduledRun, Status, Uninstalled, remove_file, run_checked,
    succeeds, write_file,
};
use crate::profile::Schedule;

/// The label of the agent that makes up for a missed Run at login.
const CATCH_UP_LABEL: &str = "io.github.edouard38000.hackathon-radar.catch-up";

pub fn plist_path(agents_dir: &Path) -> PathBuf {
    plist_of(agents_dir, LABEL)
}

/// Where the agent that makes up for a missed Run is. A schedule installed by
/// version 0.1.1 or before doesn't have it.
pub fn catch_up_plist_path(agents_dir: &Path) -> PathBuf {
    plist_of(agents_dir, CATCH_UP_LABEL)
}

fn plist_of(agents_dir: &Path, label: &str) -> PathBuf {
    agents_dir.join(format!("{label}.plist"))
}

/// The LaunchAgent plist: one `StartCalendarInterval` entry per scheduled day.
pub fn render_plist(job: &ScheduledRun) -> anyhow::Result<String> {
    let mut starts = String::from("\t<key>StartCalendarInterval</key>\n\t<array>\n");
    for day in &job.schedule.days {
        let _ = writeln!(
            starts,
            "\t\t<dict>\n\
             \t\t\t<key>Weekday</key>\n\t\t\t<integer>{}</integer>\n\
             \t\t\t<key>Hour</key>\n\t\t\t<integer>{}</integer>\n\
             \t\t\t<key>Minute</key>\n\t\t\t<integer>{}</integer>\n\
             \t\t</dict>",
            launchd_weekday(*day),
            job.schedule.time.hour(),
            job.schedule.time.minute(),
        );
    }
    starts.push_str("\t</array>\n");
    render(job, LABEL, &job.command_line()?, &starts)
}

/// The plist of the agent launchd starts at each login (`RunAtLoad`). Its
/// `--catch-up` starts a Run only when [`catch_up_due`] says so.
pub fn render_catch_up_plist(job: &ScheduledRun) -> anyhow::Result<String> {
    let mut args = job.command_line()?;
    args.push("--catch-up".to_owned());
    render(
        job,
        CATCH_UP_LABEL,
        &args,
        "\t<key>RunAtLoad</key>\n\t<true/>\n",
    )
}

/// A LaunchAgent plist; `starts` is the part that says when it starts.
fn render(
    job: &ScheduledRun,
    label: &str,
    args: &[String],
    starts: &str,
) -> anyhow::Result<String> {
    let log = xml_escape(&job.log_text()?);
    let mut out = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <dict>\n",
    );
    let _ = writeln!(out, "\t<key>Label</key>\n\t<string>{label}</string>");
    out.push_str("\t<key>ProgramArguments</key>\n\t<array>\n");
    for arg in args {
        let _ = writeln!(out, "\t\t<string>{}</string>", xml_escape(arg));
    }
    out.push_str("\t</array>\n");
    let _ = writeln!(
        out,
        "\t<key>EnvironmentVariables</key>\n\t<dict>\n\
         \t\t<key>PATH</key>\n\t\t<string>{}</string>\n\
         \t</dict>",
        xml_escape(job.path_env()?)
    );
    out.push_str(starts);
    let _ = writeln!(
        out,
        "\t<key>StandardOutPath</key>\n\t<string>{log}</string>\n\
         \t<key>StandardErrorPath</key>\n\t<string>{log}</string>"
    );
    out.push_str("</dict>\n</plist>\n");
    Ok(out)
}

/// Whether the Run started at login should go ahead ([`Schedule::catch_up_due`]).
/// Before the first Run, this counts from when the schedule was installed.
pub fn catch_up_due(
    agents_dir: &Path,
    schedule: &Schedule,
    last_run: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> bool {
    let installed = || {
        let plist = std::fs::metadata(plist_path(agents_dir)).ok()?;
        plist.modified().ok().map(DateTime::<Utc>::from)
    };
    let local = |at: DateTime<Utc>| at.with_timezone(&Local).naive_local();
    last_run
        .or_else(installed)
        .is_some_and(|last| schedule.catch_up_due(local(last), local(now)))
}

/// The command line and `PATH` of a plist [`render_plist`] wrote, or `None`
/// when it has no `ProgramArguments`.
pub fn parse_plist(text: &str) -> Option<(Vec<String>, Option<String>)> {
    let after = |key: &str| {
        text.find(&format!("<key>{key}</key>"))
            .map(|at| &text[at + key.len() + 11..])
    };
    let args = after("ProgramArguments")?;
    let args = &args[..args.find("</array>")?];
    let command_line: Vec<String> = strings(args).collect();
    if command_line.is_empty() {
        return None;
    }
    let path = after("PATH").and_then(|rest| strings(rest).next());
    Some((command_line, path))
}

/// The `<string>` values in `text`, unescaped.
fn strings(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split("<string>")
        .skip(1)
        .filter_map(|piece| piece.split_once("</string>"))
        .map(|(value, _)| xml_unescape(value))
}

fn xml_unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// launchd numbers days from Sunday = 0.
fn launchd_weekday(day: Weekday) -> u32 {
    day.num_days_from_sunday()
}

fn xml_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

fn domain(uid: u32) -> String {
    format!("gui/{uid}")
}

fn service_target(uid: u32, label: &str) -> String {
    format!("gui/{uid}/{label}")
}

fn is_loaded(runner: &mut dyn CommandRunner, uid: u32, label: &str) -> anyhow::Result<bool> {
    succeeds(
        runner,
        "launchctl",
        &["print".into(), service_target(uid, label)],
    )
}

fn bootout(runner: &mut dyn CommandRunner, uid: u32, label: &str) -> anyhow::Result<()> {
    run_checked(
        runner,
        "launchctl",
        &["bootout".into(), service_target(uid, label)],
    )
}

pub(super) fn install(
    agents_dir: &Path,
    uid: u32,
    job: &ScheduledRun,
    runner: &mut dyn CommandRunner,
) -> anyhow::Result<Installed> {
    let plist = render_plist(job)?;
    let catch_up_plist = render_catch_up_plist(job)?;
    let path = plist_path(agents_dir);
    let existed = path.exists();
    std::fs::create_dir_all(agents_dir)
        .with_context(|| format!("could not create {}", agents_dir.display()))?;
    write_file(&path, &plist)?;
    // Only written: loading it would start it now, and launchd loads it at the
    // next login by itself.
    let catch_up = catch_up_plist_path(agents_dir);
    write_file(&catch_up, &catch_up_plist)?;

    // Reload so launchd reads the new plist: bootstrap refuses a loaded label.
    let loaded = is_loaded(runner, uid, LABEL)?;
    if loaded {
        bootout(runner, uid, LABEL)?;
    }
    let path_text = path.to_string_lossy().into_owned();
    run_checked(
        runner,
        "launchctl",
        &["bootstrap".into(), domain(uid), path_text],
    )?;
    Ok(Installed {
        replaced: existed || loaded,
        files: vec![path, catch_up],
    })
}

pub(super) fn uninstall(
    agents_dir: &Path,
    uid: u32,
    runner: &mut dyn CommandRunner,
) -> anyhow::Result<Uninstalled> {
    let mut files = Vec::new();
    for label in [LABEL, CATCH_UP_LABEL] {
        let path = plist_of(agents_dir, label);
        let loaded = is_loaded(runner, uid, label)?;
        if loaded {
            bootout(runner, uid, label)?;
        }
        if remove_file(&path)? || loaded {
            files.push(path);
        }
    }
    Ok(if files.is_empty() {
        Uninstalled::NotInstalled
    } else {
        Uninstalled::Removed { files }
    })
}

pub(super) fn status(
    agents_dir: &Path,
    uid: u32,
    runner: &mut dyn CommandRunner,
) -> anyhow::Result<Status> {
    let path = plist_path(agents_dir);
    Ok(Status {
        installed: path.exists(),
        active: is_loaded(runner, uid, LABEL)?,
        files: vec![path],
    })
}
