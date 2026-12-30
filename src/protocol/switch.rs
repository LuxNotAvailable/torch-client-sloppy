//! Follows a proxy to a server on another version. A proxy's status names
//! only its own version, so the one a server behind it wants is known once
//! it refuses us ("Incompatible client! Please use 1.21.1"): reconnect as
//! that version, then ask the proxy for the server again. What a refusal
//! taught is kept (`server_versions.json`), so the next `/server` or join
//! goes straight there. The version is fixed per connection, so a switch
//! always reconnects.

use std::collections::BTreeMap;
use std::sync::Mutex;

use azalea_chat::FormattedText;
use azalea_chat::translatable_component::{PrimitiveOrComponent, TranslatableComponent};
use serde_json::{Value as Json, json};

use super::version::ProtocolVersion;
use crate::platform::storage::SERVER_VERSIONS;

const REFUSALS: [&str; 3] = [
    "multiplayer.disconnect.incompatible",
    "multiplayer.disconnect.outdated_client",
    "multiplayer.disconnect.outdated_server",
];

/// The same as Spigot and Paper send it, in plain text (`spigot.yml`'s
/// `outdated-client` and `outdated-server` defaults).
const PLAIN_REFUSALS: [&str; 2] = [
    "Outdated client! Please use ",
    "Outdated server! I'm still on ",
];

struct Switch {
    address: String,
    protocol: i32,
    /// Asked for with `/server` after the reconnect.
    server: Option<String>,
    /// The session has yet to end for the reconnect.
    due: bool,
    /// No world reached since: a second refusal gives up, or two servers
    /// that want different versions would bounce us forever.
    fresh: bool,
}

static SWITCH: Mutex<Option<Switch>> = Mutex::new(None);

#[derive(Clone, Copy, Debug, PartialEq)]
struct Address {
    protocol: i32,
    /// It refused the version its status gave.
    refused: bool,
}

/// Versions learned, by address and by the proxy's server names.
#[derive(Clone, Debug, Default, PartialEq)]
struct Known {
    addresses: BTreeMap<String, Address>,
    /// Server names and their protocols, under the address that taught them.
    servers: BTreeMap<String, BTreeMap<String, i32>>,
}

static KNOWN: Mutex<Option<Known>> = Mutex::new(None);

/// Runs `f` on what is known, and saves it if `f` changed it.
fn with_known<T>(f: impl FnOnce(&mut Known) -> T) -> T {
    let mut known = KNOWN.lock().unwrap();
    let known = known.get_or_insert_with(|| {
        if cfg!(test) {
            return Known::default();
        }
        SERVER_VERSIONS
            .load()
            .and_then(|text| serde_json::from_str(&text).ok())
            .map(|json| Known::read(&json))
            .unwrap_or_default()
    });
    let before = known.clone();
    let out = f(known);
    if *known != before && !cfg!(test) {
        SERVER_VERSIONS.store(&known.write().to_string());
    }
    out
}

/// The same address, or one a subdomain of the other. Siblings don't
/// count: on a shared host they belong to strangers.
fn related(a: &str, b: &str) -> bool {
    let below = |a: &str, b: &str| a.strip_suffix(b).is_some_and(|rest| rest.ends_with('.'));
    a == b || below(a, b) || below(b, a)
}

impl Known {
    fn read(json: &Json) -> Known {
        let entries = |name: &str| {
            json.get(name)
                .and_then(Json::as_object)
                .into_iter()
                .flatten()
        };
        let number = |json: &Json| json.as_i64().and_then(|p| i32::try_from(p).ok());
        Known {
            addresses: entries("addresses")
                .filter_map(|(address, known)| {
                    let protocol = number(known.get("protocol")?)?;
                    let refused = known.get("refused")?.as_bool()?;
                    Some((address.clone(), Address { protocol, refused }))
                })
                .collect(),
            servers: entries("servers")
                .filter_map(|(address, servers)| {
                    let servers = servers.as_object()?.iter();
                    let servers = servers.filter_map(|(s, p)| Some((s.clone(), number(p)?)));
                    Some((address.clone(), servers.collect()))
                })
                .collect(),
        }
    }

