//! Desktop Secret Service, Keychain and Credential Manager. An opt-in setting
//! keeps CLI-only machines independent of a session bus or a graphical unlock.
use crate::config::Settings;
use anyhow::Result;

#[cfg(any(target_os = "macos", target_os = "linux", windows))]
fn entry(s: &Settings) -> Result<keyring::Entry> {
    Ok(keyring::Entry::new("dev.madrazaldi.patina", &s.client_id)?)
}

#[cfg(any(target_os = "macos", target_os = "linux", windows))]
pub fn read(s: &mut Settings) -> Result<()> {
    let text = entry(s)?.get_password()?;
    (s.auth.token, s.server.manual_token, s.seerr.api_key) = serde_json::from_str(&text)?;
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux", windows))]
pub fn save(s: &mut Settings) -> Result<()> {
    let secrets = (s.auth.token.take(), s.server.manual_token.take(), std::mem::take(&mut s.seerr.api_key));
    let item = entry(s)?;
    let text = serde_json::to_string(&secrets)?;
    if item.get_password().ok().as_ref() != Some(&text) {
        item.set_password(&text)?;
        anyhow::ensure!(item.get_password()? == text, "Credential store verification failed");
    }
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux", windows))]
pub fn clear(s: &Settings) -> Result<()> {
    Ok(entry(s)?.delete_credential()?)
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
pub fn read(_: &mut Settings) -> Result<()> {
    anyhow::bail!("Use the platform credential store")
}
#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
pub fn save(s: &mut Settings) -> Result<()> {
    read(s)
}
#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
pub fn clear(_: &Settings) -> Result<()> {
    Ok(())
}
