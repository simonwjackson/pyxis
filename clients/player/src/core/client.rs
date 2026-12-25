use super::cores::Cores;
use super::wire::*;
use reqwest::{redirect::Policy, Url};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::time::Duration;

pub(super) const CONTRACT: &str = "pyxis-rpc-v4";
const NAME: &str = "Pyxis player (asama)";

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Error {
    /// No answer: nothing at the address, or no core of the account is up.
    Unreachable,
    Timeout,
    /// The core answered that it cannot do this now (no speaker answered it, a plugin is
    /// restarting). The connection is fine, so no other core is tried.
    Unavailable,
    AuthRequired,
    PairingRequired,
    Rejected,
    ExpiredCode,
    InvalidCode,
    Defect,
    Storage,
    Address,
    NoSources,
    Unsupported,
    /// Another device changed the setting first; read it again and retry.
    Changed,
    Session(&'static str),
}

impl Error {
    /// The same request may work when sent again: no answer came, or the core said so.
    pub fn transient(self) -> bool {
        matches!(
            self,
            Error::Unreachable | Error::Timeout | Error::Unavailable
        )
    }
}

/// A conflict carries a failure, or (account.settings.set) the settings that won.
#[derive(Deserialize)]
#[serde(untagged)]
enum Conflict {
    Failure(Failure),
    Changed(serde::de::IgnoredAny),
}

type Result<T> = std::result::Result<T, Error>;

#[derive(Serialize)]
struct Request<P> {
    _tag: &'static str,
    payload: P,
}

#[derive(Deserialize)]
struct Response<T> {
    _tag: String,
    outcome: Outcome<T>,
}

#[derive(Deserialize)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
enum Outcome<T> {
    Ready(T),
    Dispatched,
    UnknownTarget,
    SourceUnreachable,
    TargetUnreachable,
    TargetBusy,
    SameSession,
    OutputUnsupported,
    Unreachable,
    Busy,
    HostOnly,
    Applied(T),
    NotHost,
    NotDevice,
    UnknownSession,
    Conflict(Conflict),
    Unavailable(Failure),
    Rejected(Failure),
    Invalid(Failure),
    InvalidCode,
    Expired,
    PairingRequired,
    NoSources,
    Unsupported,
}

impl<T> Outcome<T> {
    /// The failure code the core gave, for the log; empty for an outcome without one.
    fn code(&self) -> String {
        match self {
            Outcome::Conflict(Conflict::Failure(f))
            | Outcome::Rejected(f)
            | Outcome::Invalid(f)
            | Outcome::Unavailable(f) => f.code.clone(),
            _ => String::new(),
        }
    }
}

impl<T> Response<T> {
    fn resolve(self, tag: &str) -> Result<T> {
        if self._tag != tag
            && !(self._tag == "rpc.failure" && matches!(self.outcome, Outcome::Rejected(_)))
        {
            return Err(Error::Defect);
        }
        match self.outcome {
            Outcome::Dispatched => Err(Error::Defect),
            Outcome::UnknownSession => Err(Error::Session("This session no longer exists.")),
            Outcome::UnknownTarget => Err(Error::Session("The destination session no longer exists.")),
            Outcome::SourceUnreachable => Err(Error::Session("The source device is offline.")),
            Outcome::TargetUnreachable | Outcome::Unreachable => Err(Error::Session("The destination is offline.")),
            Outcome::TargetBusy => Err(Error::Session("The destination already has a queue. Clear it before moving music.")),
            Outcome::SameSession => Err(Error::Session("Choose a different destination.")),
            Outcome::OutputUnsupported => Err(Error::Session("The core cannot move a queue to or from a speaker. Control the speaker and choose Play instead.")),
            Outcome::Busy => Err(Error::Session("The player is busy. Try again.")),
            Outcome::HostOnly => Err(Error::Session("Only the player can send that command.")),
            Outcome::NotHost | Outcome::NotDevice => Err(Error::Rejected),
            Outcome::Ready(value) | Outcome::Applied(value) => Ok(value),
            Outcome::PairingRequired => Err(Error::PairingRequired),
            Outcome::InvalidCode => Err(Error::InvalidCode),
            Outcome::Expired => Err(Error::ExpiredCode),
            Outcome::NoSources => Err(Error::NoSources),
            Outcome::Unsupported => Err(Error::Unsupported),
            // account.settings.set answers a stale revision with the current settings.
            Outcome::Conflict(Conflict::Changed(_)) => Err(Error::Changed),
            Outcome::Conflict(Conflict::Failure(f))
            | Outcome::Rejected(f)
            | Outcome::Invalid(f)
            | Outcome::Unavailable(f) => Err(match f.code.as_str() {
                "auth.required" | "auth.invalidToken" => Error::AuthRequired,
                "output.rendererOwnershipLost" => Error::Session("Another app controls this speaker. Choose Play to take over."),
                "contract.mismatch" => Error::Defect,
                "device.invalidName" => Error::Session("A name has 1 to 80 characters."),
                _ if f.retryable => Error::Unavailable,
                _ => Error::Rejected,
            }),
        }
    }
}

#[derive(Clone)]
pub struct Client {
    pub device_name: String,
    pub(super) http: reqwest::Client,
    /// The cores of the account and the one in use, shared by every clone (PD14).
    pub(super) cores: Cores,
    pub(super) token: Option<String>,
    pub(super) device_id: Option<String>,
    /// Where the core list is kept; `None` for a probe or a client pinned to one core.
    pub(super) device: Option<super::Device>,
    /// A pinned client talks to one core and never switches (a probe, or a command to
    /// the core that hosts a session).
    pub(super) pinned: bool,
    /// Overrides every request deadline (probes answer fast or count as down).
    pub(super) limit: Option<Duration>,
}

impl Client {
    #[cfg(test)]
    pub(super) fn new(address: &str, token: Option<String>) -> Result<Self> {
        let url = super::cores::origin(address).ok_or(Error::Address)?;
        Self::over(Cores::new(&url, Vec::new()), token)
    }

    /// A client of these cores, starting with the one `cores` names as current.
    pub(super) fn over(cores: Cores, token: Option<String>) -> Result<Self> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .connect_timeout(Duration::from_secs(5))
            .redirect(Policy::none())
            .build()
            .map_err(|_| Error::Defect)?;
        Ok(Self {
            http,
            cores,
            token,
            device_id: None,
            device_name: NAME.into(),
            device: None,
            pinned: false,
            limit: None,
        })
    }

    /// The origin of the core in use, such as `https://pyxis.example/`.
    pub(super) fn base(&self) -> Url {
        Url::parse(&self.cores.url()).expect("a core URL is a checked origin")
    }

    /// The cores this client knows and the one in use, for the screen.
    pub fn cores(&self) -> &Cores {
        &self.cores
    }

    pub(super) async fn call<T: DeserializeOwned>(
        &self,
        tag: &'static str,
        payload: impl Serialize,
    ) -> Result<T> {
        let response = self.request(tag, payload).await?;
        let code = response.outcome.code();
        response
            .resolve(tag)
            .inspect_err(|error| tracing::warn!(tag, ?error, code, "RPC refused"))
    }
    pub(super) async fn dispatch(&self, payload: impl Serialize) -> Result<()> {
        let tag = "session.command.send";
        let response: Response<serde::de::IgnoredAny> = self.request(tag, payload).await?;
        if response._tag == tag && matches!(response.outcome, Outcome::Dispatched) {
            return Ok(());
        }
        response.resolve(tag).and(Err(Error::Defect))
    }
    /// One request to the core in use. When it never reached that core (no connection, or
    /// a gateway in front of it answered that the core is down), the client switches to
    /// another core of the account and sends it there once. A timeout is not resent, since
    /// the core may have acted on it; the next request goes to another core if this one is
    /// down.
    async fn request<T: DeserializeOwned>(
        &self,
        tag: &'static str,
        payload: impl Serialize,
    ) -> Result<Response<T>> {
        let body =
            serde_json::to_value(Request { _tag: tag, payload }).map_err(|_| Error::Defect)?;
        let url = self.cores.url();
        match self.post(&url, tag, &body).await {
            Err(Sent::Missed) if !self.pinned => match self.fail_over(&url, false).await {
                Some(next) => self.post(&next, tag, &body).await.map_err(Sent::error),
                None => Err(Error::Unreachable),
            },
            Err(Sent::Timeout) if !self.pinned => {
                let check = self.clone();
                tokio::spawn(async move { check.fail_over(&url, true).await });
                Err(Error::Timeout)
            }
            result => result.map_err(Sent::error),
        }
    }
    async fn post<T: DeserializeOwned>(
        &self,
        base: &str,
        tag: &'static str,
        body: &serde_json::Value,
    ) -> std::result::Result<Response<T>, Sent> {
        let mut req = self
            .http
            .post(format!("{base}/rpc"))
            .timeout(self.limit.unwrap_or_else(|| deadline(tag)))
            .header("x-pyxis-contract", CONTRACT)
            .json(body);
        if let Some(token) = &self.token {
            if tag != "system.status.get" {
                req = req.bearer_auth(token);
            }
        }
        let started = std::time::Instant::now();
        let response = req.send().await.map_err(|e| {
            tracing::warn!(tag, base, timeout = e.is_timeout(), "RPC transport failed");
            if e.is_connect() {
                Sent::Missed
            } else if e.is_timeout() {
                Sent::Timeout
            } else {
                Sent::Failed(network_error(e))
            }
        })?;
        tracing::debug!(
            tag,
            base,
            status = response.status().as_u16(),
            ms = started.elapsed().as_millis() as u64,
            "RPC response"
        );
        match response.status().as_u16() {
            200 => response
                .json::<Response<T>>()
                .await
                .map_err(|e| Sent::Failed(network_error(e))),
            401 => Err(Sent::Failed(Error::AuthRequired)),
            403 => Err(Sent::Failed(Error::Rejected)),
            // A gateway (the tailnet sidecar) answers for a core that is not running: 502 and
            // 503 never reached it. A 504 may have, after the core began work: a timeout.
            502 | 503 => Err(Sent::Missed),
            504 => Err(Sent::Timeout),
            500..=599 => Err(Sent::Failed(Error::Unavailable)),
            _ => Err(Sent::Failed(Error::Defect)),
        }
    }

    pub(super) async fn status(&self) -> Result<Status> {
        let status: Status = self.call("system.status.get", Empty {}).await?;
        if status.contract_id != CONTRACT {
            return Err(Error::Defect);
        }
        Ok(status)
    }

    pub(super) async fn sign_in(&mut self, code: Option<&str>) -> Result<()> {
        self.status().await?;
        if self.token.is_some() {
            self.call::<serde::de::IgnoredAny>("account.settings.get", Empty {})
                .await?;
        } else {
            let tag = if code.is_some() {
                "auth.device.pair"
            } else {
                "auth.device.claim"
            };
            let grant: Grant = self.call(tag, Claim { name: NAME, code }).await?;
            self.token = Some(grant.bearer_token);
            self.device_id = Some(grant.device.id);
            if let Some(name) = grant.device.name {
                self.device_name = name;
            }
        }
        Ok(())
    }

    // albums.list has no cursor. albums.query returns the same complete tracks in pages.
    pub async fn albums(&self) -> Result<Vec<Album>> {
        let mut albums = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let query = Query {
                limit: 100,
                cursor: cursor.as_deref(),
            };
            let page: Page = self.call("library.albums.query", query).await?;
            albums.extend(page.albums);
            if page.cursor.is_none() {
                return Ok(albums);
            }
            if page.cursor == cursor {
                return Err(Error::Defect);
            }
            cursor = page.cursor;
        }
    }

    pub async fn shelves(&self) -> Result<Vec<Shelf>> {
        self.call("library.shelves.list", Empty {}).await
    }

    pub async fn listens(&self) -> Result<Vec<Event>> {
        let mut events = Vec::new();
        let mut cursor = None;
        // Recent history only. A continuation can contain the rest of the same day.
        while events.len() < 100 {
            let request = JournalRequest {
                kinds: ["trackPlayed"],
                cursor: cursor.as_deref(),
                limit: 50,
            };
            let page: Journal = self.call("listen.journal.list", request).await?;
            if page.events.is_empty() {
                break;
            }
            events.extend(page.events);
            if page.next_cursor.is_none() {
                break;
            }
            if cursor == page.next_cursor {
                return Err(Error::Defect);
            }
            cursor = page.next_cursor;
        }
        Ok(events)
    }

    pub async fn stations(&self) -> Result<Stations> {
        self.call("source.station.list", Empty {}).await
    }
}

