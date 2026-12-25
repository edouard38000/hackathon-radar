//! Seam 2 for the Scheduler: the rendered launchd and systemd files against saved
//! golden copies, and install, reinstall and uninstall against a fake
//! `launchctl`/`systemctl` that records every call. Nothing here touches the real
//! system: files go to a temp dir and no command is really run.

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Local, NaiveTime, TimeZone, Utc, Weekday};
use tempfile::TempDir;

use hackathon_radar::profile::Schedule;
use hackathon_radar::scheduler::{
    self, CommandOutput, CommandRunner, Installed, Platform, RunPath, ScheduledRun, Uninstalled,
    launchd, systemd,
};

const UID: u32 = 501;
const PLIST: &str = "io.github.edouard38000.hackathon-radar.plist";
const CATCH_UP_PLIST: &str = "io.github.edouard38000.hackathon-radar.catch-up.plist";

fn golden(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/scheduler")
        .join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("reading {}: {e}", path.display()))
}

fn custom_schedule() -> Schedule {
    Schedule {
        days: vec![Weekday::Wed, Weekday::Sun],
        time: NaiveTime::from_hms_opt(21, 45, 0).unwrap(),
    }
}

/// The default schedule with ordinary paths.
fn default_job() -> ScheduledRun {
    ScheduledRun {
        binary: "/home/ada/.cargo/bin/hackathon-radar".into(),
        profile: "/home/ada/.config/hackathon-radar/profile.toml".into(),
        db: "/home/ada/.local/share/hackathon-radar/hackathon-radar.sqlite".into(),
        log: "/home/ada/.local/state/hackathon-radar/run.log".into(),
        schedule: Schedule::default(),
        path: "/home/ada/.cargo/bin:/usr/local/bin:/usr/bin:/bin".into(),
    }
}

/// A custom schedule with paths that need escaping in both formats.
fn custom_job() -> ScheduledRun {
    ScheduledRun {
        binary: "/opt/hackathon radar/bin/hackathon-radar".into(),
        profile: "/home/ada/Radar & <Co>/profile.toml".into(),
        db: "/home/ada/100% $data/radar.sqlite".into(),
        log: "/home/ada/logs/100% radar.log".into(),
        schedule: custom_schedule(),
        path: "/home/ada/my tools/100%:/opt/$x & <y>/bin:/usr/bin".into(),
    }
}

/// A job whose log lives in the temp dir, since install creates its directory.
fn job_in(tmp: &TempDir, schedule: Schedule) -> ScheduledRun {
    ScheduledRun {
        log: tmp.path().join("state/hackathon-radar/run.log"),
        schedule,
        ..default_job()
    }
}

/// Stands in for `launchctl` and `systemctl`: records each call, with the temp
/// dir shown as `<tmp>`, and tracks which agents and timers are loaded.
struct FakeSystem {
    tmp: PathBuf,
    calls: Vec<String>,
    /// launchd service targets and systemd units.
    loaded: BTreeSet<String>,
    /// Calls starting with this fail, as a broken `launchctl` or `systemctl` would.
    failing: Option<&'static str>,
}

impl FakeSystem {
    fn new(tmp: &TempDir) -> Self {
        FakeSystem {
            tmp: tmp.path().to_owned(),
            calls: Vec::new(),
            loaded: BTreeSet::new(),
            failing: None,
        }
    }

    fn take_calls(&mut self) -> Vec<String> {
        std::mem::take(&mut self.calls)
    }

    /// The person logs in, when launchd loads every agent in the directory.
    fn log_in(&mut self, agents_dir: &Path) {
        for plist in files_in(agents_dir) {
            self.loaded.insert(service_target(&plist));
        }
    }
}

/// What launchd calls the agent of this plist: its label is the file's name.
fn service_target(plist: &str) -> String {
    let file = plist.rsplit('/').next().unwrap();
    format!("gui/{UID}/{}", file.strip_suffix(".plist").unwrap())
}

