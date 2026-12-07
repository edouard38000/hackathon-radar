//! Links as listings write them, built from their parts so a variant (another letter case, a
//! tracking parameter, a trailing slash) changes only the part it is about.

use std::fmt;

use ephyra::prelude::*;

const SCHEMES: &[&str] = &["https", "http", "HTTPS", "Http"];
const USERINFO: &[&str] = &["", "user@", "u:p@"];
const HOSTS: &[&str] = &[
    "example.org",
    "Hack.BE",
    "lu.ma",
    "luma.com",
    "sinceai2026.devpost.com",
    "devpost.com",
    "help.devpost.com",
    "x.test",
    "a.b.c.example.com",
];
const PORTS: &[&str] = &["", ":443", ":80", ":8080"];
const SEGMENTS: &[&str] = &[
    "event", "evt-AbC", "Hack", "2026", "rules", "%20", "é", "BBH", "x.html", "",
];
const PARAMS: &[&str] = &[
    "id=7",
    "lang=EN",
    "utm_source=x",
    "UTM_Campaign=Y",
    "ref=hn",
    "fbclid=1",
    "a=",
    "=b",
    "q=a?b",
    "tk=abc",
    "Page=2",
    "si=x",
];
const FRAGMENTS: &[&str] = &["", "#top", "#a/b?c"];

/// The tracking parameters a variant adds.
pub const UTM: &[&str] = &[
    "utm_source=newsletter",
    "utm_medium=email",
    "UTM_CAMPAIGN=Launch",
];

#[derive(Clone, PartialEq)]
pub struct Link {
    pub scheme: &'static str,
    pub userinfo: &'static str,
    pub www: bool,
    pub host: &'static str,
    pub port: &'static str,
    pub segments: Vec<&'static str>,
    pub slashes: usize,
    pub params: Vec<&'static str>,
    pub fragment: &'static str,
}

type Parts = (
    (&'static str, &'static str, bool, &'static str, &'static str),
    Vec<&'static str>,
    usize,
    Vec<&'static str>,
    &'static str,
);

pub fn link() -> BoxGen<Link> {
    let head = (
        gens::pick_from(SCHEMES.to_vec()),
        gens::pick_from(USERINFO.to_vec()),
        gens::bool(),
        gens::pick_from(HOSTS.to_vec()),
        gens::pick_from(PORTS.to_vec()),
    );
    (
        head,
        gens::vec(gens::pick_from(SEGMENTS.to_vec())).len(0..=3),
        gens::int(0usize..=2),
        gens::vec(gens::pick_from(PARAMS.to_vec())).len(0..=4),
        gens::pick_from(FRAGMENTS.to_vec()),
    )
        .iso(
            |((scheme, userinfo, www, host, port), segments, slashes, params, fragment): Parts| {
                Link {
                    scheme,
                    userinfo,
                    www,
                    host,
                    port,
                    segments,
                    slashes,
                    params,
                    fragment,
                }
            },
            |l: &Link| {
                (
                    (l.scheme, l.userinfo, l.www, l.host, l.port),
                    l.segments.clone(),
                    l.slashes,
                    l.params.clone(),
                    l.fragment,
                )
            },
        )
        .boxed()
}

impl Link {
    /// The link as written, with `case` applied to its scheme, host and path.
    pub fn render_with(&self, case: impl Fn(&str) -> String, params: &[&str]) -> String {
        let www = if self.www { "www." } else { "" };
        let mut path = String::new();
        for segment in &self.segments {
            path.push('/');
            path.push_str(segment);
        }
        path.push_str(&"/".repeat(self.slashes));
        let mut out = format!(
            "{}://{}{}",
            case(self.scheme),
            self.userinfo,
            case(&format!("{www}{}{}{path}", self.host, self.port))
        );
        if !params.is_empty() {
            out.push('?');
            out.push_str(&params.join("&"));
        }
        out.push_str(self.fragment);
        out
    }

    pub fn render(&self) -> String {
        self.render_with(str::to_owned, &self.params)
    }
}

impl fmt::Debug for Link {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self.render())
    }
}

/// Flips the letter case of ASCII letters only: `ß` upper-cases to `SS`, which is another word,
/// not another spelling of the same one.
pub fn flip_ascii(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_ascii_lowercase() {
                c.to_ascii_uppercase()
            } else {
                c.to_ascii_lowercase()
            }
        })
        .collect()
}