/// The core's own plugin call timeout (`HostPolicy::call_timeout`): one provider call may
/// take this long before the core gives up on it.
const PLUGIN_CALL: Duration = Duration::from_secs(30);
/// Room for the core's own work and the network around one answer.
const MARGIN: Duration = Duration::from_secs(2);

/// How long one RPC may take, from what the core promises for it. Reads of the core's own
/// state get 20 s, which covers a cold library page (12.7 s measured on asama). A provider
/// read waits for one plugin call. A search waits for its own deadline, after which the
/// core may still finish the provider call already asked.
pub(super) fn deadline(tag: &str) -> Duration {
    match tag {
        "source.search.run" => super::source::SEARCH_DEADLINE + PLUGIN_CALL + MARGIN,
        tag if tag.starts_with("source.") => PLUGIN_CALL + MARGIN,
        _ => Duration::from_secs(20),
    }
}

/// How one send went, before the answer is read.
enum Sent {
    /// It never reached the core: safe to send to another one.
    Missed,
    Timeout,
    Failed(Error),
}

impl Sent {
    fn error(self) -> Error {
        match self {
            Sent::Missed => Error::Unreachable,
            Sent::Timeout => Error::Timeout,
            Sent::Failed(e) => e,
        }
    }
}

fn network_error(error: reqwest::Error) -> Error {
    if error.is_timeout() {
        Error::Timeout
    } else if error.is_decode() || error.is_builder() {
        Error::Defect
    } else {
        Error::Unreachable
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod remote_tests;

#[cfg(test)]
mod media_tests;
