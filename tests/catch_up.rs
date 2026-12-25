//! Seam: the command the catch-up LaunchAgent starts at each login, with the
//! real binary and a temporary Profile and database. Were it to start a Run
//! after all, that Run would find no network and no Agent here.

use std::process::Command;

use chrono::{Duration, Local, Utc};
use tempfile::TempDir;

use hackathon_radar::profile::Schedule;
use hackathon_radar::scheduler::{ScheduledRun, launchd};
use hackathon_radar::store::{RunCounts, RunRecord, Store};

#[test]
fn a_login_soon_after_the_last_run_does_nothing() {
    let tmp = TempDir::new().unwrap();
    let path = |name: &str| tmp.path().join(name);
    std::fs::write(
        path("profile.toml"),
        "countries = [\"Belgium\"]\n\n[home]\ncity = \"Brussels\"\nairports = [\"BRU\"]\n",
    )
    .unwrap();
    let last = RunRecord {
        day: Local::now().date_naive(),
        started_at: Utc::now() - Duration::hours(2),
        finished_at: Utc::now() - Duration::hours(1),
        failure: None,
        counts: RunCounts::default(),
        attention_sent: false,
    };
    let mut store = Store::open(&path("radar.sqlite")).unwrap();
    store.record_run(&last).unwrap();
    drop(store);

    let plist = launchd::render_catch_up_plist(&ScheduledRun {
        binary: env!("CARGO_BIN_EXE_hackathon-radar").into(),
        profile: path("profile.toml"),
        db: path("radar.sqlite"),
        log: path("run.log"),
        schedule: Schedule::default(),
        path: "/nowhere".into(),
    })
    .unwrap();
    let (command, _) = launchd::parse_plist(&plist).unwrap();
    let output = Command::new(&command[0])
        .args(&command[1..])
        .env("HOME", tmp.path())
        .env("PATH", "/nowhere")
        .env("ALL_PROXY", "http://127.0.0.1:9")
        .output()
        .unwrap();

    assert_eq!(String::from_utf8_lossy(&output.stderr), "");
    assert_eq!(String::from_utf8_lossy(&output.stdout), "");
    assert!(output.status.success());
    let runs = Store::open(&path("radar.sqlite")).unwrap().runs().unwrap();
    assert_eq!(runs, [last]);
}