impl CommandRunner for FakeSystem {
    fn run(&mut self, program: &str, args: &[String]) -> io::Result<CommandOutput> {
        let line = std::iter::once(program.to_owned())
            .chain(args.iter().cloned())
            .collect::<Vec<_>>()
            .join(" ")
            .replace(&*self.tmp.to_string_lossy(), "<tmp>");
        self.calls.push(line.clone());
        if self.failing.is_some_and(|prefix| line.starts_with(prefix)) {
            return Ok(CommandOutput {
                success: false,
                stdout: String::new(),
                stderr: "Bootstrap failed: 5: Input/output error\n".into(),
            });
        }
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let success = match (program, args.as_slice()) {
            ("launchctl", ["print", target]) => self.loaded.contains(*target),
            ("launchctl", ["bootstrap", _, plist]) => self.loaded.insert(service_target(plist)),
            ("launchctl", ["bootout", target]) => self.loaded.remove(*target),
            ("systemctl", ["--user", "enable", "--now", unit]) => {
                self.loaded.insert((*unit).to_owned());
                true
            }
            ("systemctl", ["--user", "disable", "--now", unit]) => {
                self.loaded.remove(*unit);
                true
            }
            ("systemctl", ["--user", "is-active", "--quiet", unit]) => self.loaded.contains(*unit),
            ("systemctl", ["--user", ..]) => true,
            _ => panic!("unexpected command: {line}"),
        };
        Ok(CommandOutput {
            success,
            ..CommandOutput::default()
        })
    }
}

fn launchd_platform(tmp: &TempDir) -> Platform {
    Platform::Launchd {
        agents_dir: tmp.path().join("LaunchAgents"),
        uid: UID,
    }
}

fn systemd_platform(tmp: &TempDir) -> Platform {
    Platform::Systemd {
        unit_dir: tmp.path().join("systemd/user"),
    }
}

fn files_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

// --- Rendering -------------------------------------------------------------

#[test]
fn renders_the_launchd_plist_for_the_default_schedule() {
    assert_eq!(
        launchd::render_plist(&default_job()).unwrap(),
        golden("launchd-default.plist")
    );
}

#[test]
fn renders_the_launchd_plist_for_a_custom_schedule() {
    assert_eq!(
        launchd::render_plist(&custom_job()).unwrap(),
        golden("launchd-custom.plist")
    );
}

/// launchd skips a calendar job missed while the Mac was off, so a second agent
/// asks at each login whether to make up for it.
#[test]
fn renders_the_launchd_plist_that_catches_up_at_login() {
    assert_eq!(
        launchd::render_catch_up_plist(&default_job()).unwrap(),
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>io.github.edouard38000.hackathon-radar.catch-up</string>
	<key>ProgramArguments</key>
	<array>
		<string>/home/ada/.cargo/bin/hackathon-radar</string>
		<string>run</string>
		<string>--profile</string>
		<string>/home/ada/.config/hackathon-radar/profile.toml</string>
		<string>--db</string>
		<string>/home/ada/.local/share/hackathon-radar/hackathon-radar.sqlite</string>
		<string>--catch-up</string>
	</array>
	<key>EnvironmentVariables</key>
	<dict>
		<key>PATH</key>
		<string>/home/ada/.cargo/bin:/usr/local/bin:/usr/bin:/bin</string>
	</dict>
	<key>RunAtLoad</key>
	<true/>
	<key>StandardOutPath</key>
	<string>/home/ada/.local/state/hackathon-radar/run.log</string>
	<key>StandardErrorPath</key>
	<string>/home/ada/.local/state/hackathon-radar/run.log</string>
</dict>
</plist>
"#
    );
}

#[test]
fn renders_the_systemd_units_for_the_default_schedule() {
    let job = default_job();
    assert_eq!(
        systemd::render_service(&job).unwrap(),
        golden("systemd-default.service")
    );
    assert_eq!(
        systemd::render_timer(&job.schedule),
        golden("systemd-default.timer")
    );
    assert_eq!(
        systemd::on_calendar(&job.schedule),
        "Mon,Thu *-*-* 08:00:00"
    );
}

#[test]
fn renders_the_systemd_units_for_a_custom_schedule() {
    let job = custom_job();
    assert_eq!(
        systemd::render_service(&job).unwrap(),
        golden("systemd-custom.service")
    );
    assert_eq!(
        systemd::render_timer(&job.schedule),
        golden("systemd-custom.timer")
    );
    assert_eq!(
        systemd::on_calendar(&job.schedule),
        "Wed,Sun *-*-* 21:45:00"
    );
}