    fn write(&self) -> Json {
        let addresses: serde_json::Map<String, Json> = self
            .addresses
            .iter()
            .map(|(a, k)| {
                (
                    a.clone(),
                    json!({ "protocol": k.protocol, "refused": k.refused }),
                )
            })
            .collect();
        json!({ "addresses": addresses, "servers": self.servers })
    }

    fn refused(&mut self, address: &str, server: Option<&str>, protocol: i32, joining: bool) {
        let address = super::key(address);
        if let Some(server) = server {
            self.servers
                .entry(address.clone())
                .or_default()
                .insert(server.to_ascii_lowercase(), protocol);
        }
        if joining {
            let refused = true;
            self.addresses
                .insert(address, Address { protocol, refused });
        }
    }

    fn joined(&mut self, address: &str, protocol: i32) {
        let entry = self.addresses.entry(super::key(address));
        let known = entry.or_insert(Address {
            protocol,
            refused: false,
        });
        if !known.refused {
            known.protocol = protocol;
        }
    }

    fn server(&self, address: &str, server: &str) -> Option<i32> {
        let (address, server) = (super::key(address), server.to_ascii_lowercase());
        let exact = self.servers.get(&address).and_then(|s| s.get(&server));
        exact
            .or_else(|| {
                self.servers
                    .iter()
                    .filter(|(a, _)| related(a, &address))
                    .find_map(|(_, s)| s.get(&server))
            })
            .copied()
    }

    /// The address to reach `server` by as `protocol`: the one that leads
    /// to it, else any of this network's that takes the version. `None` if
    /// this address is known to refuse it.
    fn route(&self, address: &str, server: &str, protocol: i32) -> Option<String> {
        let (here, server) = (super::key(address), server.to_ascii_lowercase());
        let takes = |a: &String| {
            self.addresses
                .get(a)
                .is_some_and(|k| k.protocol == protocol)
        };
        let leads = |a: &String| self.servers.get(a).is_some_and(|s| s.contains_key(&server));
        let near = || {
            self.addresses
                .keys()
                .filter(|a| related(a, &here) && takes(a))
        };
        if let Some(there) = near().find(|a| leads(a)) {
            return Some(there.clone());
        }
        if takes(&here) {
            return Some(address.to_string());
        }
        if let Some(there) = near().next() {
            return Some(there.clone());
        }
        let refuses = self.addresses.get(&here).is_some_and(|k| k.refused);
        (!refuses).then(|| address.to_string())
    }
}

/// A connection to `address` ended with `reason`: whether to reconnect as
/// the version it names.
pub(crate) fn join_refused(address: &str, reason: &FormattedText) -> bool {
    follow(address, reason, false)
}

/// The proxy kept us where we are and said why in chat: whether to leave
/// and reconnect as the version it names.
pub(crate) fn switch_refused(address: &str, message: &FormattedText) -> bool {
    follow(address, message, true)
}

fn follow(address: &str, text: &FormattedText, from_chat: bool) -> bool {
    if !enabled() {
        return false;
    }
    let Some((wanted, server)) = wanted(text) else {
        return false;
    };
    if wanted.protocol == super::session() {
        return false;
    }
    with_known(|known| known.refused(address, server.as_deref(), wanted.protocol, !from_chat));
    if from_chat {
        return server.is_some_and(|server| leave_for(address, server, wanted.protocol));
    }
    reconnect(address.to_string(), None, wanted.protocol)
}

/// `/server <name>` to a server known to want another version: whether to
/// leave and reconnect rather than let the proxy refuse it.
pub(crate) fn intercept(address: &str, command: &str) -> bool {
    if !enabled() {
        return false;
    }
    let mut words = command.split_whitespace();
    let (Some("server"), Some(server), None) = (words.next(), words.next(), words.next()) else {
        return false;
    };
    let Some(wanted) = with_known(|known| known.server(address, server)) else {
        return false;
    };
    wanted != super::session() && leave_for(address, server.to_string(), wanted)
}

fn enabled() -> bool {
    cfg!(feature = "multiversion") && super::preselected().is_none()
}

fn leave_for(address: &str, server: String, protocol: i32) -> bool {
    match with_known(|known| known.route(address, &server, protocol)) {
        Some(route) => reconnect(route, Some(server), protocol),
        None => false,
    }
}

