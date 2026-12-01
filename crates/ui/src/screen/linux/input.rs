//! Keystrokes through the desktop's RemoteDesktop portal, the Wayland way for one program to type
//! into another without root: the desktop asks the user first, in its own dialog, and the user can
//! end the session from the desktop at any time.
//! <https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.RemoteDesktop.html>
//!
//! Keys go as keysyms (`NotifyKeyboardKeysym`), so the desktop maps each to a key in the user's own
//! layout (tested with German on GNOME), and `Ctrl+L` is `Ctrl` plus whatever key makes `l`. A
//! layout without Latin letters has no such key, and GNOME then drops the keys it lacks. The
//! session asks to persist until revoked and keeps the portal's restore token, so the dialog shows
//! once, not on every read.
use anyhow::{Context, Result, bail};
use ashpd::desktop::PersistMode;
use ashpd::desktop::Session;
use ashpd::desktop::remote_desktop::{DeviceType, KeyState, RemoteDesktop, SelectDevicesOptions};
use std::path::PathBuf;
use std::time::Duration;

/// X keysyms (`xkbcommon-keysyms.h`). Printable ASCII is its own keysym.
pub const CONTROL: i32 = 0xffe3;
pub const SHIFT: i32 = 0xffe1;
pub const RETURN: i32 = 0xff0d;
pub const ESCAPE: i32 = 0xff1b;
pub const DELETE: i32 = 0xffff;
pub const DOWN: i32 = 0xff54;
pub const F5: i32 = 0xffc2;
pub const F12: i32 = 0xffc9;

/// How long ssoxy waits for the user to answer the desktop's consent dialog.
const CONSENT: Duration = Duration::from_secs(120);

/// A started RemoteDesktop session with keyboard access.
pub struct Keyboard {
    portal: RemoteDesktop,
    session: Session<RemoteDesktop>,
}