#[test]
fn installed_files_read_back_to_the_same_command_line_and_path() {
    for job in [default_job(), custom_job()] {
        let expected = (job.command_line().unwrap(), Some(job.path.clone()));
        assert_eq!(
            launchd::parse_plist(&launchd::render_plist(&job).unwrap()),
            Some(expected.clone())
        );
        assert_eq!(
            systemd::parse_service(&systemd::render_service(&job).unwrap()),
            Some(expected)
        );
    }
    assert_eq!(launchd::parse_plist("<plist></plist>"), None);
    assert_eq!(systemd::parse_service("[Service]\n"), None);
}

#[test]
fn the_installed_run_is_read_from_the_platform_files() {
    let tmp = TempDir::new().unwrap();
    for platform in [launchd_platform(&tmp), systemd_platform(&tmp)] {
        assert_eq!(scheduler::installed_run(&platform).unwrap(), None);
        let job = job_in(&tmp, Schedule::default());
        let mut system = FakeSystem::new(&tmp);
        scheduler::install(&platform, &job, &mut system).unwrap();

        let run = scheduler::installed_run(&platform).unwrap().unwrap();
        assert_eq!(run.binary(), Some(job.binary.to_str().unwrap()));
        assert_eq!(run.flag("--profile"), Some(job.profile.to_str().unwrap()));
        assert_eq!(run.flag("--db"), Some(job.db.to_str().unwrap()));
        assert_eq!(run.path.as_deref(), Some(job.path.as_str()));
    }
}

#[test]
fn without_a_shell_path_runs_get_the_platform_default() {
    for from_env in [None, Some("".into())] {
        let run_path = RunPath::from_env(from_env);
        assert!(run_path.defaulted);
        assert_eq!(run_path.value, scheduler::default_path());
        let job = ScheduledRun {
            path: run_path.value,
            ..default_job()
        };
        let fallback = scheduler::default_path();
        assert!(launchd::render_plist(&job).unwrap().contains(&format!(
            "\t<key>EnvironmentVariables</key>\n\t<dict>\n\
                 \t\t<key>PATH</key>\n\t\t<string>{fallback}</string>\n\t</dict>\n"
        )));
        assert!(
            systemd::render_service(&job)
                .unwrap()
                .contains(&format!("\nEnvironment=\"PATH={fallback}\"\n"))
        );
    }
    let expected = if cfg!(target_os = "macos") {
        "/usr/local/bin:/opt/homebrew/bin:/usr/bin:/bin"
    } else {
        "/usr/local/bin:/usr/bin:/bin"
    };
    assert_eq!(scheduler::default_path(), expected);
}

#[test]
fn reinstalling_refreshes_the_path() {
    let tmp = TempDir::new().unwrap();
    let mut system = FakeSystem::new(&tmp);
    for platform in [launchd_platform(&tmp), systemd_platform(&tmp)] {
        scheduler::install(&platform, &job_in(&tmp, Schedule::default()), &mut system).unwrap();
        let refreshed = ScheduledRun {
            path: "/home/ada/.local/bin:/usr/bin:/bin".into(),
            ..job_in(&tmp, Schedule::default())
        };
        scheduler::install(&platform, &refreshed, &mut system).unwrap();
        let file = match &platform {
            Platform::Launchd { agents_dir, .. } => agents_dir.join(PLIST),
            Platform::Systemd { unit_dir } => unit_dir.join("hackathon-radar.service"),
        };
        let written = std::fs::read_to_string(file).unwrap();
        assert!(
            written.contains("/home/ada/.local/bin:/usr/bin:/bin"),
            "{written}"
        );
        assert!(!written.contains("/home/ada/.cargo/bin:"), "{written}");
    }
}

#[test]
fn refuses_relative_paths() {
    let job = ScheduledRun {
        profile: "profile.toml".into(),
        ..default_job()
    };
    let err = launchd::render_plist(&job).unwrap_err();
    assert!(err.to_string().contains("not an absolute path"), "{err}");
    assert!(systemd::render_service(&job).is_err());
}

// --- launchd ----------------------------------------------------------------