fn reconnect(address: String, server: Option<String>, protocol: i32) -> bool {
    if !super::joinable(protocol) {
        return false;
    }
    let mut switch = SWITCH.lock().unwrap();
    if switch.as_ref().is_some_and(|s| s.fresh) {
        *switch = None;
        return false;
    }
    crate::log_info!(
        "net",
        "reconnecting to {address} as protocol {protocol}, for {}",
        server.as_deref().unwrap_or("the server it leads to")
    );
    *switch = Some(Switch {
        address,
        protocol,
        server,
        due: true,
        fresh: true,
    });
    true
}

/// The address to reconnect to, once the refused session has ended.
pub(crate) fn take_retry() -> Option<String> {
    let mut switch = SWITCH.lock().unwrap();
    let switch = switch.as_mut()?;
    std::mem::take(&mut switch.due).then(|| switch.address.clone())
}

/// The version to join `address` as, when its status isn't to be trusted.
pub(super) fn protocol_for(address: &str) -> Option<i32> {
    if let Some(switch) = SWITCH.lock().unwrap().as_ref()
        && switch.address == address
    {
        return Some(switch.protocol);
    }
    with_known(|known| known.addresses.get(&super::key(address)).copied())
        .filter(|known| known.refused && super::joinable(known.protocol))
        .map(|known| known.protocol)
}

/// In a world: the server still to ask the proxy for.
pub(crate) fn arrived(address: &str) -> Option<String> {
    let mut switch = SWITCH.lock().unwrap();
    let Some(switch) = switch.as_mut() else {
        if enabled() {
            with_known(|known| known.joined(address, super::session()));
        }
        return None;
    };
    switch.fresh = false;
    switch.server.take()
}

/// The player picked a server: drop the switch under way.
pub(crate) fn clear() {
    *SWITCH.lock().unwrap() = None;
}

/// The version a refusal names, and the server it names before it.
fn wanted(text: &FormattedText) -> Option<(ProtocolVersion, Option<String>)> {
    let full = text.to_string();
    let Some(refusal) = refusal(text) else {
        return wanted_plain(&full);
    };
    let version = match refusal.args.first()? {
        PrimitiveOrComponent::String(name) => name.clone(),
        PrimitiveOrComponent::FormattedText(name) => name.to_string(),
        _ => return None,
    };
    let server = full
        .split_once(&refusal.to_string())
        .and_then(|(before, _)| server_name(before.trim_end().split(' ').next_back()?));
    Some((ProtocolVersion::from_name(version.trim())?, server))
}

/// The whole text must be the refusal, or a player could say it in chat.
fn wanted_plain(full: &str) -> Option<(ProtocolVersion, Option<String>)> {
    let (before, version) = PLAIN_REFUSALS.iter().find_map(|p| full.split_once(p))?;
    let version = ProtocolVersion::from_name(version.trim())?;
    if before.is_empty() {
        return Some((version, None));
    }
    let server = server_name(before.strip_prefix("Unable to connect to ")?.trim_end())?;
    Some((version, Some(server)))
}

/// `name:` as a proxy writes it before the reason.
fn server_name(text: &str) -> Option<String> {
    let name = text.strip_suffix(':')?;
    let plain = |c: char| c.is_ascii_alphanumeric() || "_-.".contains(c);
    (!name.is_empty() && name.chars().all(plain)).then(|| name.to_string())
}

