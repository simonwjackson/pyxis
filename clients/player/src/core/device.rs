use super::{Client, Error};
use serde::{Deserialize, Serialize};
use std::{env, fs, io::ErrorKind, os::unix::fs::PermissionsExt, path::PathBuf};

#[derive(Serialize, Deserialize)]
struct Saved {
    name: Option<String>,
    address: String,
    token: Option<String>,
    device_id: Option<String>,
}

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

    pub async fn connect(&self, address: &str, code: Option<&str>) -> Result<Client, Error> {
        let address = address.trim().to_owned();
        let saved = self.read()?.filter(|s| s.address == address);
        let mut client = Client::new(&address, saved.as_ref().and_then(|s| s.token.clone()))?;
        if let Some(name) = saved.as_ref().and_then(|s| s.name.clone()) {
            client.device_name = name;
        }
        client.device_id = saved.and_then(|s| s.device_id);
        if client.token.is_none() {
            self.save(&Saved {
                address: address.clone(),
                token: None,
                device_id: None,
                name: None,
            })?;
        }
        client.sign_in(code).await?;
        self.save(&Saved {
            address,
            token: client.token.clone(),
            device_id: client.device_id.clone(),
            name: Some(client.device_name.clone()),
        })?;
        Ok(client)
    }

    pub(super) fn identify(&self, client: &Client, id: String) -> Result<(), Error> {
        let mut saved = self.read()?.ok_or(Error::Storage)?;
        if saved.token != client.token {
            return Err(Error::AuthRequired);
        }
        saved.device_id = Some(id);
        self.save(&saved)
    }
    /// Keep the name the core accepted, so the next launch shows it before signing in.
    pub fn rename(&self, client: &Client, name: &str) -> Result<(), Error> {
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
