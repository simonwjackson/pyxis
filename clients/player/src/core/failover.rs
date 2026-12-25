//! Choosing a core of the account, and switching when the one in use goes away (PD14).
//!
//! A probe asks one core for its status and, with the device token, for the account's
//! cores (`account.cores.list`). A core that answers both is healthy, and its list
//! refreshes what this device knows. A core that answers but refuses the token does not
//! know this device. Probes run at once; the first healthy core in trial order wins.
use super::cores::{self, Cores, Known};
use super::wire::Empty;
use super::{Client, Error};
use futures_util::future::join_all;
use serde::Deserialize;
use std::time::Duration;

/// A probe answers in this time or the core counts as down.
const PROBE: Duration = Duration::from_secs(5);

/// How often a player away from its first core checks whether that core is back (PD16).
pub const RETURN_EVERY: Duration = Duration::from_secs(30);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Listed {
    node_id: Option<String>,
    label: String,
    api_url: Option<String>,
}

#[derive(Debug)]
pub(super) enum Probe {
    /// Answers with this token; the cores it lists (empty for a core that cannot list).
    Healthy(Vec<Known>),
    /// Answers, but does not accept this device's token.
    Refused,
    Down,
}

/// What [`Client::choose`] found.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Choice {
    Use(String),
    /// No core accepted the token; this listed core answered and refused it.
    Refused(String),
    Down,
}

/// What a probe may send to one core (D155).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Trust {
    /// The device token: a listed https URL (TLS names the host), or the core in use
    /// when the account gave no node id for it (a core without federation).
    Token,
    /// The token only after the core proves this node id: a listed plain-http URL, the
    /// core in use included, so it proves itself again on every start.
    Prove(String),
    /// Never the token: a core no listing named, or another plain-http one with no node
    /// id.
    NoToken,
}

/// The trust for `known`: `listed` says the account named it, `current` is the core in
/// use. Pure, so the rule is tested alone.
pub(super) fn trust(known: &Known, listed: bool, current: &str) -> Trust {
    if !listed {
        return Trust::NoToken;
    }
    if known.url.starts_with("https://") {
        return Trust::Token;
    }
    match &known.node_id {
        Some(node) => Trust::Prove(node.clone()),
        None if known.url == current => Trust::Token,
        None => Trust::NoToken,
    }
}

/// The core to use from `order` and what each probe said: the first healthy one, else
/// the first listed core that refused the token. Pure, so the rule is tested alone.
pub(super) fn pick(order: &[Known], probes: &[Probe], listed: &[Known], skip: &str) -> Choice {
    let healthy = order
        .iter()
        .zip(probes)
        .find(|(k, p)| k.url != skip && matches!(p, Probe::Healthy(_)));
    if let Some((k, _)) = healthy {
        return Choice::Use(k.url.clone());
    }
    // Pairing needs a code made on that core, so even this host's unlisted default core
    // may be offered; a core the account listed comes first.
    let refused = |listed_only: bool| {
        order.iter().zip(probes).find(|(k, p)| {
            matches!(p, Probe::Refused) && (!listed_only || listed.iter().any(|l| l.url == k.url))
        })
    };
    refused(true)
        .or_else(|| refused(false))
        .map_or(Choice::Down, |(k, _)| Choice::Refused(k.url.clone()))
}

impl Client {
    /// A client that talks to `url` only, without the token.
    fn anonymous_at(&self, url: &str) -> Client {
        Client {
            cores: Cores::new(url, Vec::new()),
            device: None,
            pinned: true,
            token: None,
            ..self.clone()
        }
    }

    /// The one way to a client that carries this device's token to `url` (D155): the
    /// trust table for the cores this device knows decides, and a plain-http core proves
    /// its listed node id to a fresh nonce first. `None`: no token may go there. Nothing
    /// else attaches the bearer to a new URL (a guard test holds every file to that).
    pub(super) async fn authorized_at(&self, url: &str) -> Option<Client> {
        let now = self.cores.current();
        let trusted = now
            .known
            .iter()
            .find(|k| k.url == url)
            .map_or(Trust::NoToken, |k| trust(k, true, &now.url));
        let mut anonymous = self.anonymous_at(url);
        anonymous.limit = Some(PROBE);
        let allowed = match &trusted {
            Trust::Token => true,
            Trust::Prove(node) => anonymous.proves(node).await,
            Trust::NoToken => false,
        };
        allowed.then(|| Client {
            token: self.token.clone(),
            limit: None,
            ..anonymous
        })
    }

    /// A client for the core that hosts a session view (PD15), through
    /// [`Self::authorized_at`].
    pub async fn session_core(&self, node: &str) -> Result<Client, Error> {
        const GONE: Error =
            Error::Session("The core that runs this session cannot be reached now.");
        let url = self.cores.url_of(node).ok_or(GONE)?;
        self.authorized_at(&url).await.ok_or(GONE)
    }