#[test]
fn launchd_install_writes_the_plist_and_bootstraps_it() {
    let tmp = TempDir::new().unwrap();
    let platform = launchd_platform(&tmp);
    let job = job_in(&tmp, Schedule::default());
    let mut system = FakeSystem::new(&tmp);

    let installed = scheduler::install(&platform, &job, &mut system).unwrap();

    let plist = tmp.path().join("LaunchAgents").join(PLIST);
    let catch_up = tmp.path().join("LaunchAgents").join(CATCH_UP_PLIST);
    assert_eq!(
        installed,
        Installed {
            replaced: false,
            files: vec![plist.clone(), catch_up.clone()],
        }
    );
    // The catch-up agent isn't loaded, which would start it at once: launchd
    // does that at the next login.
    assert_eq!(
        system.take_calls(),
        [
            "launchctl print gui/501/io.github.edouard38000.hackathon-radar",
            "launchctl bootstrap gui/501 <tmp>/LaunchAgents/io.github.edouard38000.hackathon-radar.plist",
        ]
    );
    assert_eq!(
        std::fs::read_to_string(&plist).unwrap(),
        launchd::render_plist(&job).unwrap()
    );
    assert_eq!(
        std::fs::read_to_string(&catch_up).unwrap(),
        launchd::render_catch_up_plist(&job).unwrap()
    );
    assert!(tmp.path().join("state/hackathon-radar").is_dir());
}

#[test]
fn launchd_reinstall_reloads_and_gives_the_same_result() {
    let tmp = TempDir::new().unwrap();
    let platform = launchd_platform(&tmp);
    let job = job_in(&tmp, Schedule::default());
    let mut system = FakeSystem::new(&tmp);
    scheduler::install(&platform, &job, &mut system).unwrap();
    let first = std::fs::read_to_string(tmp.path().join("LaunchAgents").join(PLIST)).unwrap();
    system.take_calls();

    let installed = scheduler::install(&platform, &job, &mut system).unwrap();

    assert!(installed.replaced);
    assert_eq!(
        system.take_calls(),
        [
            "launchctl print gui/501/io.github.edouard38000.hackathon-radar",
            "launchctl bootout gui/501/io.github.edouard38000.hackathon-radar",
            "launchctl bootstrap gui/501 <tmp>/LaunchAgents/io.github.edouard38000.hackathon-radar.plist",
        ]
    );
    assert_eq!(
        files_in(&tmp.path().join("LaunchAgents")),
        [CATCH_UP_PLIST, PLIST]
    );
    let second = std::fs::read_to_string(tmp.path().join("LaunchAgents").join(PLIST)).unwrap();
    assert_eq!(first, second);
    assert!(system.loaded.contains(&service_target(PLIST)));
}

#[test]
fn launchd_reinstall_picks_up_a_new_schedule() {
    let tmp = TempDir::new().unwrap();
    let platform = launchd_platform(&tmp);
    let mut system = FakeSystem::new(&tmp);
    scheduler::install(&platform, &job_in(&tmp, Schedule::default()), &mut system).unwrap();

    let changed = job_in(&tmp, custom_schedule());
    scheduler::install(&platform, &changed, &mut system).unwrap();

    assert_eq!(
        std::fs::read_to_string(tmp.path().join("LaunchAgents").join(PLIST)).unwrap(),
        launchd::render_plist(&changed).unwrap()
    );
}

#[test]
fn launchd_uninstall_boots_out_and_removes_the_plist() {
    let tmp = TempDir::new().unwrap();
    let platform = launchd_platform(&tmp);
    let mut system = FakeSystem::new(&tmp);
    let agents_dir = tmp.path().join("LaunchAgents");
    scheduler::install(&platform, &job_in(&tmp, Schedule::default()), &mut system).unwrap();
    system.log_in(&agents_dir);
    system.take_calls();

    let removed = scheduler::uninstall(&platform, &mut system).unwrap();

    assert_eq!(
        removed,
        Uninstalled::Removed {
            files: vec![agents_dir.join(PLIST), agents_dir.join(CATCH_UP_PLIST)],
        }
    );
    assert_eq!(
        system.take_calls(),
        [
            "launchctl print gui/501/io.github.edouard38000.hackathon-radar",
            "launchctl bootout gui/501/io.github.edouard38000.hackathon-radar",
            "launchctl print gui/501/io.github.edouard38000.hackathon-radar.catch-up",
            "launchctl bootout gui/501/io.github.edouard38000.hackathon-radar.catch-up",
        ]
    );
    assert!(files_in(&agents_dir).is_empty());
    assert!(system.loaded.is_empty());
}

