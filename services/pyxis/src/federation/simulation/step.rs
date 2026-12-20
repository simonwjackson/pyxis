//! Running one generated step: an operation, a scheduled round or pass, or a fault.

use super::gen::Step;
use super::world::World;

fn copy_dir(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// Files under a core's media folder whose name matches `pick`.
fn media_files(dir: &std::path::Path, pick: &dyn Fn(&str) -> bool) -> Vec<std::path::PathBuf> {
    fn walk(
        path: &std::path::Path,
        pick: &dyn Fn(&str) -> bool,
        out: &mut Vec<std::path::PathBuf>,
    ) {
        let mut entries: Vec<_> = std::fs::read_dir(path)
            .into_iter()
            .flatten()
            .flatten()
            .collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let p = entry.path();
            if p.is_dir() {
                walk(&p, pick, out);
            } else if pick(&entry.file_name().to_string_lossy()) {
                out.push(p);
            }
        }
    }
    let mut out = Vec::new();
    walk(&dir.join("media"), pick, &mut out);
    out
}

/// Flip bytes in place, at the same length, as disk corruption would.
fn corrupt(path: &std::path::Path) -> bool {
    let Ok(mut bytes) = std::fs::read(path) else {
        return false;
    };
    if bytes.is_empty() {
        return false;
    }
    for byte in bytes.iter_mut().step_by(97) {
        *byte = !*byte;
    }
    std::fs::write(path, bytes).is_ok()
}

impl World {
    fn core_index(&self, core: u8) -> usize {
        core as usize % self.cores.len()
    }

    /// Run one step. Returns false when the step did nothing in this world state.
    pub(super) async fn run_step(&mut self, step: &Step) {
        self.refresh_wire();
        match step {
            Step::Listen { client, kind } => self.op_listen(*client, *kind),
            Step::AlbumAdd {
                core,
                account,
                external,
            } => self.op_album_add(*core, *account, *external),
            Step::AlbumTags {
                core,
                account,
                album,
                add,
            } => self.op_album_tags(*core, *account, *album, *add),
            Step::AlbumRemove {
                core,
                account,
                album,
            } => self.op_album_remove(*core, *account, *album),
            Step::PlaylistCreate { core, account } => self.op_playlist_create(*core, *account),
            Step::PlaylistAppend {
                core,
                account,
                playlist,
                repeat,
            } => self.op_playlist_append(*core, *account, *playlist, *repeat),
            Step::PlaylistReplay {
                core,
                account,
                append,
            } => self.op_playlist_replay(*core, *account, *append),
            Step::Bookmark {
                core,
                account,
                track,
                add,
            } => self.op_bookmark(*core, *account, *track, *add),
            Step::Settings { core, account } => self.op_settings(*core, *account),
            Step::DeviceContinue { client, core } => {
                self.op_device_continue(*client, *core);
            }
            Step::DeviceRevoke { core, client } => self.op_device_revoke(*core, *client),
            Step::Rebind { client, core } => self.op_rebind(*client, *core),
            Step::SessionCreate { client } => self.op_session_create(*client),
            Step::SessionCommand {
                client,
                session,
                command,
            } => self.op_session_command(*client, *session, *command),
            Step::Handoff {
                client,
                source,
                target,
            } => self.op_handoff(*client, *source, *target),
            Step::HandoffCancel {
                client,
                source,
                target,
            } => self.op_handoff_cancel(*client, *source, *target),
            Step::SessionContinue { client, view } => self.op_session_continue(*client, *view),
            Step::StrandedContinue { client } => self.op_stranded_continue(*client),
            Step::SessionRetire { client, session } => self.op_session_retire(*client, *session),
            Step::SleepTimer { client, session } => self.op_sleep(*client, *session),
            Step::MediaPublish {
                core,
                account,
                track,
            } => self.op_media_publish(*core, *account, *track),
            Step::MediaWithdraw { account, file, .. } => {
                self.op_media_permit(*account, *file, false).await
            }
            Step::MediaGrant { account, file, .. } => {
                self.op_media_permit(*account, *file, true).await
            }
            Step::Remove {
                core,
                account,
                target,
            } => self.op_remove(*core, *account, *target).await,
            Step::Repair { core, account } => self.op_repair(*core, *account).await,
            Step::Resolve {
                core,
                account,
                pick,
            } => self.op_resolve(*core, *account, *pick),
            Step::Readiness { core, account } => {
                self.op_readiness(*core, *account).await;
            }
            Step::RetireCore { core } => self.op_retire(*core).await,
            Step::AliasMerge {
                a,
                b,
                account,
                retire,
            } => self.op_alias_merge(*a, *b, *account, *retire).await,
            Step::ProviderFails {
                core,
                account,
                track,
            } => self.op_provider_fails(*core, *account, *track).await,
            other => self.run_fault(other).await,
        }
        self.reap();
        self.net.settle().await;
    }