impl Keyboard {
    /// Start a keyboard session. The desktop shows its consent dialog unless a restore token from an
    /// earlier run is still good; the call waits for the user's answer.
    pub async fn start() -> Result<Self> {
        const NO_PORTAL: &str = "the desktop has no RemoteDesktop portal (xdg-desktop-portal with a \
                                 GNOME or KDE backend), which the screen methods need to type on \
                                 Wayland";
        let portal = RemoteDesktop::new().await.context(NO_PORTAL)?;
        let session = portal
            .create_session(Default::default())
            .await
            .context(NO_PORTAL)?;
        // ashpd's session does not close itself when dropped, and the desktop shows that it is being
        // controlled until it closes, so every error from here on closes it. Closing it also takes
        // down a dialog nobody answered.
        let begun = match tokio::time::timeout(CONSENT, Self::begin(&portal, &session)).await {
            Ok(begun) => begun,
            Err(_) => Err(anyhow::anyhow!(
                "nobody answered the desktop's remote control dialog within {}s, so ssoxy gave up \
                 on typing",
                CONSENT.as_secs()
            )),
        };
        let keyboard = Self { portal, session };
        if let Err(e) = begun {
            keyboard.close().await;
            return Err(e);
        }
        // GNOME drops the first key a new session sends right away (measured on GNOME 50: the first
        // `a` of a session never reached the page, every later key did). Losing the Control of
        // Ctrl+L would type a bare `l` into the page, so the session spends its first key on a
        // Control tap here, before any window is looked at. It goes to whatever has the focus, and
        // a lone Control types nothing and, unlike Shift, switches no input method (fcitx and IBus
        // engines toggle on a lone Shift). Without it, 2 of 7 GNOME reads needed Ctrl+L twice.
        // TODO: drop this once GNOME fixes it; the issue is not filed yet (it needs the user's
        // GNOME GitLab account).
        if let Err(e) = keyboard.tap(CONTROL).await {
            keyboard.close().await;
            return Err(e);
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        Ok(keyboard)
    }

    /// Ask for the keyboard on `session` and start it; the desktop shows its dialog here.
    async fn begin(portal: &RemoteDesktop, session: &Session<RemoteDesktop>) -> Result<()> {
        let saved = token_path().and_then(|p| std::fs::read_to_string(p).ok());
        portal
            .select_devices(
                session,
                SelectDevicesOptions::default()
                    .set_devices(DeviceType::KEYBOARD)
                    .set_persist_mode(PersistMode::ExplicitlyRevoked)
                    .set_restore_token(saved.as_deref().map(str::trim)),
            )
            .await?
            .response()?;
        let started = portal
            .start(session, None, Default::default())
            .await?
            .response()
            .context(
                "the desktop did not allow keyboard control (the request was declined or the \
                 dialog closed)",
            )?;
        if !started.devices().contains(DeviceType::KEYBOARD) {
            bail!("the desktop allowed the session but not the keyboard, so ssoxy cannot type");
        }
        // The token is single use: keep the new one for the next run. Losing it only costs a dialog.
        if let (Some(token), Some(path)) = (started.restore_token(), token_path()) {
            let _ = save_token(&path, token);
        }
        Ok(())
    }

    pub async fn key(&self, keysym: i32, pressed: bool) -> Result<()> {
        let state = if pressed {
            KeyState::Pressed
        } else {
            KeyState::Released
        };
        self.portal
            .notify_keyboard_keysym(&self.session, keysym, state, Default::default())
            .await
            .context("the desktop refused a keystroke; was its remote control session ended?")
    }

    pub async fn tap(&self, keysym: i32) -> Result<()> {
        self.key(keysym, true).await?;
        self.key(keysym, false).await
    }

    /// `Ctrl` plus `key`.
    pub async fn ctrl(&self, key: char) -> Result<()> {
        self.chord(&[CONTROL], keysym(key)?).await
    }

    /// `keysym` with `modifiers` held. With Shift held, a letter must be its uppercase keysym:
    /// measured on GNOME 50, a lowercase one with Shift down never reached the window.
    pub async fn chord(&self, modifiers: &[i32], keysym: i32) -> Result<()> {
        for &m in modifiers {
            self.key(m, true).await?;
        }
        let tapped = self.tap(keysym).await;
        for &m in modifiers.iter().rev() {
            self.key(m, false).await?;
        }
        tapped
    }

    /// Type `text`, one keysym per character. ASCII only, which URLs are once serialized.
    pub async fn type_text(&self, text: &str) -> Result<()> {
        for c in text.chars() {
            self.tap(keysym(c)?).await?;
        }
        Ok(())
    }

    /// End the session, which also takes the desktop's "being controlled" indicator away.
    pub async fn close(self) {
        let _ = self.session.close().await;
    }
}

/// The keysym of a printable ASCII character, which is its code point.
fn keysym(c: char) -> Result<i32> {
    if c.is_ascii_graphic() || c == ' ' {
        Ok(c as i32)
    } else {
        bail!("ssoxy types only printable ASCII, and {c:?} is not")
    }
}

/// Where the restore token lives: `$XDG_STATE_HOME/ssoxy/`, one per binary.
fn token_path() -> Option<PathBuf> {
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))?;
    let bin = std::env::current_exe().ok()?;
    let name = bin.file_stem()?.to_string_lossy().into_owned();
    Some(
        state
            .join("ssoxy")
            .join(format!("{name}.remote-desktop-token")),
    )
}

/// Write the token readable by this user only: it lets this user's programs skip the dialog.
fn save_token(path: &std::path::Path, token: &str) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    // `mode` applies only to a new file; an older one keeps its permissions otherwise.
    file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    file.write_all(token.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn printable_ascii_is_its_own_keysym() {
        assert_eq!(keysym('l').unwrap(), 0x6c);
        assert_eq!(keysym(':').unwrap(), 0x3a);
        assert_eq!(keysym(' ').unwrap(), 0x20);
        assert!(keysym('\n').is_err());
        assert!(keysym('é').is_err());
    }
}
