//! A small AT-SPI client: just what the screen methods read from the browser's accessibility tree.
//!
//! AT-SPI is the Linux accessibility bus that screen readers such as Orca use. On Wayland it is the
//! only cross-desktop way for one program to read another's window titles and focus, since the
//! compositor shares neither. The proxies are written here against `zbus`, the same D-Bus library
//! the portal crate (`ashpd`) uses, so the binary carries one D-Bus stack. Interfaces:
//! <https://gitlab.gnome.org/GNOME/at-spi2-core/-/tree/main/xml>.
use anyhow::{Context, Result};
use std::collections::HashMap;
use std::time::Duration;
use zbus::OwnedObjectPath;
use zbus::names::OwnedBusName;
use zbus::proxy::CacheProperties;

/// `AtspiRole` values (at-spi2-core `atspi-constants.h`).
pub const ROLE_FRAME: u32 = 23;
pub const ROLE_TABLE_CELL: u32 = 56;
pub const ROLE_ENTRY: u32 = 79;
pub const ROLE_DOCUMENT_WEB: u32 = 95;

/// `AtspiStateType` values (at-spi2-core `atspi-constants.h`).
pub const STATE_ACTIVE: u32 = 1;
pub const STATE_BUSY: u32 = 3;
pub const STATE_FOCUSED: u32 = 12;

#[zbus::proxy(
    interface = "org.a11y.Bus",
    default_service = "org.a11y.Bus",
    default_path = "/org/a11y/bus"
)]
trait Bus {
    fn get_address(&self) -> zbus::Result<String>;
}

#[zbus::proxy(interface = "org.a11y.atspi.Accessible")]
trait Accessible {
    #[zbus(property)]
    fn name(&self) -> zbus::Result<String>;
    #[zbus(property)]
    fn parent(&self) -> zbus::Result<(OwnedBusName, OwnedObjectPath)>;
    fn get_children(&self) -> zbus::Result<Vec<(OwnedBusName, OwnedObjectPath)>>;
    fn get_role(&self) -> zbus::Result<u32>;
    fn get_state(&self) -> zbus::Result<Vec<u32>>;
    fn get_attributes(&self) -> zbus::Result<HashMap<String, String>>;
}

#[zbus::proxy(interface = "org.a11y.atspi.Text")]
trait Text {
    #[zbus(property)]
    fn character_count(&self) -> zbus::Result<i32>;
    fn get_text(&self, start_offset: i32, end_offset: i32) -> zbus::Result<String>;
    fn get_selection(&self, selection_num: i32) -> zbus::Result<(i32, i32)>;
}

#[zbus::proxy(interface = "org.a11y.atspi.Action")]
trait Action {
    #[zbus(property)]
    fn n_actions(&self) -> zbus::Result<i32>;
    fn get_name(&self, index: i32) -> zbus::Result<String>;
    fn do_action(&self, index: i32) -> zbus::Result<bool>;
}

#[zbus::proxy(interface = "org.a11y.atspi.Component")]
trait Component {
    fn grab_focus(&self) -> zbus::Result<bool>;
}

#[zbus::proxy(interface = "org.a11y.atspi.Document")]
trait Document {
    fn get_attribute_value(&self, attribute_name: &str) -> zbus::Result<String>;
}

/// The longest ssoxy waits for one AT-SPI call. zbus waits forever by default, so one frozen or busy
/// application on the bus would hang the read. libatspi gives a call 800 ms, and the macOS driver
/// gives the Accessibility API 1 s.
const CALL_TIMEOUT: Duration = Duration::from_secs(1);

/// One object in some application's accessibility tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    pub bus: OwnedBusName,
    pub path: OwnedObjectPath,
}

/// A connection to the session's accessibility bus.
pub struct A11y {
    conn: zbus::Connection,
}

impl A11y {
    /// Connect to the accessibility bus, which the session bus names (`org.a11y.Bus.GetAddress`).
    pub async fn connect() -> Result<Self> {
        let session = zbus::connection::Builder::session()
            .method_timeout(CALL_TIMEOUT)
            .build()
            .await
            .context("connecting to the D-Bus session bus")?;
        let address =
            BusProxy::new(&session).await?.get_address().await.context(
                "asking the session for its accessibility bus (is at-spi2-core installed?)",
            )?;
        let conn = zbus::connection::Builder::address(address.as_str())
            .method_timeout(CALL_TIMEOUT)
            .build()
            .await
            .context("connecting to the accessibility bus")?;
        Ok(Self { conn })
    }

    /// The applications registered on the bus.
    pub async fn apps(&self) -> Result<Vec<Node>> {
        let root = Node {
            bus: OwnedBusName::try_from("org.a11y.atspi.Registry")?,
            path: OwnedObjectPath::try_from("/org/a11y/atspi/accessible/root")?,
        };
        self.children(&root).await
    }

    /// The process that owns `node`'s bus connection: the application's PID.
    pub async fn pid(&self, node: &Node) -> Result<u32> {
        let dbus = zbus::fdo::DBusProxy::new(&self.conn).await?;
        Ok(dbus
            .get_connection_unix_process_id(node.bus.as_ref())
            .await?)
    }