#[test]
fn launchd_uninstall_when_not_installed_succeeds() {
    let tmp = TempDir::new().unwrap();
    let mut system = FakeSystem::new(&tmp);

    let removed = scheduler::uninstall(&launchd_platform(&tmp), &mut system).unwrap();

    assert_eq!(removed, Uninstalled::NotInstalled);
    assert_eq!(
        system.take_calls(),
        [
            "launchctl print gui/501/io.github.edouard38000.hackathon-radar",
            "launchctl print gui/501/io.github.edouard38000.hackathon-radar.catch-up",
        ]
    );
}

#[test]
fn launchd_status_follows_install_and_uninstall() {
    let tmp = TempDir::new().unwrap();
    let platform = launchd_platform(&tmp);
    let mut system = FakeSystem::new(&tmp);

    let before = scheduler::status(&platform, &mut system).unwrap();
    assert!(!before.installed && !before.active);

    scheduler::install(&platform, &job_in(&tmp, Schedule::default()), &mut system).unwrap();
    let during = scheduler::status(&platform, &mut system).unwrap();
    assert!(during.installed && during.active);
    assert_eq!(during.files, [tmp.path().join("LaunchAgents").join(PLIST)]);

    scheduler::uninstall(&platform, &mut system).unwrap();
    let after = scheduler::status(&platform, &mut system).unwrap();
    assert!(!after.installed && !after.active);
}

/// The default schedule's longest gap is 4 days. Thursday the 24th's Run went
/// out and Monday the 28th's was missed: the person logs in at 09:00.
#[test]
fn a_login_makes_up_for_a_missed_run_counting_from_the_last_one_or_the_install() {
    let tmp = TempDir::new().unwrap();
    let agents_dir = tmp.path().join("LaunchAgents");
    let schedule = Schedule::default();
    let december = |day, hour| Local.with_ymd_and_hms(2026, 12, day, hour, 0, 0).unwrap();
    let due = |last_run: Option<DateTime<Local>>| {
        let last_run = last_run.map(|at| at.with_timezone(&Utc));
        launchd::catch_up_due(&agents_dir, &schedule, last_run, december(28, 9))
    };

    assert!(due(Some(december(24, 8))));
    assert!(!due(Some(december(24, 10))));
    assert!(!due(None), "no Run yet and no schedule");

    let job = job_in(&tmp, schedule.clone());
    scheduler::install(&launchd_platform(&tmp), &job, &mut FakeSystem::new(&tmp)).unwrap();
    let installed_at = |at: DateTime<Local>| {
        let plist = std::fs::File::options()
            .write(true)
            .open(agents_dir.join(PLIST))
            .unwrap();
        plist.set_modified(at.into()).unwrap();
    };
    installed_at(december(27, 20));
    assert!(!due(None), "no Run yet, installed the evening before");
    installed_at(december(23, 20));
    assert!(due(None), "no Run yet, installed more than 4 days ago");
    assert!(!due(Some(december(24, 10))), "the last Run counts first");
}

#[test]
fn a_failing_launchctl_is_reported() {
    let tmp = TempDir::new().unwrap();
    let mut system = FakeSystem::new(&tmp);
    system.failing = Some("launchctl bootstrap");

    let err = scheduler::install(
        &launchd_platform(&tmp),
        &job_in(&tmp, Schedule::default()),
        &mut system,
    )
    .unwrap_err();

    assert!(
        err.to_string()
            .contains("failed: Bootstrap failed: 5: Input/output error"),
        "{err}"
    );
}

// --- systemd ----------------------------------------------------------------

