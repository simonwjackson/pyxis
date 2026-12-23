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
    /// A client that talks to `url` only, with this device's token.
    pub fn at_core(&self, url: &str) -> Client {
        Client {
            cores: Cores::new(url, Vec::new()),
            device: None,
            pinned: true,
            ..self.clone()
        }
    }

    /// With `token` false (a core no listing named, such as this host's default port),
    /// the probe sends no bearer: whatever listens there learns nothing, and a core that
    /// answers `auth.required` is offered for pairing, never used.
    async fn probe(&self, url: &str, token: bool) -> Probe {
        let mut probe = self.at_core(url);
        probe.limit = Some(PROBE);
        if !token {
            probe.token = None;
        }
        if probe.status().await.is_err() {
            return Probe::Down;
        }
        if !token {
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
        let listed = |url: &str| now.known.iter().any(|k| k.url == url);
        let probes = join_all(order.iter().map(|k| self.probe(&k.url, listed(&k.url)))).await;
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
            if only_if_down && matches!(self.probe(failed, true).await, Probe::Healthy(_)) {
                return Some(now);
            }
            match self.select(failed).await {
                Choice::Use(url) => Some(url),
                Choice::Refused(_) | Choice::Down => None,
            }
        })
    }

    /// Ask the core in use for the account's cores again and keep the answer.
    pub async fn refresh_cores(&self) {
        let url = self.cores.url();
        if let Probe::Healthy(listed) = self.probe(&url, true).await {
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