    async fn accessible(&self, node: &Node) -> Result<AccessibleProxy<'_>> {
        Ok(AccessibleProxy::builder(&self.conn)
            .destination(node.bus.clone())
            .path(node.path.clone())
            .cache_properties(CacheProperties::No)
            .build()
            .await?)
    }

    pub async fn children(&self, node: &Node) -> Result<Vec<Node>> {
        let children = self.accessible(node).await?.get_children().await?;
        Ok(children
            .into_iter()
            .map(|(bus, path)| Node { bus, path })
            .collect())
    }

    pub async fn parent(&self, node: &Node) -> Option<Node> {
        let (bus, path) = self.accessible(node).await.ok()?.parent().await.ok()?;
        Some(Node { bus, path })
    }

    pub async fn name(&self, node: &Node) -> Result<String> {
        Ok(self.accessible(node).await?.name().await?)
    }

    pub async fn role(&self, node: &Node) -> Result<u32> {
        Ok(self.accessible(node).await?.get_role().await?)
    }

    /// Whether `node` has the state `state` (one of the `STATE_` values).
    pub async fn has_state(&self, node: &Node, state: u32) -> Result<bool> {
        let words = self.accessible(node).await?.get_state().await?;
        Ok(has_state(&words, state))
    }

    /// Ask for `node`'s attributes. Chromium builds its accessibility tree only once a client asks
    /// for attributes or relations, as Orca does (`AtkGetAttributes` in
    /// `ui/accessibility/platform/ax_platform_node_auralinux.cc`), so this wakes it.
    pub async fn wake(&self, node: &Node) -> Result<()> {
        self.accessible(node).await?.get_attributes().await?;
        Ok(())
    }

    /// The HTML `class` Chromium exposes in a web element's attributes, if any.
    pub async fn class(&self, node: &Node) -> Option<String> {
        let mut attributes = self
            .accessible(node)
            .await
            .ok()?
            .get_attributes()
            .await
            .ok()?;
        attributes.remove("class")
    }

    async fn text_proxy(&self, node: &Node) -> Result<TextProxy<'_>> {
        Ok(TextProxy::builder(&self.conn)
            .destination(node.bus.clone())
            .path(node.path.clone())
            .cache_properties(CacheProperties::No)
            .build()
            .await?)
    }

    /// The text of a node that has the Text interface, such as an entry.
    pub async fn text(&self, node: &Node) -> Result<String> {
        Ok(self.text_proxy(node).await?.get_text(0, -1).await?)
    }

    /// Run the node's action named `name` (Chromium's, not localized: `click`, `showContextMenu`,
    /// `open`, `select`). False when the node has no such action or it did not run.
    pub async fn act(&self, node: &Node, name: &str) -> Result<bool> {
        let action = ActionProxy::builder(&self.conn)
            .destination(node.bus.clone())
            .path(node.path.clone())
            .cache_properties(CacheProperties::No)
            .build()
            .await?;
        for i in 0..action.n_actions().await? {
            if action.get_name(i).await? == name {
                return Ok(action.do_action(i).await?);
            }
        }
        Ok(false)
    }

    /// Move the keyboard focus to `node` inside its application, as a click on it would.
    pub async fn grab_focus(&self, node: &Node) -> Result<bool> {
        let component = ComponentProxy::builder(&self.conn)
            .destination(node.bus.clone())
            .path(node.path.clone())
            .cache_properties(CacheProperties::No)
            .build()
            .await?;
        Ok(component.grab_focus().await?)
    }

    /// The URL of a web document, which Chromium reports as the document's `URI` attribute.
    pub async fn document_url(&self, node: &Node) -> Option<String> {
        let document = DocumentProxy::builder(&self.conn)
            .destination(node.bus.clone())
            .path(node.path.clone())
            .cache_properties(CacheProperties::No)
            .build()
            .await
            .ok()?;
        document
            .get_attribute_value("URI")
            .await
            .ok()
            .filter(|u| !u.is_empty())
    }

    /// Whether all of the node's text is selected (or it has none), as `Ctrl+L` leaves the address
    /// bar.
    pub async fn all_selected(&self, node: &Node) -> Result<bool> {
        let text = self.text_proxy(node).await?;
        let count = text.character_count().await?;
        Ok(count == 0 || text.get_selection(0).await.ok() == Some((0, count)))
    }
}

/// Whether the AT-SPI state set `words` (bit `n` in word `n / 32`) holds `state`.
pub fn has_state(words: &[u32], state: u32) -> bool {
    words
        .get((state / 32) as usize)
        .is_some_and(|word| word & (1 << (state % 32)) != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_bits_are_read_from_their_word() {
        // ACTIVE (1) and FOCUSED (12) in the first word, READ_ONLY (43) in the second.
        let words = [(1 << STATE_ACTIVE) | (1 << STATE_FOCUSED), 1 << (43 - 32)];
        assert!(has_state(&words, STATE_ACTIVE));
        assert!(has_state(&words, STATE_FOCUSED));
        assert!(has_state(&words, 43));
        assert!(!has_state(&words, 2));
        assert!(!has_state(&[], STATE_ACTIVE));
    }
}
