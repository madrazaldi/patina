//! Where sign-in tokens are kept: the system's credential store (Keychain, Windows Credential
//! Manager, or a Secret Service such as GNOME Keyring or KWallet), or `config.toml` when there
//! is none, as on a server without a desktop session.
//!
//! `app.credentials = "file"` or `PATINA_SECRETS=file` chooses the file. The file is private to
//! the user either way. Tokens found in the file move to the credential store the next time
//! the settings are saved, and move back when the file is chosen.

use std::sync::OnceLock;

use anyhow::{Result, anyhow};

use crate::config;

const SERVICE: &str = "Patina";

/// Whether the system's credential store works here; asked once per process.
fn native() -> bool {
    static NATIVE: OnceLock<bool> = OnceLock::new();
    *NATIVE.get_or_init(|| {
        if std::env::var("PATINA_SECRETS").is_ok_and(|v| v == "file") || crate::platform::get().is_some() {
            return false;
        }
        let works = probe();
        if let Err(e) = &works {
            tracing::info!("no system credential store, tokens stay in the settings file: {e:#}");
        }
        works.is_ok()
    })
}

/// Reading a secret that isn't there tells a working store from a missing or locked one.
fn probe() -> Result<()> {
    match keyring::Entry::new(SERVICE, "probe")?.get_password() {
        Ok(_) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(anyhow!("{e}")),
    }
}

/// Each settings folder has its own secrets, so a test or second profile can't sign the first out.
fn entry(key: &str) -> Result<keyring::Entry> {
    let folder = crate::offline::digest(&config::config_dir().display().to_string());
    Ok(keyring::Entry::new(SERVICE, &format!("{key}@{}", folder.get(..12).unwrap_or(&folder)))?)
}

/// Whether settings with this `app.credentials` keep their secrets outside the file.
pub(crate) fn outside(mode: &str) -> bool {
    crate::platform::secrets().is_some() || mode != "file" && native()
}

pub(crate) fn get(key: &str) -> Result<Option<String>> {
    if let Some(store) = crate::platform::secrets() {
        return Ok(store.get(key));
    }
    match entry(key)?.get_password() {
        Ok(v) => Ok(Some(v)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(anyhow!("{e}")),
    }
}

/// `None` deletes the secret.
pub(crate) fn set(key: &str, value: Option<&str>) -> Result<()> {
    if let Some(store) = crate::platform::secrets() {
        return store.set(key, value);
    }
    let done = match value {
        Some(v) => entry(key)?.set_password(v),
        None => entry(key)?.delete_credential(),
    };
    match done {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(anyhow!("{e}")),
    }
}

/// Where the tokens are now, in words.
pub fn place(mode: &str) -> &'static str {
    if !outside(mode) {
        "the settings file"
    } else if cfg!(target_os = "macos") || cfg!(target_os = "ios") {
        "the Keychain"
    } else if cfg!(windows) {
        "Windows Credential Manager"
    } else {
        "the system keyring"
    }
}
