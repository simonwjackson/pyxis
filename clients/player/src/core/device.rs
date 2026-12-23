use super::cores::{self, Cores, Known};
use super::failover::Choice;
use super::{Client, Error};
use serde::{Deserialize, Serialize};
use std::{env, fs, io::ErrorKind, os::unix::fs::PermissionsExt, path::PathBuf};

#[derive(Serialize, Deserialize)]
struct Saved {
    name: Option<String>,
    /// The core used last. A file from before PD14 holds only this; the list is learned
    /// on first contact.
    address: String,
    token: Option<String>,
    device_id: Option<String>,
    /// Every core of the account this device knows, as the account listed them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    cores: Vec<Known>,
}

/// One read-modify-write of `device.json` at a time in this process: a switch of core
/// and a rename can save at once.
static FILE: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn lock() -> std::sync::MutexGuard<'static, ()> {
    FILE.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[derive(Clone)]
pub struct Device(PathBuf);

impl Device {
    pub fn local() -> Result<Self, Error> {
        let config = env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
            .ok_or(Error::Storage)?;
        Ok(Self::at(config))
    }

    pub(crate) fn at(config: PathBuf) -> Self {
        Self(config.join("pyxis-player/device.json"))
    }

    fn read(&self) -> Result<Option<Saved>, Error> {
        match fs::read(&self.0) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map(Some)
                .map_err(|_| Error::Storage),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(_) => Err(Error::Storage),
        }
    }

    fn save(&self, saved: &Saved) -> Result<(), Error> {
        let parent = self.0.parent().ok_or(Error::Storage)?;
        fs::create_dir_all(parent).map_err(|_| Error::Storage)?;
        let temp = tempfile::NamedTempFile::new_in(parent).map_err(|_| Error::Storage)?;
        temp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|_| Error::Storage)?;
        serde_json::to_writer(temp.as_file(), saved).map_err(|_| Error::Storage)?;
        temp.as_file().sync_all().map_err(|_| Error::Storage)?;
        temp.persist(&self.0).map_err(|_| Error::Storage)?;
        Ok(())
    }

    pub fn address(&self) -> Result<Option<String>, Error> {
        Ok(self.read()?.map(|s| s.address))
    }

    /// Every core this device knows, the last one used included.
    fn known(saved: &Saved) -> Vec<Known> {
        let mut known = saved.cores.clone();
        if let Some(url) = cores::origin(&saved.address) {
            if !known.iter().any(|k| k.url == url) {
                known.push(Known::address(&url));
            }
        }
        known
    }

    /// Open the saved device on any core of its account, or sign in at a typed address.
    ///
    /// With the saved address and no code, every known core is probed and the first that
    /// accepts the token is used, this host's core first (PD14). When none accepts it but
    /// a listed core answers, the saved address moves to that core and the device needs a
    /// pairing code there. A typed address that is not a known core, or any code, signs
    /// in at that address: the saved token first, then a claim or the pairing code.
    pub async fn connect(&self, address: &str, code: Option<&str>) -> Result<Client, Error> {
        let typed = cores::origin(address).ok_or(Error::Address)?;
        let saved = self.read()?;
        let known = saved.as_ref().map(Self::known).unwrap_or_default();
        let token = saved.as_ref().and_then(|s| s.token.clone());
        let ours = code.is_none() && token.is_some() && known.iter().any(|k| k.url == typed);
        let mut client = Client::over(Cores::new(&typed, known.clone()), token.clone())?;
        if let Some(name) = saved.as_ref().and_then(|s| s.name.clone()) {
            client.device_name = name;
        }
        client.device_id = saved.as_ref().and_then(|s| s.device_id.clone());
        client.device = Some(self.clone());
        if ours {
            return match client.choose().await {
                Choice::Use(_) => Ok(client),
                Choice::Refused(url) => {
                    self.move_to(&url)?;
                    Err(Error::PairingRequired)
                }
                Choice::Down => Err(Error::Unreachable),
            };
        }
        // A typed address the account never listed, or a pairing code: a new sign-in there.
        // The saved token never goes to an address it was not issued for or listed at.
        client.token = None;
        client.device_id = None;
        self.save(&Saved {
            address: typed.clone(),
            token: None,
            device_id: None,
            name: saved.as_ref().and_then(|s| s.name.clone()),
            cores: known.clone(),
        })?;
        // Pinned: a claim or a pairing code is for the typed core, never for a failover.
        client.pinned = true;
        let signed = client.sign_in(code).await;
        client.pinned = false;
        signed?;
        self.save(&Saved {
            address: typed,
            token: client.token.clone(),
            device_id: client.device_id.clone(),
            name: Some(client.device_name.clone()),
            cores: known,
        })?;
        client.refresh_cores().await;
        Ok(client)
    }

    /// Keep the core in use and the cores the account listed.
    pub(super) fn remember(
        &self,
        client: &Client,
        url: &str,
        known: &[Known],
    ) -> Result<(), Error> {
        let _file = lock();
        let mut saved = self.read()?.ok_or(Error::Storage)?;
        if saved.token != client.token {
            return Err(Error::AuthRequired);
        }
        saved.address = url.into();
        saved.cores = known.to_vec();
        self.save(&saved)
    }

    /// The core a pairing code is for: a core that answered and refused the token. The
    /// core used before stays known, so a later start still tries it.
    fn move_to(&self, url: &str) -> Result<(), Error> {
        let _file = lock();
        let mut saved = self.read()?.ok_or(Error::Storage)?;
        saved.cores = Self::known(&saved);
        saved.address = url.into();
        self.save(&saved)
    }

    pub(super) fn identify(&self, client: &Client, id: String) -> Result<(), Error> {
        let _file = lock();
        let mut saved = self.read()?.ok_or(Error::Storage)?;
        if saved.token != client.token {
            return Err(Error::AuthRequired);
        }
        saved.device_id = Some(id);
        self.save(&saved)
    }
    /// Keep the name the core accepted, so the next launch shows it before signing in.
    pub fn rename(&self, client: &Client, name: &str) -> Result<(), Error> {
        let _file = lock();
        let mut saved = self.read()?.ok_or(Error::Storage)?;
        if saved.token != client.token {
            return Err(Error::AuthRequired);
        }
        saved.name = Some(name.into());
        self.save(&saved)
    }
    pub fn forget(&self) -> Result<(), Error> {
        match fs::remove_file(&self.0) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            Err(_) => Err(Error::Storage),
        }
    }
}
