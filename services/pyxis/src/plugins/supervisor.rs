//! One supervisor thread per plugin process.
//!
//! The thread owns the child and its I/O workers. Calls are sequential in v1. A
//! timeout or malformed response kills that process, fails only that call, then restarts
//! the plugin with backoff. Three crashes inside the policy window quarantine it instead
//! of restart-looping forever.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;
use ulid::Ulid;

use super::host::PluginCandidate;
use super::protocol::{
    PluginCallOutcome, PluginCapability, PluginCapabilityCall, PluginHandshakeOutcome,
    PluginHandshakeRequest, PluginManifest, PluginRequest, PluginRequestEnvelope, PluginResponse,
    PluginResponseEnvelope, PluginValue, PLUGIN_PROTOCOL_VERSION,
};
use super::registry::{PluginInfo, PluginRegistry, PluginStatus};

#[derive(Debug, Clone)]
pub struct HostPolicy {
    pub handshake_timeout: Duration,
    pub call_timeout: Duration,
    pub restart_backoff: Duration,
    pub quarantine_after: usize,
    pub quarantine_window: Duration,
}

impl Default for HostPolicy {
    fn default() -> Self {
        HostPolicy {
            handshake_timeout: Duration::from_secs(5),
            call_timeout: Duration::from_secs(30),
            restart_backoff: Duration::from_secs(1),
            quarantine_after: 3,
            quarantine_window: Duration::from_secs(60),
        }
    }
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum PluginCallError {
    #[error("plugin '{plugin_id}' is unavailable: {reason}")]
    Unavailable { plugin_id: String, reason: String },
    #[error("plugin '{plugin_id}' does not declare capability '{capability}'")]
    CapabilityUnavailable {
        plugin_id: String,
        capability: String,
    },
    #[error("plugin '{plugin_id}' process exited during '{operation}'")]
    ProcessExited {
        plugin_id: String,
        operation: String,
    },
    #[error("plugin '{plugin_id}' timed out during '{operation}'")]
    Timeout {
        stalled: bool,
        plugin_id: String,
        operation: String,
    },
    #[error("plugin '{plugin_id}' returned an invalid response: {message}")]
    Protocol { plugin_id: String, message: String },
    #[error("plugin '{plugin_id}' rejected '{operation}': {code}: {message}")]
    Plugin {
        plugin_id: String,
        operation: String,
        code: String,
        message: String,
        retryable: bool,
    },
}

pub struct PluginInvocation {
    pub capability: PluginCapability,
    pub operation: String,
    pub input: Value,
    pub account_id: Option<String>,
    pub config: Option<Value>,
    pub timeout: Option<Duration>,
    pub(crate) download: Option<(std::path::PathBuf, crate::transfer::Progress)>,
    pub cancellation: Option<Arc<AtomicBool>>,
    /// The caller left: when the plugin is free for this call, skip it instead.
    pub abandoned: Option<Arc<AtomicBool>>,
}

pub enum SupervisorCommand {
    Call {
        invocation: Box<PluginInvocation>,
        reply: Sender<Result<Value, PluginCallError>>,
    },
    Shutdown,
}

pub struct StartedSupervisor {
    pub id: String,
    pub commands: Sender<SupervisorCommand>,
}

pub enum StartOutcome {
    Started(StartedSupervisor),
    Refused(PluginInfo),
}

const MAX_PROTOCOL_LINE_BYTES: usize = 1024 * 1024;

enum ProcessOutput {
    Line(String),
    TooLarge,
}

struct RunningPlugin {
    child: Child,
    stdin: Sender<PluginRequestEnvelope>,
    output: Receiver<ProcessOutput>,
    manifest: PluginManifest,
}

#[derive(Debug)]
struct StartFailure {
    manifest: Option<Box<PluginManifest>>,
    reason: String,
}

pub fn start(
    candidate: PluginCandidate,
    policy: HostPolicy,
    registry: PluginRegistry,
) -> StartOutcome {
    let running = match spawn_and_handshake(&candidate, policy.handshake_timeout) {
        Ok(running) => running,
        Err(failure) => {
            let mut info = failure
                .manifest
                .as_deref()
                .map(|manifest| PluginInfo::from_manifest(manifest, PluginStatus::Refused))
                .unwrap_or_else(|| candidate.fallback_info(PluginStatus::Refused));
            info.reason = Some(failure.reason);
            return StartOutcome::Refused(info);
        }
    };

    let id = running.manifest.id.clone();
    registry.upsert(PluginInfo::from_manifest(
        &running.manifest,
        PluginStatus::Live,
    ));
    let (commands, receiver) = mpsc::channel();
    let thread_id = id.clone();
    thread::Builder::new()
        .name(format!("pyxis-plugin-{thread_id}"))
        .spawn(move || supervise(candidate, policy, registry, receiver, running))
        .expect("start plugin supervisor thread");

    StartOutcome::Started(StartedSupervisor { id, commands })
}

fn supervise(
    candidate: PluginCandidate,
    policy: HostPolicy,
    registry: PluginRegistry,
    commands: Receiver<SupervisorCommand>,
    initial: RunningPlugin,
) {
    let id = initial.manifest.id.clone();
    let mut running = initial;
    let mut failures = VecDeque::new();

    loop {
        match commands.recv_timeout(Duration::from_millis(10)) {
            Ok(SupervisorCommand::Shutdown) | Err(RecvTimeoutError::Disconnected) => {
                stop(&mut running);
                registry.set_status(&id, PluginStatus::Stopped, None);
                return;
            }
            Ok(SupervisorCommand::Call {
                mut invocation,
                reply,
            }) => {
                let timeout = invocation.timeout.unwrap_or(policy.call_timeout);
                let started = Instant::now();
                if invocation
                    .abandoned
                    .as_ref()
                    .is_some_and(|abandoned| abandoned.load(Ordering::SeqCst))
                {
                    tracing::debug!(plugin = %id, operation = %invocation.operation, "plugin call skipped: its caller left");
                    let _ = reply.send(Err(PluginCallError::Unavailable {
                        plugin_id: id.clone(),
                        reason: "the caller left before the plugin took the call".into(),
                    }));
                    continue;
                }
                let outcome = call_process(&mut running, &id, &mut invocation, timeout);
                tracing::debug!(
                    plugin = %id,
                    operation = %invocation.operation,
                    ms = started.elapsed().as_millis() as u64,
                    ok = outcome.is_ok(),
                    "plugin call ran"
                );
                let process_failed = matches!(
                    outcome,
                    Err(PluginCallError::ProcessExited { .. })
                        | Err(PluginCallError::Timeout { .. })
                        | Err(PluginCallError::Protocol { .. })
                );
                // Publish the dead-process state before waking the caller. Otherwise a
                // caller can receive ProcessExited, immediately inspect the registry, and
                // still see `live` for the process that just died.
                if process_failed {
                    registry.set_status(
                        &id,
                        PluginStatus::Restarting,
                        Some("plugin process failed during a call".into()),
                    );
                }
                let _ = reply.send(outcome);
                if process_failed
                    && !restart(
                        &candidate,
                        &policy,
                        &registry,
                        &id,
                        &mut running,
                        &mut failures,
                    )
                {
                    return;
                }
            }
            Err(RecvTimeoutError::Timeout) => match running.child.try_wait() {
                Ok(Some(status)) => {
                    let reason = format!("plugin process crashed with {status}");
                    if !restart_after_failure(
                        &candidate,
                        &policy,
                        &registry,
                        &id,
                        reason,
                        &mut running,
                        &mut failures,
                    ) {
                        return;
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    let reason = format!("could not inspect plugin process: {error}");
                    if !restart_after_failure(
                        &candidate,
                        &policy,
                        &registry,
                        &id,
                        reason,
                        &mut running,
                        &mut failures,
                    ) {
                        return;
                    }
                }
            },
        }
    }
}

fn restart(
    candidate: &PluginCandidate,
    policy: &HostPolicy,
    registry: &PluginRegistry,
    id: &str,
    running: &mut RunningPlugin,
    failures: &mut VecDeque<Instant>,
) -> bool {
    restart_after_failure(
        candidate,
        policy,
        registry,
        id,
        "plugin process failed during a call".into(),
        running,
        failures,
    )
}

#[allow(clippy::too_many_arguments)]
fn restart_after_failure(
    candidate: &PluginCandidate,
    policy: &HostPolicy,
    registry: &PluginRegistry,
    id: &str,
    reason: String,
    running: &mut RunningPlugin,
    failures: &mut VecDeque<Instant>,
) -> bool {
    stop(running);
    let now = Instant::now();
    failures.push_back(now);
    while failures
        .front()
        .is_some_and(|failure| now.duration_since(*failure) > policy.quarantine_window)
    {
        failures.pop_front();
    }
    if failures.len() >= policy.quarantine_after {
        registry.set_status(
            id,
            PluginStatus::Quarantined,
            Some(format!(
                "{reason}; {} crashes inside {:?}",
                failures.len(),
                policy.quarantine_window
            )),
        );
        return false;
    }

    registry.set_status(id, PluginStatus::Restarting, Some(reason));
    thread::sleep(policy.restart_backoff);

    loop {
        match spawn_and_handshake(candidate, policy.handshake_timeout) {
            Ok(next) if next.manifest.id == id => {
                *running = next;
                registry.set_status(id, PluginStatus::Live, None);
                return true;
            }
            Ok(mut next) => {
                let changed = next.manifest.id.clone();
                stop(&mut next);
                registry.set_status(
                    id,
                    PluginStatus::Refused,
                    Some(format!(
                        "plugin id changed from '{id}' to '{changed}' on restart"
                    )),
                );
                return false;
            }
            Err(failure) => {
                let now = Instant::now();
                failures.push_back(now);
                while failures
                    .front()
                    .is_some_and(|failure| now.duration_since(*failure) > policy.quarantine_window)
                {
                    failures.pop_front();
                }
                if failures.len() >= policy.quarantine_after {
                    registry.set_status(
                        id,
                        PluginStatus::Quarantined,
                        Some(format!(
                            "{}; {} crashes inside {:?}",
                            failure.reason,
                            failures.len(),
                            policy.quarantine_window
                        )),
                    );
                    return false;
                }
                registry.set_status(id, PluginStatus::Restarting, Some(failure.reason));
                thread::sleep(policy.restart_backoff);
            }
        }
    }
}

fn call_process(
    running: &mut RunningPlugin,
    plugin_id: &str,
    invocation: &mut PluginInvocation,
    timeout: Duration,
) -> Result<Value, PluginCallError> {
    if !running
        .manifest
        .capabilities
        .contains(&invocation.capability)
    {
        return Err(PluginCallError::CapabilityUnavailable {
            plugin_id: plugin_id.into(),
            capability: invocation.capability.as_str().into(),
        });
    }

    let id = Ulid::new().to_string();
    let envelope = PluginRequestEnvelope {
        id: id.clone(),
        request: PluginRequest::CapabilityCall(PluginCapabilityCall {
            capability: invocation.capability,
            operation: invocation.operation.clone(),
            input: PluginValue::from(invocation.input.clone()),
            account_id: invocation.account_id.clone(),
            config: invocation.config.clone().map(PluginValue::from),
        }),
    };
    if running.stdin.send(envelope).is_err() {
        return Err(PluginCallError::ProcessExited {
            plugin_id: plugin_id.into(),
            operation: invocation.operation.clone(),
        });
    }

    let deadline = Instant::now() + timeout;
    let line = loop {
        if invocation
            .cancellation
            .as_ref()
            .is_some_and(|cancellation| cancellation.load(Ordering::Relaxed))
        {
            let _ = running.child.kill();
            return Err(PluginCallError::Unavailable {
                plugin_id: plugin_id.into(),
                reason: "plugin call was cancelled during shutdown".into(),
            });
        }
        let now = Instant::now();
        let (deadline, stalled) = match &mut invocation.download {
            Some((path, watch)) => {
                if let Ok(metadata) = path.metadata() {
                    watch.observe(metadata.len());
                }
                (watch.deadline().into_std(), watch.stalled())
            }
            None => (deadline, false),
        };
        if now >= deadline {
            let _ = running.child.kill();
            return Err(PluginCallError::Timeout {
                stalled,
                plugin_id: plugin_id.into(),
                operation: invocation.operation.clone(),
            });
        }
        let wait = (deadline - now).min(Duration::from_millis(100));
        match running.output.recv_timeout(wait) {
            Ok(ProcessOutput::Line(line)) => break line,
            Ok(ProcessOutput::TooLarge) => {
                return Err(PluginCallError::Protocol {
                    plugin_id: plugin_id.into(),
                    message: format!(
                        "response exceeded {MAX_PROTOCOL_LINE_BYTES} byte protocol limit"
                    ),
                });
            }
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => {
                return Err(PluginCallError::ProcessExited {
                    plugin_id: plugin_id.into(),
                    operation: invocation.operation.clone(),
                });
            }
        }
    };
    let response: PluginResponseEnvelope =
        serde_json::from_str(&line).map_err(|error| PluginCallError::Protocol {
            plugin_id: plugin_id.into(),
            message: error.to_string(),
        })?;
    if response.id != id {
        return Err(PluginCallError::Protocol {
            plugin_id: plugin_id.into(),
            message: format!("expected response id '{id}', got '{}'", response.id),
        });
    }

    match response.response {
        PluginResponse::CapabilityCall(PluginCallOutcome::Ready(value)) => Ok(value.into()),
        PluginResponse::CapabilityCall(PluginCallOutcome::Unavailable(failure)) => {
            Err(PluginCallError::Plugin {
                plugin_id: plugin_id.into(),
                operation: invocation.operation.clone(),
                code: failure.code,
                message: failure.message,
                retryable: failure.retryable,
            })
        }
        PluginResponse::Handshake(_) => Err(PluginCallError::Protocol {
            plugin_id: plugin_id.into(),
            message: "received a handshake response for a capability call".into(),
        }),
    }
}

fn spawn_and_handshake(
    candidate: &PluginCandidate,
    timeout: Duration,
) -> Result<RunningPlugin, StartFailure> {
    let mut command = Command::new(&candidate.path);
    command
        .envs(&candidate.env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        // Plugin diagnostics gain a structured protocol later. Until then, discarding
        // stderr is safer than letting an untrusted process allocate unbounded log lines
        // or flood the service journal.
        .stderr(Stdio::null());
    let mut child = command.spawn().map_err(|error| StartFailure {
        manifest: None,
        reason: format!("could not start {}: {error}", candidate.path.display()),
    })?;
    // A child that stops reading can fill its pipe before the response timer starts.
    // Keep writes off the supervisor so it can still kill and reap that child.
    let stdin = request_writer(child.stdin.take().expect("piped stdin"));
    let stdout = child.stdout.take().expect("piped stdout");
    let (output_tx, output) = mpsc::channel();
    thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        loop {
            let mut line = String::new();
            let read = match (&mut reader)
                .take((MAX_PROTOCOL_LINE_BYTES + 1) as u64)
                .read_line(&mut line)
            {
                Ok(read) => read,
                Err(_) => break,
            };
            if read == 0 {
                break;
            }
            if read > MAX_PROTOCOL_LINE_BYTES || !line.ends_with('\n') {
                let _ = output_tx.send(ProcessOutput::TooLarge);
                break;
            }
            if output_tx.send(ProcessOutput::Line(line)).is_err() {
                break;
            }
        }
    });

    let id = Ulid::new().to_string();
    let request = PluginRequestEnvelope {
        id: id.clone(),
        request: PluginRequest::Handshake(PluginHandshakeRequest {
            protocol_version: PLUGIN_PROTOCOL_VERSION,
        }),
    };
    if let Err(error) = stdin.send(request) {
        let _ = child.kill();
        return Err(StartFailure {
            manifest: None,
            reason: format!("could not send handshake: {error}"),
        });
    }
    let line = match output.recv_timeout(timeout) {
        Ok(ProcessOutput::Line(line)) => line,
        Ok(ProcessOutput::TooLarge) => {
            let _ = child.kill();
            return Err(StartFailure {
                manifest: None,
                reason: format!("handshake exceeded {MAX_PROTOCOL_LINE_BYTES} byte protocol limit"),
            });
        }
        Err(error) => {
            let _ = child.kill();
            return Err(StartFailure {
                manifest: None,
                reason: format!("handshake did not complete: {error}"),
            });
        }
    };
    let response: PluginResponseEnvelope = match serde_json::from_str(&line) {
        Ok(response) => response,
        Err(error) => {
            let _ = child.kill();
            return Err(StartFailure {
                manifest: None,
                reason: format!("invalid handshake response: {error}"),
            });
        }
    };
    if response.id != id {
        let _ = child.kill();
        return Err(StartFailure {
            manifest: None,
            reason: format!(
                "handshake correlation id was '{}', expected '{id}'",
                response.id
            ),
        });
    }

    let manifest = match response.response {
        PluginResponse::Handshake(PluginHandshakeOutcome::Ready(manifest)) => manifest,
        PluginResponse::Handshake(PluginHandshakeOutcome::Rejected(failure)) => {
            let _ = child.kill();
            return Err(StartFailure {
                manifest: None,
                reason: format!("{}: {}", failure.code, failure.message),
            });
        }
        PluginResponse::CapabilityCall(_) => {
            let _ = child.kill();
            return Err(StartFailure {
                manifest: None,
                reason: "received capability response during handshake".into(),
            });
        }
    };
    if manifest.protocol_version != PLUGIN_PROTOCOL_VERSION {
        let _ = child.kill();
        return Err(StartFailure {
            reason: format!(
                "plugin protocol version {} does not match core version {}",
                manifest.protocol_version, PLUGIN_PROTOCOL_VERSION
            ),
            manifest: Some(Box::new(manifest)),
        });
    }

    Ok(RunningPlugin {
        child,
        stdin,
        output,
        manifest,
    })
}

fn request_writer(mut pipe: ChildStdin) -> Sender<PluginRequestEnvelope> {
    let (sender, requests) = mpsc::channel::<PluginRequestEnvelope>();
    thread::spawn(move || {
        for request in requests {
            if write_line(&mut pipe, &request).is_err() {
                break;
            }
        }
    });
    sender
}

fn write_line<T: serde::Serialize>(writer: &mut ChildStdin, value: &T) -> std::io::Result<()> {
    serde_json::to_writer(&mut *writer, value)?;
    writer.write_all(b"\n")?;
    writer.flush()
}

fn stop(running: &mut RunningPlugin) {
    let _ = running.child.kill();
    let _ = running.child.wait();
}
