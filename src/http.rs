use std::time::Duration;

use anyhow::Context;

/// Sent with every request. It names the tool and nothing about the person running it.
pub const USER_AGENT: &str = concat!(
    "hackathon-radar/",
    env!("CARGO_PKG_VERSION"),
    " (+https://github.com/edouard38000/hackathon-radar)"
);

/// Fetches a page as text. Sources take one so tests can serve saved fixtures instead.
pub trait HttpGet {
    fn get_text(&self, url: &str) -> anyhow::Result<String>;
}

impl<T: HttpGet + ?Sized> HttpGet for &T {
    fn get_text(&self, url: &str) -> anyhow::Result<String> {
        (**self).get_text(url)
    }
}

/// Lets a Run's Sources share one client, and so its politeness state.
impl<T: HttpGet + ?Sized> HttpGet for std::rc::Rc<T> {
    fn get_text(&self, url: &str) -> anyhow::Result<String> {
        (**self).get_text(url)
    }
}

/// The real HTTP client.
pub struct HttpClient {
    agent: ureq::Agent,
}

impl HttpClient {
    pub fn new() -> Self {
        Self::with_timeout(Duration::from_secs(30))
    }

    /// A client whose requests give up after `timeout`, such as `doctor`'s
    /// quick reachability checks.
    pub fn with_timeout(timeout: Duration) -> Self {
        let agent = ureq::Agent::config_builder()
            .user_agent(USER_AGENT)
            .timeout_global(Some(timeout))
            .build()
            .into();
        Self { agent }
    }
}

impl Default for HttpClient {
    fn default() -> Self {
        Self::new()
    }
}

impl HttpGet for HttpClient {
    fn get_text(&self, url: &str) -> anyhow::Result<String> {
        self.agent
            .get(url)
            .call()
            .and_then(|mut response| response.body_mut().read_to_string())
            .with_context(|| format!("fetching {url}"))
    }
}

/// The host of a URL, which is all that is shown of a person's own calendar:
/// the rest of its address can be private.
pub fn host(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let host = &rest[..end];
    // Leave out any user:password@ before the host.
    let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
    // A `#` or `/` in a password ends the host too early, so what follows a
    // `:` stays only when it is a port.
    match host.split_once(':') {
        Some((name, port))
            if !name.starts_with('[') && !port.bytes().all(|b| b.is_ascii_digit()) =>
        {
            name
        }
        _ => host,
    }
}

/// Why [`HttpClient`] couldn't fetch a person's own calendar, without any part
/// of its address: some of ureq's errors quote one, such as a redirect it can't
/// follow, so only the kinds that never do are shown in its words.
pub fn why_private_fetch_failed(error: &anyhow::Error) -> String {
    use ureq::Error::*;
    match error.downcast_ref::<ureq::Error>() {
        Some(
            shown @ (StatusCode(_) | Io(_) | Timeout(_) | HostNotFound | ConnectionFailed
            | TooManyRedirects | Tls(_) | Rustls(_)),
        ) => shown.to_string(),
        _ => "the address is wrong, or the site's answer can't be read".to_owned(),
    }
}

/// Whether [`HttpClient`] failed because nothing answered: there is no network,
/// or the site can't be reached. An error page is an answer.
pub fn nothing_answered(error: &anyhow::Error) -> bool {
    matches!(
        error.downcast_ref::<ureq::Error>(),
        Some(
            ureq::Error::Io(_)
                | ureq::Error::Timeout(_)
                | ureq::Error::HostNotFound
                | ureq::Error::ConnectionFailed
        )
    )
}

/// A POST with a text body, spelt out so a test can compare it with a recorded request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostRequest {
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

/// Sends a POST. Alert channels take one so tests can record the request instead.
pub trait HttpPost {
    fn post(&self, request: &PostRequest) -> anyhow::Result<()>;
}

impl<T: HttpPost + ?Sized> HttpPost for &T {
    fn post(&self, request: &PostRequest) -> anyhow::Result<()> {
        (**self).post(request)
    }
}

impl HttpPost for HttpClient {
    fn post(&self, request: &PostRequest) -> anyhow::Result<()> {
        let mut builder = self.agent.post(&request.url);
        for (name, value) in &request.headers {
            builder = builder.header(name, value);
        }
        // The URL stays out of the error: for ntfy it holds the topic, which works like a password.
        builder.send(&request.body)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::net::TcpListener;

    use super::*;

    #[test]
    fn only_the_host_of_a_calendar_is_shown() {
        assert_eq!(
            host("https://calendar.google.com/calendar/ical/private-abc/basic.ics"),
            "calendar.google.com"
        );
        assert_eq!(
            host("https://me:secret@cal.example.org/x.ics"),
            "cal.example.org"
        );
        for (address, shown) in [
            ("https://me:s3cret#1@cal.example.org/x.ics", "me"),
            ("https://me:s3/cret@cal.example.org/x.ics", "me"),
            ("http://127.0.0.1:8080/x.ics", "127.0.0.1:8080"),
            ("http://[::1]:8080/x.ics", "[::1]:8080"),
        ] {
            assert_eq!(host(address), shown);
        }
    }

    /// ureq's own error quotes the redirect it can't follow.
    #[test]
    fn a_private_calendar_that_moved_does_not_show_where() {
        let site = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/SECRET.ics", site.local_addr().unwrap());
        let answer = std::thread::spawn(move || {
            let (mut visitor, _) = site.accept().unwrap();
            let request = BufReader::new(&visitor).lines();
            request
                .take_while(|line| !line.as_ref().unwrap().is_empty())
                .count();
            visitor
                .write_all(
                    b"HTTP/1.1 302 Found\r\nLocation: /my calendar/SECRET.ics\r\n\
                      Content-Length: 0\r\n\r\n",
                )
                .unwrap();
        });

        let error = HttpClient::new().get_text(&url).unwrap_err();
        answer.join().unwrap();

        assert!(format!("{error:#}").contains("my calendar"), "{error:#}");
        assert_eq!(
            why_private_fetch_failed(&error),
            "the address is wrong, or the site's answer can't be read"
        );
    }
}