    /// Run one scheduling step or fault.
    async fn run_fault(&mut self, step: &Step) {
        match step {
            Step::Round { from, to } => {
                let (f, t) = (self.core_index(*from), self.core_index(*to));
                self.round(f, t).await;
            }
            Step::Gossip => self.gossip().await,
            Step::MediaPass { core } => {
                let c = self.core_index(*core);
                self.cores[c].export();
                self.cores[c].media_pass().await;
                self.net.settle().await;
                self.reap();
            }
            Step::Partition { a, b } => {
                let (a, b) = (
                    self.node(self.core_index(*a)),
                    self.node(self.core_index(*b)),
                );
                self.net.partition(a, b, true);
            }
            Step::Heal { a, b } => {
                let (a, b) = (
                    self.node(self.core_index(*a)),
                    self.node(self.core_index(*b)),
                );
                self.net.partition(a, b, false);
            }
            Step::HealAll => self.net.heal_all(),
            Step::FaultyRound { from, to, faults } => {
                let (f, t) = (self.core_index(*from), self.core_index(*to));
                self.net
                    .plan(self.node(f), self.node(t), (**faults).clone());
                self.round(f, t).await;
                self.net.clear_plans();
            }
            Step::FaultyMedia { core, faults } => {
                let c = self.core_index(*core);
                for peer in 0..self.cores.len() {
                    if peer != c {
                        self.net
                            .plan(self.node(c), self.node(peer), (**faults).clone());
                    }
                }
                self.cores[c].media_pass().await;
                self.net.settle().await;
                self.net.clear_plans();
                self.reap();
            }
            Step::Skew { core, millis } => {
                self.cores[self.core_index(*core)].ambient.set_skew(*millis)
            }
            Step::Advance { millis } => {
                self.clock.advance(*millis);
                self.run_timers();
            }
            Step::Crash { core, after } => self.cores[self.core_index(*core)]
                .ambient
                .arm_crash(u32::from(*after)),
            Step::CrashNow { core } => {
                let c = self.core_index(*core);
                let net = self.net.clone();
                self.cores[c].crash(&net);
            }
            Step::Reopen { core } => {
                let c = self.core_index(*core);
                self.oracle.dirty.insert(c);
                self.reopen(c);
            }
            Step::Snapshot { core } => {
                let c = self.core_index(*core);
                let to = self.root.path().join(format!("snapshot-c{c}"));
                let _ = std::fs::remove_dir_all(&to);
                if copy_dir(&self.cores[c].dir, &to).is_ok() {
                    self.snapshots.insert(c, (to, self.step));
                }
            }
            Step::RestoreStale { core } => self.restore_stale(self.core_index(*core)),
            Step::CorruptPartial { core } => {
                let c = self.core_index(*core);
                for path in media_files(&self.cores[c].dir, &|n| n.ends_with(".partial")) {
                    corrupt(&path);
                }
            }
            Step::CorruptHolder { core } => {
                let c = self.core_index(*core);
                if let Some(path) =
                    media_files(&self.cores[c].dir, &|n| n.starts_with("mirror-")).first()
                {
                    if corrupt(path) {
                        self.oracle.corrupted.insert(path.clone());
                        self.oracle.dirty.insert(c);
                    }
                }
            }
            Step::Destroy { core } => self.op_destroy(*core),
            _ => unreachable!("an operation is run by run_step"),
        }
    }

    /// A stale peer rejoins from an old copy of its disk: same node key, old state.
    fn restore_stale(&mut self, c: usize) {
        if self.cores[c].gone {
            return;
        }
        let Some((snapshot, taken)) = self.snapshots.get(&c).cloned() else {
            return;
        };
        let net = self.net.clone();
        self.cores[c].crash(&net);
        let dir = self.cores[c].dir.clone();
        let _ = std::fs::remove_dir_all(&dir);
        if copy_dir(&snapshot, &dir).is_ok() {
            self.oracle.restored.insert(c);
            self.oracle.rollbacks.push((c, taken, self.step));
            self.oracle.dirty.insert(c);
            self.reopen(c);
        }
    }
}
