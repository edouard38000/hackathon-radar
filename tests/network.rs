//! Seam: a Run's polite client when there is no network yet. A Run often starts
//! as the computer wakes or the person logs in, seconds before the connection
//! is back, so its first request waits for one. The clock is a fake, so nothing
//! here really waits.

use std::cell::{Cell, RefCell};
use std::net::TcpListener;
use std::rc::Rc;
use std::time::{Duration, Instant};

use anyhow::Context;
use hackathon_radar::http::{HttpClient, HttpGet};
use hackathon_radar::sources::polite::PoliteHttp;

const DEVPOST: &str = "https://devpost.com/api/hackathons";
const MLH: &str = "https://mlh.io/seasons/2027/events";

/// Fails the first requests with `error`, then answers them all.
struct Failing {
    times: Cell<usize>,
    error: fn() -> ureq::Error,
    requested: RefCell<Vec<String>>,
}

impl HttpGet for Failing {
    fn get_text(&self, url: &str) -> anyhow::Result<String> {
        self.requested.borrow_mut().push(url.to_owned());
        if self.times.get() == 0 {
            return Ok("a page".into());
        }
        self.times.set(self.times.get() - 1);
        Err((self.error)()).with_context(|| format!("fetching {url}"))
    }
}

fn failing(times: usize, error: fn() -> ureq::Error) -> Rc<Failing> {
    Rc::new(Failing {
        times: Cell::new(times),
        error,
        requested: RefCell::default(),
    })
}

/// What the client did besides fetching.
#[derive(Default)]
struct Waited {
    slept: RefCell<Vec<Duration>>,
    said: RefCell<Vec<String>>,
}

/// A Run's client over `inner`, on a clock that only moves while it sleeps.
fn waiting<H: HttpGet>(inner: H) -> (Rc<Waited>, PoliteHttp<H>) {
    let waited = Rc::new(Waited::default());
    let clock = Rc::new(Cell::new(Instant::now()));
    let (now, sleeping, saying) = (clock.clone(), waited.clone(), waited.clone());
    let http = PoliteHttp::with_clock(
        inner,
        Duration::ZERO,
        Box::new(move || now.get()),
        Box::new(move |pause| {
            sleeping.slept.borrow_mut().push(pause);
            clock.set(clock.get() + pause);
        }),
    )
    .ignoring_robots()
    .waiting_for_the_network(move |line| saying.said.borrow_mut().push(line.to_owned()));
    (waited, http)
}

#[test]
fn the_first_request_waits_until_the_network_is_back() {
    let network = failing(3, || ureq::Error::HostNotFound);
    let (waited, http) = waiting(network.clone());

    assert_eq!(http.get_text(DEVPOST).unwrap(), "a page");

    assert_eq!(*network.requested.borrow(), [DEVPOST; 4]);
    assert_eq!(*waited.slept.borrow(), [Duration::from_secs(5); 3]);
    assert_eq!(
        *waited.said.borrow(),
        ["Can't reach devpost.com yet; trying again for up to 2 minutes."]
    );
}

#[test]
fn it_gives_up_after_2_minutes_and_no_later_request_waits() {
    let network = failing(usize::MAX, || ureq::Error::HostNotFound);
    let (waited, http) = waiting(network.clone());

    let error = http.get_text(DEVPOST).unwrap_err();
    assert_eq!(
        format!("{error:#}"),
        format!("fetching {DEVPOST}: host not found")
    );
    assert_eq!(
        waited.slept.borrow().iter().sum::<Duration>(),
        Duration::from_secs(120)
    );

    network.requested.borrow_mut().clear();
    waited.slept.borrow_mut().clear();
    assert!(http.get_text(MLH).is_err());
    assert_eq!(*network.requested.borrow(), [MLH]);
    assert!(waited.slept.borrow().is_empty());
}

#[test]
fn an_error_page_is_an_answer_so_nothing_waits() {
    let network = failing(1, || ureq::Error::StatusCode(503));
    let (waited, http) = waiting(network.clone());

    assert!(http.get_text(DEVPOST).is_err());

    assert_eq!(*network.requested.borrow(), [DEVPOST]);
    assert!(waited.slept.borrow().is_empty());
    assert!(waited.said.borrow().is_empty());
}

/// The real client's own failure, on a port of this computer nothing listens on.
#[test]
fn the_real_client_failing_to_connect_is_waited_for() {
    let port = TcpListener::bind("127.0.0.1:0")
        .and_then(|unused| unused.local_addr())
        .unwrap()
        .port();
    let (waited, http) = waiting(HttpClient::new());

    assert!(http.get_text(&format!("http://127.0.0.1:{port}/")).is_err());

    assert!(!waited.slept.borrow().is_empty());
}