    /// The token goes only where [`Self::authorized_at`] allows. Without it, whatever
    /// listens there learns nothing, and a core that answers `auth.required` is offered
    /// for pairing, never used.
    async fn probe(&self, url: &str) -> Probe {
        let mut probe = self.anonymous_at(url);
        probe.limit = Some(PROBE);
        if probe.status().await.is_err() {
            return Probe::Down;
        }
        let authorized = self.authorized_at(url).await;
        if let Some(mut authorized) = authorized {
            authorized.limit = Some(PROBE);
            probe = authorized;
        } else {
            let asked: Result<serde::de::IgnoredAny, Error> =
                probe.call("account.cores.list", Empty {}).await;
            return match asked {
                Err(Error::AuthRequired) | Ok(_) => Probe::Refused,
                Err(_) => Probe::Down,
            };
        }
        let listed: Result<Vec<Listed>, Error> = probe.call("account.cores.list", Empty {}).await;
        match listed {
            Ok(listed) => Probe::Healthy(
                listed
                    .into_iter()
                    .filter_map(|l| {
                        Some(Known {
                            url: cores::origin(&l.api_url?)?,
                            label: l.label,
                            node_id: l.node_id,
                        })
                    })
                    .collect(),
            ),
            Err(Error::AuthRequired) => Probe::Refused,
            // A core that predates the listing still serves this device.
            Err(Error::Rejected | Error::Defect) => match probe
                .call::<serde::de::IgnoredAny>("account.settings.get", Empty {})
                .await
            {
                Ok(_) => Probe::Healthy(Vec::new()),
                Err(Error::AuthRequired) => Probe::Refused,
                Err(_) => Probe::Down,
            },
            Err(_) => Probe::Down,
        }
    }

    /// Probe every known core and use the first healthy one in trial order, skipping
    /// `skip` (the core that just failed) unless no other is healthy.
    async fn select(&self, skip: &str) -> Choice {
        let now = self.cores.current();
        let order = cores::trial_order(&now.known, &self.cores.local);
        let probes = join_all(order.iter().map(|k| self.probe(&k.url))).await;
        let mut choice = pick(&order, &probes, &now.known, skip);
        if choice == Choice::Down && !skip.is_empty() {
            choice = pick(&order, &probes, &now.known, "");
        }
        if let Choice::Use(url) = &choice {
            let listed = order
                .iter()
                .zip(probes)
                .find_map(|(k, p)| match p {
                    Probe::Healthy(list) if &k.url == url => Some(list),
                    _ => None,
                })
                .unwrap_or_default();
            self.adopt(url, listed);
        }
        choice
    }

    /// Use `url`, learn what it listed, and keep both on the device.
    fn adopt(&self, url: &str, listed: Vec<Known>) {
        let now = self.cores.current();
        let mut known = cores::merge(&now.known, listed);
        if !known.iter().any(|k| k.url == url) {
            known.push(Known::address(url));
        }
        if now.url != url {
            tracing::info!(from = %now.url, to = %url, "switched core");
        }
        self.cores.set(url, known.clone());
        if let Some(device) = &self.device {
            if let Err(error) = device.remember(self, url, &known) {
                tracing::warn!(?error, "could not keep the core list");
            }
        }
    }

    /// On start: the first healthy core in trial order (this host's core first).
    pub(super) async fn choose(&self) -> Choice {
        let _switching = self.cores.switching.lock().await;
        self.select("").await
    }

    /// The core at `failed` did not answer. Unless another request already switched,
    /// probe every core and switch to the first healthy one. With `only_if_down`, a
    /// `failed` core that still answers is kept (a slow answer is not a dead core).
    /// Returns the core to use, or `None` when none answers.
    // Boxed with an explicit Send: a request calls this, and it sends requests.
    pub(super) fn fail_over<'a>(
        &'a self,
        failed: &'a str,
        only_if_down: bool,
    ) -> futures_util::future::BoxFuture<'a, Option<String>> {
        Box::pin(async move {
            let _switching = self.cores.switching.lock().await;
            let now = self.cores.url();
            if now != failed {
                return Some(now);
            }
            if only_if_down && matches!(self.probe(failed).await, Probe::Healthy(_)) {
                return Some(now);
            }
            match self.select(failed).await {
                Choice::Use(url) => Some(url),
                Choice::Refused(_) | Choice::Down => None,
            }
        })
    }

    /// Go back to a core that comes before the one in use in trial order (this host's
    /// core first) once it answers and accepts the token again (PD16). A switch is for
    /// while a core is down, not for good: on a remote core this device's own session,
    /// hosted here, is only a view, so the player would have no session of its own.
    /// Returns the core now in use when it switched; `None` at the first core, when no
    /// earlier core is healthy, or when another switch came first.
    pub async fn fail_back(&self) -> Option<String> {
        if self.pinned {
            return None;
        }
        let now = self.cores.current();
        let order = cores::trial_order(&now.known, &self.cores.local);
        let at = order.iter().position(|k| k.url == now.url)?;
        let earlier = &order[..at];
        if earlier.is_empty() {
            return None;
        }
        let probes = join_all(earlier.iter().map(|k| self.probe(&k.url))).await;
        let Choice::Use(url) = pick(earlier, &probes, &now.known, "") else {
            return None;
        };
        let listed = earlier
            .iter()
            .zip(probes)
            .find_map(|(k, p)| match p {
                Probe::Healthy(list) if k.url == url => Some(list),
                _ => None,
            })
            .unwrap_or_default();
        let _switching = self.cores.switching.lock().await;
        if self.cores.url() != now.url {
            return None;
        }
        self.adopt(&url, listed);
        Some(url)
    }

    /// Try [`Self::fail_back`] every `every` while `keep` holds; the app runs this for as
    /// long as it uses this client.
    pub async fn return_home(&self, every: Duration, keep: impl Fn() -> bool) {
        loop {
            tokio::time::sleep(every).await;
            if !keep() {
                return;
            }
            self.fail_back().await;
        }
    }

    /// Ask the core in use for the account's cores again and keep the answer.
    pub async fn refresh_cores(&self) {
        let url = self.cores.url();
        if let Probe::Healthy(listed) = self.probe(&url).await {
            let _switching = self.cores.switching.lock().await;
            if self.cores.url() == url {
                self.adopt(&url, listed);
            }
        }
    }
}

#[cfg(test)]
#[path = "failover_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "failover_live_tests.rs"]
mod live_tests;