#[test]
fn systemd_install_writes_the_units_and_enables_the_timer() {
    let tmp = TempDir::new().unwrap();
    let platform = systemd_platform(&tmp);
    let job = job_in(&tmp, Schedule::default());
    let mut system = FakeSystem::new(&tmp);

    let installed = scheduler::install(&platform, &job, &mut system).unwrap();

    let unit_dir = tmp.path().join("systemd/user");
    assert_eq!(
        installed,
        Installed {
            replaced: false,
            files: vec![
                unit_dir.join("hackathon-radar.service"),
                unit_dir.join("hackathon-radar.timer"),
            ],
        }
    );
    assert_eq!(
        system.take_calls(),
        [
            "systemctl --user daemon-reload",
            "systemctl --user enable --now hackathon-radar.timer",
        ]
    );
    assert_eq!(
        std::fs::read_to_string(unit_dir.join("hackathon-radar.service")).unwrap(),
        systemd::render_service(&job).unwrap()
    );
    assert_eq!(
        std::fs::read_to_string(unit_dir.join("hackathon-radar.timer")).unwrap(),
        systemd::render_timer(&job.schedule)
    );
    assert!(tmp.path().join("state/hackathon-radar").is_dir());
}

#[test]
fn systemd_reinstall_reloads_restarts_and_gives_the_same_result() {
    let tmp = TempDir::new().unwrap();
    let platform = systemd_platform(&tmp);
    let job = job_in(&tmp, Schedule::default());
    let mut system = FakeSystem::new(&tmp);
    scheduler::install(&platform, &job, &mut system).unwrap();
    system.take_calls();

    let installed = scheduler::install(&platform, &job, &mut system).unwrap();

    assert!(installed.replaced);
    assert_eq!(
        system.take_calls(),
        [
            "systemctl --user daemon-reload",
            "systemctl --user enable --now hackathon-radar.timer",
            "systemctl --user restart hackathon-radar.timer",
        ]
    );
    let unit_dir = tmp.path().join("systemd/user");
    assert_eq!(
        files_in(&unit_dir),
        ["hackathon-radar.service", "hackathon-radar.timer"]
    );
    assert_eq!(
        std::fs::read_to_string(unit_dir.join("hackathon-radar.timer")).unwrap(),
        systemd::render_timer(&job.schedule)
    );
}

#[test]
fn systemd_uninstall_disables_and_removes_the_units() {
    let tmp = TempDir::new().unwrap();
    let platform = systemd_platform(&tmp);
    let mut system = FakeSystem::new(&tmp);
    scheduler::install(&platform, &job_in(&tmp, Schedule::default()), &mut system).unwrap();
    system.take_calls();

    let removed = scheduler::uninstall(&platform, &mut system).unwrap();

    let unit_dir = tmp.path().join("systemd/user");
    assert_eq!(
        removed,
        Uninstalled::Removed {
            files: vec![
                unit_dir.join("hackathon-radar.service"),
                unit_dir.join("hackathon-radar.timer"),
            ],
        }
    );
    assert_eq!(
        system.take_calls(),
        [
            "systemctl --user disable --now hackathon-radar.timer",
            "systemctl --user daemon-reload",
        ]
    );
    assert!(files_in(&unit_dir).is_empty());
}

#[test]
fn systemd_uninstall_when_not_installed_succeeds() {
    let tmp = TempDir::new().unwrap();
    let mut system = FakeSystem::new(&tmp);

    let removed = scheduler::uninstall(&systemd_platform(&tmp), &mut system).unwrap();

    assert_eq!(removed, Uninstalled::NotInstalled);
    assert!(system.take_calls().is_empty());
}

#[test]
fn systemd_status_follows_install_and_uninstall() {
    let tmp = TempDir::new().unwrap();
    let platform = systemd_platform(&tmp);
    let mut system = FakeSystem::new(&tmp);

    let before = scheduler::status(&platform, &mut system).unwrap();
    assert!(!before.installed && !before.active);
    assert_eq!(
        system.take_calls(),
        ["systemctl --user is-active --quiet hackathon-radar.timer"]
    );

    scheduler::install(&platform, &job_in(&tmp, Schedule::default()), &mut system).unwrap();
    let during = scheduler::status(&platform, &mut system).unwrap();
    assert!(during.installed && during.active);

    scheduler::uninstall(&platform, &mut system).unwrap();
    let after = scheduler::status(&platform, &mut system).unwrap();
    assert!(!after.installed && !after.active);
}