fn refusal(text: &FormattedText) -> Option<&TranslatableComponent> {
    if let FormattedText::Translatable(t) = text
        && REFUSALS.contains(&t.key.as_str())
    {
        return Some(t);
    }
    text.get_base().siblings.iter().find_map(refusal)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn incompatible(version: &str) -> FormattedText {
        FormattedText::Translatable(TranslatableComponent::new(
            REFUSALS[0].into(),
            vec![PrimitiveOrComponent::String(version.into())],
        ))
    }

    /// As Velocity sends it.
    fn from_proxy(server: &str, version: &str) -> FormattedText {
        let mut text = FormattedText::from(format!("Unable to connect to {server}: "));
        text.get_base_mut().siblings.push(incompatible(version));
        text
    }

    #[test]
    fn a_refusal_names_the_version_and_the_server() {
        let (version, server) = wanted(&from_proxy("modded", "1.21.1")).unwrap();
        assert_eq!(version.protocol, 767);
        assert_eq!(server.as_deref(), Some("modded"));

        let (version, server) = wanted(&incompatible("1.21.11")).unwrap();
        assert_eq!(version.protocol, 774);
        assert_eq!(server, None);

        assert!(wanted(&incompatible("1.8.9")).is_none());
        assert!(wanted(&FormattedText::from("Please use 1.21.1".to_string())).is_none());
        assert_eq!(wanted(&from_proxy("a;b", "1.21.1")).unwrap().1, None);
    }

    #[test]
    fn a_plain_refusal_reads_only_as_the_whole_message() {
        let read = |text: &str| wanted(&FormattedText::from(text));
        let (version, server) =
            read("Unable to connect to survival: Outdated client! Please use 26.3").unwrap();
        assert_eq!(version.protocol, 777);
        assert_eq!(server.as_deref(), Some("survival"));
        let (version, server) = read("Outdated server! I'm still on 1.21.11").unwrap();
        assert_eq!((version.protocol, server), (774, None));

        for said in [
            "<Bob> Unable to connect to lobby: Outdated client! Please use 26.3",
            "Bob: Outdated client! Please use 26.3",
            "Unable to connect to lobby: Outdated client! Please use 26.3 lol",
        ] {
            assert!(read(said).is_none(), "{said}");
        }
    }

    /// One test, as the switch and the picked version are global.
    #[test]
    fn a_switch_reconnects_then_asks_and_is_remembered() {
        let text = from_proxy("Survival", "1.21.11");
        // A version picked by hand is kept, until Auto is picked.
        super::super::set_forced(Some(775));
        assert!(!switch_refused("play.example", &text));
        super::super::set_forced(None);
        assert!(!intercept("play.example", "server survival"));
        assert!(switch_refused("play.example", &text));
        assert_eq!(protocol_for("play.example"), Some(774));
        assert_eq!(protocol_for("other.example"), None);
        assert_eq!(take_retry().as_deref(), Some("play.example"));
        assert_eq!(take_retry(), None);
        assert_eq!(arrived("play.example").as_deref(), Some("Survival"));
        assert_eq!(arrived("play.example"), None);

        // Known now: no refusal needed.
        clear();
        assert_eq!(protocol_for("play.example"), None);
        assert!(!intercept("play.example", "server"));
        assert!(!intercept("play.example", "server lobby"));
        assert!(!intercept("play.example", "msg survival"));
        assert!(intercept("play.example", "server survival"));
        assert_eq!(take_retry().as_deref(), Some("play.example"));

        // Refused before any world: give up, but join right next time.
        assert!(!join_refused("play.example", &text));
        assert_eq!(take_retry(), None);
        assert_eq!(protocol_for("play.example"), Some(774));
    }

    #[test]
    fn a_route_takes_the_address_that_accepts_the_version() {
        let mut known = Known::default();
        let route = |k: &Known, from: &str, to: &str, p| k.route(from, to, p);
        known.joined("mc.net", 777);
        // Nothing better known: the proxy may still take it here.
        assert_eq!(route(&known, "mc.net", "create", 767).unwrap(), "mc.net");

        known.refused("create.mc.net", Some("create"), 767, true);
        known.refused("aged.mc.net", Some("aged"), 767, true);
        assert_eq!(known.server("mc.net", "Create"), Some(767));
        assert_eq!(known.server("evil.net", "create"), None);
        let there = route(&known, "mc.net", "create", 767).unwrap();
        assert_eq!(there, "create.mc.net");
        let back = route(&known, "create.mc.net", "lobby", 777).unwrap();
        assert_eq!(back, "mc.net");

        assert_eq!(Known::read(&known.write()), known);
        assert_eq!(Known::read(&json!({ "servers": 3 })), Known::default());

        // This address only leads to a server that refuses the version.
        known.addresses.remove("mc.net");
        assert_eq!(route(&known, "create.mc.net", "lobby", 777), None);
    }

    #[test]
    fn only_a_subdomain_is_the_same_network() {
        assert!(related("create.mc.net", "mc.net"));
        assert!(related("mc.net", "create.mc.net"));
        assert!(!related("notmc.net", "mc.net"));
        assert!(!related("a.host.me", "b.host.me"));
    }
}
