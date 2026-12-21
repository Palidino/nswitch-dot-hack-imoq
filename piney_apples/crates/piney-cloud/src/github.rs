//! GitHub: the OAuth device flow (link an account by a code typed on a
//! phone or PC) and the gist calls the sync makes.
//!
//! The device flow: `POST github.com/login/device/code` gives a short user
//! code and a page (`github.com/login/device`); the player types the code
//! there and authorizes the app; meanwhile the console polls `POST
//! github.com/login/oauth/access_token` every `interval` seconds until it
//! gets a token. The token's only scope is `gist`: it can read and write
//! the player's gists, nothing else of theirs. An OAuth app's client ID is
//! public (the device flow has no secret).

use std::collections::BTreeMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// The cross saves' GitHub OAuth app (device flow on).
pub const CLIENT_ID: &str = "Ov23lizyMnG2ucz6LzKO";

const API: &str = "https://api.github.com";

/// What went wrong talking to GitHub.
#[derive(Debug)]
pub enum Error {
    /// No answer: no network, GitHub unreachable, a timeout.
    Offline(String),
    /// The token was refused (revoked, or the app's access taken away):
    /// the account must be linked again.
    Unauthorized,
    /// The gist is gone (deleted on the web).
    NotFound,
    /// Anything else, with GitHub's words.
    Other(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Offline(e) => write!(f, "could not reach GitHub ({e})"),
            Error::Unauthorized => write!(f, "GitHub no longer accepts this console's link"),
            Error::NotFound => write!(f, "the cross-save gist is gone"),
            Error::Other(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for Error {}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout(Duration::from_secs(60))
        .user_agent("piney-cloud (.hack cross saves)")
        .build()
}

fn error(e: ureq::Error) -> Error {
    match e {
        ureq::Error::Status(401, _) => Error::Unauthorized,
        ureq::Error::Status(404, _) => Error::NotFound,
        ureq::Error::Status(code, r) => {
            let body = r.into_string().unwrap_or_default();
            let msg = serde_json::from_str::<serde_json::Value>(&body)
                .ok()
                .and_then(|v| v.get("message").and_then(|m| m.as_str()).map(str::to_owned))
                .unwrap_or(body);
            Error::Other(format!("GitHub answered {code}: {msg}"))
        }
        ureq::Error::Transport(t) => Error::Offline(t.to_string()),
    }
}

/// A device-flow code to show the player.
#[derive(Clone, Debug, Deserialize)]
pub struct DeviceCode {
    /// What the player types, `WDJB-MJHT`.
    pub user_code: String,
    /// Where: `https://github.com/login/device`.
    pub verification_uri: String,
    /// Seconds before the code runs out (15 minutes).
    pub expires_in: u64,
    /// Seconds between polls.
    pub interval: u64,
    device_code: String,
}

/// Asks GitHub for a code ([module docs](self)).
pub fn device_code(client_id: &str) -> Result<DeviceCode, Error> {
    agent()
        .post("https://github.com/login/device/code")
        .set("Accept", "application/json")
        .send_form(&[("client_id", client_id), ("scope", "gist")])
        .map_err(error)?
        .into_json()
        .map_err(|e| Error::Other(format!("device code: {e}")))
}

/// One poll's answer.
#[derive(Debug)]
pub enum Poll {
    /// Not authorized yet: poll again after `interval` seconds (it may have
    /// grown: GitHub said to slow down).
    Waiting,
    /// Linked.
    Token(String),
    /// The player turned it down, or the code ran out: start again.
    Refused(String),
}

/// Polls once for `code`'s token. Waits `code.interval` between calls;
/// a `slow_down` answer adds 5 s to it, as GitHub asks.
pub fn poll(client_id: &str, code: &mut DeviceCode) -> Result<Poll, Error> {
    #[derive(Deserialize)]
    struct Answer {
        access_token: Option<String>,
        error: Option<String>,
        interval: Option<u64>,
    }
    let a: Answer = agent()
        .post("https://github.com/login/oauth/access_token")
        .set("Accept", "application/json")
        .send_form(&[
            ("client_id", client_id),
            ("device_code", &code.device_code),
            ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
        ])
        .map_err(error)?
        .into_json()
        .map_err(|e| Error::Other(format!("token: {e}")))?;
    if let Some(t) = a.access_token {
        return Ok(Poll::Token(t));
    }
    match a.error.as_deref() {
        Some("authorization_pending") => Ok(Poll::Waiting),
        Some("slow_down") => {
            code.interval = a.interval.unwrap_or(code.interval + 5);
            Ok(Poll::Waiting)
        }
        Some("expired_token") => Ok(Poll::Refused("the code ran out of time".into())),
        Some("access_denied") => Ok(Poll::Refused("the link was turned down".into())),
        Some(e) => Err(Error::Other(format!("GitHub: {e}"))),
        None => Err(Error::Other("GitHub gave neither a token nor an error".into())),
    }
}

/// A gist's files: name to text.
pub type Files = BTreeMap<String, String>;

/// The gist calls the sync makes ([`Api`] on GitHub; tests use their own).
pub trait Gists {
    /// The account's login (to show whose gist it is).
    fn login(&self) -> Result<String, Error>;
    /// The id of the account's gist holding a file named `marker`, if any.
    fn find(&self, marker: &str) -> Result<Option<String>, Error>;
    /// A new secret gist with `files`; its id.
    fn create(&self, description: &str, files: &Files) -> Result<String, Error>;
    /// Gist `id`'s files, whole.
    fn files(&self, id: &str) -> Result<Files, Error>;
    /// Replaces gist `id`'s `files` (others stay). Each call is a revision
    /// in the gist's history.
    fn update(&self, id: &str, files: &Files) -> Result<(), Error>;
}

/// [`Gists`] on GitHub's REST API with a token.
pub struct Api {
    token: String,
    agent: ureq::Agent,
}

impl Api {
    pub fn new(token: impl Into<String>) -> Api {
        Api { token: token.into(), agent: agent() }
    }

    fn req(&self, method: &str, path: &str) -> ureq::Request {
        let url = if path.starts_with("https://") { path.to_owned() } else { format!("{API}{path}") };
        self.agent
            .request(method, &url)
            .set("Authorization", &format!("Bearer {}", self.token))
            .set("Accept", "application/vnd.github+json")
            .set("X-GitHub-Api-Version", "2022-11-28")
    }
}

#[derive(Deserialize)]
struct GistFile {
    content: Option<String>,
    truncated: Option<bool>,
    raw_url: Option<String>,
}

#[derive(Deserialize)]
struct Gist {
    id: String,
    files: BTreeMap<String, GistFile>,
}

impl Gists for Api {
    fn login(&self) -> Result<String, Error> {
        #[derive(Deserialize)]
        struct User {
            login: String,
        }
        let u: User = self.req("GET", "/user").call().map_err(error)?.into_json().map_err(|e| Error::Other(e.to_string()))?;
        Ok(u.login)
    }

    fn find(&self, marker: &str) -> Result<Option<String>, Error> {
        // 100 a page; past 30 pages (3,000 gists) give up looking.
        for page in 1..=30 {
            let list: Vec<Gist> = self
                .req("GET", &format!("/gists?per_page=100&page={page}"))
                .call()
                .map_err(error)?
                .into_json()
                .map_err(|e| Error::Other(format!("gist list: {e}")))?;
            if let Some(g) = list.iter().find(|g| g.files.contains_key(marker)) {
                return Ok(Some(g.id.clone()));
            }
            if list.len() < 100 {
                break;
            }
        }
        Ok(None)
    }

    fn create(&self, description: &str, files: &Files) -> Result<String, Error> {
        let body = serde_json::json!({
            "description": description,
            "public": false,
            "files": files.iter().map(|(k, v)| (k.clone(), serde_json::json!({ "content": v }))).collect::<serde_json::Map<_, _>>(),
        });
        let g: Gist = self.req("POST", "/gists").send_json(body).map_err(error)?.into_json().map_err(|e| Error::Other(e.to_string()))?;
        Ok(g.id)
    }

    fn files(&self, id: &str) -> Result<Files, Error> {
        let g: Gist =
            self.req("GET", &format!("/gists/{id}")).call().map_err(error)?.into_json().map_err(|e| Error::Other(e.to_string()))?;
        let mut out = Files::new();
        for (name, f) in g.files {
            // The API holds back files over 1 MB: those come from raw_url.
            let text = match (f.truncated, f.raw_url, f.content) {
                (Some(true), Some(url), _) => self.req("GET", &url).call().map_err(error)?.into_string().map_err(|e| Error::Other(e.to_string()))?,
                (_, _, Some(c)) => c,
                _ => continue,
            };
            out.insert(name, text);
        }
        Ok(out)
    }

    fn update(&self, id: &str, files: &Files) -> Result<(), Error> {
        let body = serde_json::json!({
            "files": files.iter().map(|(k, v)| (k.clone(), serde_json::json!({ "content": v }))).collect::<serde_json::Map<_, _>>(),
        });
        self.req("PATCH", &format!("/gists/{id}")).send_json(body).map_err(error)?;
        Ok(())
    }
}

/// A link saved on the console: the token and the gist found or made for
/// it.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Link {
    pub token: String,
    #[serde(default)]
    pub login: String,
    #[serde(default)]
    pub gist: Option<String>,
}
