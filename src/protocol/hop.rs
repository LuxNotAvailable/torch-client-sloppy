//! Protocol hops: rewrite an older server's packets into the version azalea
//! speaks, and ours back. Id tables are data (`data/*.json`, from
//! `tools/protogen.py`); this file holds only the shape rewrites.
//!
//! Add a packet rewrite:
//! 1. Write `fn name(ids: &Ids, body: &[u8]) -> Option<Box<[u8]>>`.
//! 2. List it in the hop's `HopSpec` (`V774`): `inbound` as
//!    `(Phase, "packet", body!(name))`, or `outbound` as
//!    `(Phase, "ours", "theirs", name)`.
//! 3. Packets with no entry pass through by id remap alone.
//!
//! Add a version: `tools/new_version.py` for its tables, a loader in
//! `packets.rs`/`remap.rs`, a `HopSpec`, an arm in
//! `Translator::for_protocol`, and the version in `version.rs` (in
//! `EXPERIMENTAL` until its rewrites are done).

use std::fmt;
use std::sync::OnceLock;

use azalea_protocol::packets::ConnectionProtocol;

use azalea_buf::AzBuf;
use azalea_registry::Registry as _;
use azalea_registry::builtin::{DataComponentKind, EntityKind, ParticleKind};

use super::packets::{Direction, PacketTable, Phase};
use super::remap::{IdSpace, Remap};
use super::wire::{Reader, varint_len, write_varint, write_varlong};

const ACTION_INTERACT: i32 = 0;
const ACTION_ATTACK: i32 = 1;

pub(crate) struct Ids {
    pub(super) to_native: &'static Remap,
    pub(super) from_native: &'static Remap,
    /// Carries what `to_native` produced on to azalea's own numbering, for a
    /// hop whose native side is older than the version azalea speaks. Only
    /// used to pick a payload shape, never written out.
    kinds: Option<&'static Remap>,
    /// Component patches change shape between versions, so each hop walks
    /// them its own way.
    pub(super) patch: PatchWalker,
}

pub(super) type PatchWalker = fn(&Ids, &mut Reader, &mut Vec<u8>) -> Option<()>;

impl Ids {
    pub(super) fn kind(&self, space: IdSpace, native: i32) -> Option<i32> {
        match self.kinds {
            Some(kinds) => kinds.map(space, native),
            None => Some(native),
        }
    }
}

/// What an inbound rewrite turned a frame into.
pub(crate) enum Rewritten {
    Body(Box<[u8]>),
    /// Becomes the native packet named here.
    As(&'static str, Box<[u8]>),
    Drop,
}

pub(super) type Rewrite = fn(&Ids, &[u8]) -> Option<Rewritten>;
pub(super) type OutRewrite = fn(&Ids, &[u8]) -> Option<Box<[u8]>>;
/// An outbound rewrite that picks the wire packet it becomes, by name.
pub(super) type OutRewriteAs = fn(&Ids, &[u8]) -> Option<(&'static str, Box<[u8]>)>;

/// Lifts a rewrite that only ever produces a new body.
macro_rules! body {
    ($f:path) => {
        |ids: &Ids, body: &[u8]| $f(ids, body).map(Rewritten::Body)
    };
}
pub(super) use body;

pub(super) struct HopSpec {
    pub(super) wire: fn() -> &'static PacketTable,
    pub(super) native: fn() -> &'static PacketTable,
    pub(super) to_native: fn() -> &'static Remap,
    pub(super) from_native: fn() -> &'static Remap,
    pub(super) kinds: Option<fn() -> &'static Remap>,
    pub(super) patch: PatchWalker,
    pub(super) inbound: &'static [(Phase, &'static str, Rewrite)],
    pub(super) outbound: &'static [(Phase, &'static str, &'static str, OutRewrite)],
    /// Outbound rewrites that choose their wire packet per frame.
    pub(super) outbound_as: &'static [(Phase, &'static str, OutRewriteAs)],
    /// Packets renamed between the two versions, as `(wire, native)`: their
    /// ids map across, and rewrites name them by their native name.
    pub(super) renamed: &'static [(Phase, Direction, &'static str, &'static str)],
}

impl HopSpec {
    fn renamed_to_native<'a>(&self, phase: Phase, dir: Direction, wire: &'a str) -> &'a str {
        self.renamed
            .iter()
            .find(|r| r.0 == phase && r.1 == dir && r.2 == wire)
            .map_or(wire, |r| r.3)
    }

    fn renamed_to_wire<'a>(&self, phase: Phase, dir: Direction, native: &'a str) -> &'a str {
        self.renamed
            .iter()
            .find(|r| r.0 == phase && r.1 == dir && r.3 == native)
            .map_or(native, |r| r.2)
    }
}

const V774: HopSpec = HopSpec {
    wire: PacketTable::v1_21_11,
    native: PacketTable::v26_1,
    to_native: Remap::v774_to_v775,
    from_native: Remap::v775_to_v774,
    kinds: Some(Remap::v775_to_v777),
    patch: patch_774,
    inbound: &[
        (Phase::Game, "set_time", body!(set_time)),
        (Phase::Game, "level_chunk_with_light", body!(level_chunk)),
        (Phase::Game, "block_update", body!(block_update)),
        (
            Phase::Game,
            "section_blocks_update",
            body!(section_blocks_update),
        ),
        (Phase::Game, "set_entity_data", body!(entity_data)),
        (
            Phase::Game,
            "container_set_content",
            body!(container_set_content),
        ),
        (Phase::Game, "container_set_slot", body!(container_set_slot)),
        (Phase::Game, "set_cursor_item", body!(set_cursor_item)),
        (
            Phase::Game,
            "set_player_inventory",
            body!(set_player_inventory),
        ),
        (Phase::Game, "set_equipment", body!(set_equipment)),
        (Phase::Game, "add_entity", body!(add_entity)),
        (Phase::Game, "block_event", body!(block_event)),
        (Phase::Game, "award_stats", body!(award_stats)),
        (Phase::Game, "level_event", body!(level_event)),
        (Phase::Game, "level_particles", body!(level_particles)),
        (Phase::Game, "explode", body!(explode)),
        (Phase::Game, "sound", body!(sound)),
        (Phase::Game, "sound_entity", body!(sound)),
        (Phase::Game, "update_recipes", body!(update_recipes)),
        (Phase::Configuration, "update_tags", body!(update_tags)),
        (Phase::Game, "update_tags", body!(update_tags)),
        (
            Phase::Game,
            "update_advancements",
            body!(update_advancements),
        ),
    ],
    outbound: &[
        (Phase::Game, "attack", "interact", attack),
        (Phase::Game, "interact", "interact", interact_use),
        (
            Phase::Game,
            "container_click",
            "container_click",
            container_click,
        ),
        (
            Phase::Game,
            "set_creative_mode_slot",
            "set_creative_mode_slot",
            creative_slot,
        ),
    ],
    outbound_as: &[],
    renamed: &[],
};

/// One phase's id maps and rewrites.
struct PhaseHop {
    /// Wire clientbound id to native id, `None` where native has no such packet.
    inbound: Box<[Option<u32>]>,
    /// Native serverbound id to wire id, `None` where the wire has no such packet.
    outbound: Box<[Option<u32>]>,
    inbound_rewrite: Box<[Option<Rewrite>]>,
    outbound_rewrite: Box<[Option<(Option<u32>, OutRewrite)>]>,
    outbound_as: Box<[Option<OutRewriteAs>]>,
    /// Nothing in this phase moves or changes shape.
    passthrough: bool,
}

pub(crate) struct Hop {
    ids: Ids,
    wire: &'static PacketTable,
    native: &'static PacketTable,
    phases: [PhaseHop; 5],
    trace: bool,
}

fn phase_of(phase: ConnectionProtocol) -> Phase {
    match phase {
        ConnectionProtocol::Handshake => Phase::Handshake,
        ConnectionProtocol::Status => Phase::Status,
        ConnectionProtocol::Login => Phase::Login,
        ConnectionProtocol::Configuration => Phase::Configuration,
        ConnectionProtocol::Game => Phase::Game,
    }
}

impl Hop {
    pub(crate) fn v767() -> &'static Hop {
        static HOP: OnceLock<Hop> = OnceLock::new();
        HOP.get_or_init(|| Hop::build(&super::v767::SPEC))
    }

    pub(crate) fn v774() -> &'static Hop {
        static HOP: OnceLock<Hop> = OnceLock::new();
        HOP.get_or_init(|| Hop::build(&V774))
    }

    pub(crate) fn v775() -> &'static Hop {
        static HOP: OnceLock<Hop> = OnceLock::new();
        HOP.get_or_init(|| Hop::build(&super::v775::SPEC))
    }

    fn build(spec: &HopSpec) -> Hop {
        let old = (spec.wire)();
        let new = (spec.native)();
        let phases = Phase::ALL.map(|phase| {
            let inbound: Box<[Option<u32>]> = (0..old.count(phase, Direction::Clientbound))
                .map(|wire| {
                    let name = old
                        .name_of(phase, Direction::Clientbound, wire as u32)
                        .expect("in range");
                    let name = spec.renamed_to_native(phase, Direction::Clientbound, name);
                    new.id(phase, Direction::Clientbound, name)
                })
                .collect();
            let outbound: Box<[Option<u32>]> = (0..new.count(phase, Direction::Serverbound))
                .map(|native| {
                    let name = new
                        .name_of(phase, Direction::Serverbound, native as u32)
                        .expect("in range");
                    let name = spec.renamed_to_wire(phase, Direction::Serverbound, name);
                    old.id(phase, Direction::Serverbound, name)
                })
                .collect();

            let mut inbound_rewrite: Box<[Option<Rewrite>]> =
                vec![None; new.count(phase, Direction::Clientbound)].into_boxed_slice();
            for &(_, name, rewrite) in spec.inbound.iter().filter(|e| e.0 == phase) {
                let native = new
                    .id(phase, Direction::Clientbound, name)
                    .unwrap_or_else(|| panic!("{phase:?} has no native clientbound {name}"));
                assert!(
                    inbound_rewrite[native as usize].replace(rewrite).is_none(),
                    "{name} is rewritten inbound twice"
                );
            }
            let mut outbound_rewrite: Box<[Option<(Option<u32>, OutRewrite)>]> =
                vec![None; new.count(phase, Direction::Serverbound)].into_boxed_slice();
            for &(_, name, wire_name, rewrite) in spec.outbound.iter().filter(|e| e.0 == phase) {
                let native = new
                    .id(phase, Direction::Serverbound, name)
                    .unwrap_or_else(|| panic!("{phase:?} has no native serverbound {name}"));
                let wire = old.id(phase, Direction::Serverbound, wire_name);
                assert!(
                    outbound_rewrite[native as usize]
                        .replace((wire, rewrite))
                        .is_none(),
                    "{name} is rewritten outbound twice"
                );
            }

            let identity = |map: &[Option<u32>], other: usize| {
                map.len() == other && map.iter().enumerate().all(|(i, id)| *id == Some(i as u32))
            };
            let mut outbound_as: Box<[Option<OutRewriteAs>]> =
                vec![None; new.count(phase, Direction::Serverbound)].into_boxed_slice();
            for &(_, name, rewrite) in spec.outbound_as.iter().filter(|e| e.0 == phase) {
                let native = new
                    .id(phase, Direction::Serverbound, name)
                    .unwrap_or_else(|| panic!("{phase:?} has no native serverbound {name}"));
                assert!(
                    outbound_rewrite[native as usize].is_none()
                        && outbound_as[native as usize].replace(rewrite).is_none(),
                    "{name} is rewritten outbound twice"
                );
            }

            let passthrough = identity(&inbound, new.count(phase, Direction::Clientbound))
                && identity(&outbound, old.count(phase, Direction::Serverbound))
                && inbound_rewrite.iter().all(Option::is_none)
                && outbound_rewrite.iter().all(Option::is_none)
                && outbound_as.iter().all(Option::is_none);
            PhaseHop {
                inbound,
                outbound,
                inbound_rewrite,
                outbound_rewrite,
                outbound_as,
                passthrough,
            }
        });

        Hop {
            ids: Ids {
                to_native: (spec.to_native)(),
                from_native: (spec.from_native)(),
                kinds: spec.kinds.map(|kinds| kinds()),
                patch: spec.patch,
            },
            wire: old,
            native: new,
            phases,
            trace: crate::diag::debug_on("proto"),
        }
    }

    #[cfg(test)]
    pub(super) fn ids(&self) -> &Ids {
        &self.ids
    }

    pub(crate) fn inbound(&self, phase: ConnectionProtocol, raw: Box<[u8]>) -> Box<[u8]> {
        let key = phase_of(phase);
        let hop = &self.phases[key as usize];
        if hop.passthrough {
            if self.trace {
                passed_through(self.native, "in", key, &raw);
            }
            return raw;
        }
        let mut r = Reader::new(&raw);
        let Some(wire_id) = r.varint().and_then(|id| u32::try_from(id).ok()) else {
            return raw;
        };
        let Some(&slot) = hop.inbound.get(wire_id as usize) else {
            return raw;
        };
        let Some(native_id) = slot else {
            if self.trace {
                self.trace_frame("in", key, Direction::Clientbound, wire_id, None, false);
            }
            return Box::new([]);
        };
        let body = r.rest();

        let rewrite = hop
            .inbound_rewrite
            .get(native_id as usize)
            .copied()
            .flatten();
        let rewritten = rewrite.and_then(|rewrite| rewrite(&self.ids, body));
        if rewrite.is_some() && rewritten.is_none() {
            self.unread_once(key, native_id, body);
        }

        let target = match &rewritten {
            Some(Rewritten::Body(_)) | None => Some(native_id),
            Some(Rewritten::As(name, _)) => self.native.id(key, Direction::Clientbound, name),
            Some(Rewritten::Drop) => None,
        };
        if self.trace {
            let rewrote = rewritten.is_some();
            self.trace_frame("in", key, Direction::Clientbound, wire_id, target, rewrote);
        }
        match (rewritten, target) {
            (Some(Rewritten::Body(body) | Rewritten::As(_, body)), Some(id)) => frame(id, &body),
            (Some(_), _) => Box::new([]),
            (None, _) if native_id != wire_id => frame(native_id, body),
            (None, _) => raw,
        }
    }

    pub(crate) fn outbound(&self, phase: ConnectionProtocol, raw: Box<[u8]>) -> Box<[u8]> {
        let key = phase_of(phase);
        let hop = &self.phases[key as usize];
        if hop.passthrough {
            if self.trace {
                passed_through(self.native, "out", key, &raw);
            }
            return raw;
        }
        let mut r = Reader::new(&raw);
        let Some(native_id) = r.varint().and_then(|id| u32::try_from(id).ok()) else {
            return raw;
        };
        let body = r.rest();

        if let Some(&Some(rewrite)) = hop.outbound_as.get(native_id as usize) {
            let target = rewrite(&self.ids, body).and_then(|(name, body)| {
                Some((self.wire.id(key, Direction::Serverbound, name)?, body))
            });
            if self.trace {
                let wire_id = target.as_ref().map(|(id, _)| *id);
                let rewrote = target.is_some();
                self.trace_frame(
                    "out",
                    key,
                    Direction::Serverbound,
                    native_id,
                    wire_id,
                    rewrote,
                );
            }
            return match target {
                Some((wire_id, body)) => frame(wire_id, &body),
                None => Box::new([]),
            };
        }

        if let Some(&Some((wire_id, rewrite))) = hop.outbound_rewrite.get(native_id as usize) {
            let body = rewrite(&self.ids, body);
            if self.trace {
                self.trace_frame(
                    "out",
                    key,
                    Direction::Serverbound,
                    native_id,
                    wire_id.filter(|_| body.is_some()),
                    body.is_some(),
                );
            }
            if body.is_none() {
                self.unsent_once(key, native_id, raw.len());
            }
            return match (body, wire_id) {
                (Some(body), Some(wire_id)) => frame(wire_id, &body),
                _ => Box::new([]),
            };
        }

        let wire_id = hop.outbound.get(native_id as usize).copied().flatten();
        if self.trace {
            self.trace_frame(
                "out",
                key,
                Direction::Serverbound,
                native_id,
                wire_id,
                false,
            );
        }
        match wire_id {
            Some(wire_id) if wire_id != native_id => frame(wire_id, body),
            Some(_) => raw,
            None => Box::new([]),
        }
    }

    /// Says once per packet kind that this hop's rewrite couldn't read one,
    /// so it went on as it came (and likely won't decode).
    fn unread_once(&self, phase: Phase, native_id: u32, body: &[u8]) {
        let len = body.len();
        static SEEN: std::sync::Mutex<Vec<(i32, i32, Phase, u32)>> =
            std::sync::Mutex::new(Vec::new());
        let key = (
            self.wire.version().protocol,
            self.native.version().protocol,
            phase,
            native_id,
        );
        let mut seen = SEEN.lock().unwrap();
        if seen.contains(&key) {
            return;
        }
        seen.push(key);
        let name = self
            .native
            .name_of(phase, Direction::Clientbound, native_id)
            .unwrap_or("?");
        crate::log_warn!(
            "proto",
            "the {} -> {} hop couldn't rewrite {name} ({len} bytes); it went on as it came: {}",
            self.wire.version().name,
            self.native.version().name,
            body.iter()
                .take(2048)
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        );
    }

    /// Says once per packet kind that this hop couldn't rewrite one of
    /// ours, so the server never got it.
    fn unsent_once(&self, phase: Phase, native_id: u32, len: usize) {
        static SEEN: std::sync::Mutex<Vec<(i32, i32, Phase, u32)>> =
            std::sync::Mutex::new(Vec::new());
        let key = (
            self.wire.version().protocol,
            self.native.version().protocol,
            phase,
            native_id,
        );
        let mut seen = SEEN.lock().unwrap();
        if seen.contains(&key) {
            return;
        }
        seen.push(key);
        let name = self
            .native
            .name_of(phase, Direction::Serverbound, native_id)
            .unwrap_or("?");
        crate::log_warn!(
            "proto",
            "the {} -> {} hop couldn't rewrite our {name} ({len} bytes); it wasn't sent",
            self.wire.version().name,
            self.native.version().name
        );
    }

    fn trace_frame(
        &self,
        way: &str,
        phase: Phase,
        dir: Direction,
        from: u32,
        to: Option<u32>,
        body: bool,
    ) {
        let (from_table, to_table) = match dir {
            Direction::Clientbound => (self.wire, self.native),
            Direction::Serverbound => (self.native, self.wire),
        };
        let name = |table: &PacketTable, id: Option<u32>| match id {
            Some(id) => table
                .name_of(phase, dir, id)
                .map_or_else(|| format!("?{id}"), |name| format!("{name}({id})")),
            None => "suppressed".to_owned(),
        };
        crate::log_debug!(
            "proto",
            "{way} {phase:?} {} -> {}{} ({} -> {})",
            name(from_table, Some(from)),
            name(to_table, to),
            if body { " +body" } else { "" },
            from_table.version().protocol,
            to_table.version().protocol,
        );
    }
}

fn passed_through(native: &PacketTable, way: &str, phase: Phase, raw: &[u8]) {
    let dir = if way == "in" {
        Direction::Clientbound
    } else {
        Direction::Serverbound
    };
    let id = Reader::new(raw).varint().unwrap_or(-1);
    let name = u32::try_from(id)
        .ok()
        .and_then(|id| native.name_of(phase, dir, id))
        .unwrap_or("?");
    crate::log_debug!("proto", "{way} {phase:?} {name}({id}) passed through");
}

/// The hops from the server's version up to azalea's, applied in order on the
/// way in and in reverse on the way out.
pub(crate) struct Translator {
    hops: &'static [&'static Hop],
}

impl Translator {
    pub(crate) fn for_protocol(protocol: i32) -> Option<Self> {
        static V775: OnceLock<[&'static Hop; 1]> = OnceLock::new();
        static V774: OnceLock<[&'static Hop; 2]> = OnceLock::new();
        static V767: OnceLock<[&'static Hop; 3]> = OnceLock::new();
        let hops: &'static [&'static Hop] = match protocol {
            775 => V775.get_or_init(|| [Hop::v775()]),
            774 => V774.get_or_init(|| [Hop::v774(), Hop::v775()]),
            767 => V767.get_or_init(|| [Hop::v767(), Hop::v774(), Hop::v775()]),
            _ => return None,
        };
        Some(Self { hops })
    }
}

/// How many ids vanilla has in `space` in the server's own numbering, when
/// it's translated: where a modded server's own entries start.
pub(crate) fn wire_vanilla_count(protocol: i32, space: IdSpace) -> Option<i32> {
    let hops = Translator::for_protocol(protocol)?.hops;
    Some(hops.first()?.ids.to_native.count(space))
}

/// A registry id as a translated server numbers it, carried through every
/// hop to the native numbering: a vanilla entry to its native id, a modded
/// one shifted past the native range as packets carry it. `None` for a
/// vanilla entry the native version doesn't have.
pub(crate) fn native_registry_id(protocol: i32, space: IdSpace, id: i32) -> Option<i32> {
    match Translator::for_protocol(protocol) {
        Some(t) => t
            .hops
            .iter()
            .try_fold(id, |id, hop| shifted(&hop.ids, space, id)),
        None => Some(id),
    }
}

impl azalea::connection::PacketTranslator for Translator {
    fn inbound(&mut self, phase: ConnectionProtocol, mut raw: Box<[u8]>) -> Box<[u8]> {
        for hop in self.hops {
            if raw.is_empty() {
                break;
            }
            raw = hop.inbound(phase, raw);
        }
        raw
    }

    fn outbound(&mut self, phase: ConnectionProtocol, mut raw: Box<[u8]>) -> Box<[u8]> {
        for hop in self.hops.iter().rev() {
            if raw.is_empty() {
                break;
            }
            raw = hop.outbound(phase, raw);
        }
        raw
    }
}

pub(super) fn frame(id: u32, body: &[u8]) -> Box<[u8]> {
    let mut out = Vec::with_capacity(varint_len(id as i32) + body.len());
    write_varint(&mut out, id as i32);
    out.extend_from_slice(body);
    out.into_boxed_slice()
}

fn set_time(_ids: &Ids, body: &[u8]) -> Option<Box<[u8]>> {
    let mut r = Reader::new(body);
    let game_time = r.take(8)?;
    let day_time = r.u64()? as i64;
    let ticking = r.u8()? != 0;

    let mut out = Vec::with_capacity(24);
    out.extend_from_slice(game_time);
    write_varint(&mut out, 1);
    write_varint(&mut out, 0);
    write_varlong(&mut out, day_time);
    out.extend_from_slice(&0f32.to_be_bytes());
    out.extend_from_slice(&if ticking { 1f32 } else { 0f32 }.to_be_bytes());
    Some(out.into_boxed_slice())
}

fn interact(body: &[u8], attacking: bool) -> Option<Box<[u8]>> {
    let mut r = Reader::new(body);
    let entity_id = r.varint()?;

    let (hand, secondary) = if attacking {
        (None, false)
    } else {
        let hand = r.varint()?;
        skip_lp_vec3(&mut r)?;
        (Some(hand), r.u8()? != 0)
    };

    let mut out = Vec::with_capacity(8);
    write_varint(&mut out, entity_id);
    match hand {
        Some(hand) => {
            write_varint(&mut out, ACTION_INTERACT);
            write_varint(&mut out, hand);
        }
        None => write_varint(&mut out, ACTION_ATTACK),
    }
    out.push(u8::from(secondary));
    Some(out.into_boxed_slice())
}

fn attack(_ids: &Ids, body: &[u8]) -> Option<Box<[u8]>> {
    interact(body, true)
}

fn interact_use(_ids: &Ids, body: &[u8]) -> Option<Box<[u8]>> {
    interact(body, false)
}

pub(super) fn state(ids: &Ids, id: i32) -> Option<i32> {
    shifted(ids, IdSpace::BlockState, id)
}

pub(super) fn block(ids: &Ids, id: i32) -> Option<i32> {
    shifted(ids, IdSpace::Block, id)
}

/// An id past the wire's vanilla range is a modded server's own: it keeps
/// its distance past the native vanilla range, where the native side keeps
/// modded ids (`docs/MULTIVERSION_PLAN.md` 3.5).
pub(super) fn shifted(ids: &Ids, space: IdSpace, id: i32) -> Option<i32> {
    ids.to_native.map(space, id).or_else(|| {
        let wire = ids.to_native.count(space);
        if id < wire {
            return None;
        }
        (id - wire).checked_add(ids.from_native.count(space))
    })
}

/// `shifted` undone: a native id back to the server's, a modded one (past
/// vanilla's ids) moved back past the server's vanilla ids.
pub(super) fn unshifted(ids: &Ids, space: IdSpace, id: i32) -> Option<i32> {
    ids.from_native.map(space, id).or_else(|| {
        let native = ids.from_native.count(space);
        if id < native {
            return None;
        }
        (id - native).checked_add(ids.to_native.count(space))
    })
}

pub(super) fn skip_lp_vec3(r: &mut Reader) -> Option<()> {
    let flags = r.u8()?;
    if flags != 0 {
        r.take(5)?;
        if flags & 4 != 0 {
            r.varint()?;
        }
    }
    Some(())
}

pub(super) fn copy_payload(
    r: &mut Reader,
    out: &mut Vec<u8>,
    probe: &mut Vec<u8>,
    native: i32,
    read: impl Fn(&mut std::io::Cursor<&[u8]>) -> bool,
) -> Option<()> {
    // A short window first: copying the whole rest per value is quadratic
    // over a list. A read that fits the window reads alike on the rest.
    const WINDOW: usize = 256;
    let rest = r.rest();
    probe.clear();
    write_varint(probe, native);
    let prefix = probe.len();
    for window in [WINDOW, usize::MAX] {
        let take = rest.len().min(window);
        probe.truncate(prefix);
        probe.extend_from_slice(&rest[..take]);
        let mut cursor = std::io::Cursor::new(&probe[..]);
        if read(&mut cursor) {
            let length = usize::try_from(cursor.position())
                .ok()?
                .checked_sub(prefix)?;
            out.extend_from_slice(r.take(length)?);
            return Some(());
        }
        if take == rest.len() {
            break;
        }
    }
    None
}

pub(super) fn particle(
    ids: &Ids,
    r: &mut Reader,
    out: &mut Vec<u8>,
    probe: &mut Vec<u8>,
) -> Option<()> {
    let native = shifted(ids, IdSpace::ParticleType, r.varint()?)?;
    write_varint(out, native);
    let kind = ids.kind(IdSpace::ParticleType, native)?;

    match ParticleKind::from_u32(u32::try_from(kind).ok()?)? {
        ParticleKind::Block
        | ParticleKind::BlockMarker
        | ParticleKind::FallingDust
        | ParticleKind::DustPillar
        | ParticleKind::BlockCrumble => {
            let id = state(ids, r.varint()?)?;
            write_varint(out, id);
        }
        ParticleKind::Item => template(ids, r, out)?,
        _ => copy_payload(r, out, probe, kind, |cursor| {
            azalea::entity::particle::Particle::azalea_read(cursor).is_ok()
        })?,
    }
    Some(())
}

pub(super) fn sound_holder(ids: &Ids, r: &mut Reader, out: &mut Vec<u8>) -> Option<()> {
    let raw = r.varint()?;
    if raw == 0 {
        write_varint(out, 0);
        let name = r.count()?;
        write_varint(out, name as i32);
        out.extend_from_slice(r.take(name)?);
        let ranged = r.u8()?;
        out.push(ranged);
        if ranged != 0 {
            out.extend_from_slice(r.take(4)?);
        }
        return Some(());
    }
    let id = raw.checked_sub(1)?;
    // A mod's sound event: past this hop's table, so no native id names it.
    // Sent inline by its synced name instead, which the client plays from
    // the mod's package (`audio::load_mod_sounds`).
    if ids.to_native.map(IdSpace::SoundEvent, id).is_none()
        && id >= ids.to_native.count(IdSpace::SoundEvent)
        && let Some(Some(Some(name))) = u32::try_from(id).ok().map(|id| {
            crate::protocol::wire_registry_name(
                crate::protocol::registries::RegistryId::SoundEvent,
                id,
            )
        })
    {
        write_varint(out, 0);
        write_varint(out, name.len() as i32);
        out.extend_from_slice(name.as_bytes());
        out.push(0);
        return Some(());
    }
    let moved = shifted(ids, IdSpace::SoundEvent, id)?;
    write_varint(out, moved + 1);
    Some(())
}

const SERIALIZER_ITEM_STACK: i32 = 7;
const SERIALIZER_BLOCK_STATE: i32 = 14;
const SERIALIZER_OPTIONAL_BLOCK_STATE: i32 = 15;
const SERIALIZER_PARTICLE: i32 = 16;
const SERIALIZER_PARTICLES: i32 = 17;

/// The slot layout: a count, then the item and its patch when not empty.
pub(super) fn item_stack(ids: &Ids, r: &mut Reader, out: &mut Vec<u8>) -> Option<()> {
    let count = r.varint()?;
    write_varint(out, count);
    if count <= 0 {
        return Some(());
    }
    item(ids, r, out)?;
    (ids.patch)(ids, r, out)
}

/// The `ItemStackTemplate` layout nested stacks use: item, count, patch.
/// Advancements as 1.21.11 sends them, their icons (stacks) made 26.1's
/// templates. Nothing else in the packet changed.
fn update_advancements(ids: &Ids, body: &[u8]) -> Option<Box<[u8]>> {
    let mut r = Reader::new(body);
    let mut out = Vec::with_capacity(body.len());
    let copy = |r: &mut Reader, out: &mut Vec<u8>, n: usize| -> Option<()> {
        out.extend_from_slice(r.take(n)?);
        Some(())
    };
    let nbt = |r: &mut Reader, out: &mut Vec<u8>| -> Option<()> {
        let start = r.pos();
        r.skip_nbt()?;
        out.extend_from_slice(r.slice_from(start));
        Some(())
    };
    copy(&mut r, &mut out, 1)?;
    let added = r.count()?;
    write_varint(&mut out, added as i32);
    for _ in 0..added {
        identifier(&mut r, &mut out)?;
        let parent = r.u8()?;
        out.push(parent);
        if parent != 0 {
            identifier(&mut r, &mut out)?;
        }
        let display = r.u8()?;
        out.push(display);
        if display != 0 {
            nbt(&mut r, &mut out)?;
            nbt(&mut r, &mut out)?;
            stack_as_template(ids, &mut r, &mut out, false)?;
            write_varint(&mut out, r.varint()?);
            let flags = r.take(4)?;
            out.extend_from_slice(flags);
            if flags[3] & 1 != 0 {
                identifier(&mut r, &mut out)?;
            }
            copy(&mut r, &mut out, 8)?;
        }
        let groups = r.count()?;
        write_varint(&mut out, groups as i32);
        for _ in 0..groups {
            let names = r.count()?;
            write_varint(&mut out, names as i32);
            for _ in 0..names {
                identifier(&mut r, &mut out)?;
            }
        }
        copy(&mut r, &mut out, 1)?;
    }
    out.extend_from_slice(r.rest());
    Some(out.into_boxed_slice())
}

/// A 1.21.11 stack (count, item, patch) as 26.1's template (item, count,
/// patch). In an optional slot an empty stack becomes "absent".
fn stack_as_template(ids: &Ids, r: &mut Reader, out: &mut Vec<u8>, optional: bool) -> Option<()> {
    let count = r.varint()?;
    if optional {
        if count <= 0 {
            out.push(0);
            return Some(());
        }
        out.push(1);
    }
    item(ids, r, out)?;
    write_varint(out, count);
    (ids.patch)(ids, r, out)
}

pub(super) fn template(ids: &Ids, r: &mut Reader, out: &mut Vec<u8>) -> Option<()> {
    item(ids, r, out)?;
    write_varint(out, r.varint()?);
    (ids.patch)(ids, r, out)
}

/// 26.1 component ids whose payload azalea can no longer read: the first two
/// were removed in 26.3 and the last changed shape.
pub(super) const MAP_COLOR_775: i32 = 45;
pub(super) const SWING_ANIMATION_775: i32 = 40;
pub(super) const POT_DECORATIONS_775: i32 = 74;

fn patch_774(ids: &Ids, r: &mut Reader, out: &mut Vec<u8>) -> Option<()> {
    let with_payload = r.count()?;
    let without = r.count()?;
    write_varint(out, with_payload as i32);
    write_varint(out, without as i32);

    for _ in 0..with_payload {
        let native = shifted(ids, IdSpace::DataComponentType, r.varint()?)?;
        write_varint(out, native);
        match native {
            MAP_COLOR_775 => out.extend_from_slice(r.take(4)?),
            SWING_ANIMATION_775 => {
                write_varint(out, r.varint()?);
                write_varint(out, r.varint()?);
            }
            POT_DECORATIONS_775 => {
                let sides = r.count()?;
                write_varint(out, sides as i32);
                for _ in 0..sides {
                    item(ids, r, out)?;
                }
            }
            _ => {
                let kind = ids.kind(IdSpace::DataComponentType, native)?;
                let kind = DataComponentKind::from_u32(u32::try_from(kind).ok()?)?;
                component_payload(ids, kind, r, out)?;
            }
        }
    }
    for _ in 0..without {
        let native = shifted(ids, IdSpace::DataComponentType, r.varint()?)?;
        write_varint(out, native);
    }
    Some(())
}

/// Copies a payload both sides lay out alike, walking the stacks that
/// container-like components hold so their item ids move too.
pub(super) fn component_payload(
    ids: &Ids,
    kind: DataComponentKind,
    r: &mut Reader,
    out: &mut Vec<u8>,
) -> Option<()> {
    // Up to 1.21.11 these held stacks (count, item, patch); 26.1 holds
    // templates (item, count, patch), absent where a slot is empty.
    let stacks_on_wire = ids.to_native.from().protocol < 775;
    let one = |r: &mut Reader, out: &mut Vec<u8>, optional: bool| -> Option<()> {
        if stacks_on_wire {
            stack_as_template(ids, r, out, optional)
        } else {
            if optional {
                let present = r.u8()?;
                out.push(present);
                if present == 0 {
                    return Some(());
                }
            }
            template(ids, r, out)
        }
    };
    match kind {
        DataComponentKind::Container => {
            let slots = r.count()?;
            write_varint(out, slots as i32);
            for _ in 0..slots {
                one(r, out, true)?;
            }
        }
        DataComponentKind::BundleContents | DataComponentKind::ChargedProjectiles => {
            let stacks = r.count()?;
            write_varint(out, stacks as i32);
            for _ in 0..stacks {
                one(r, out, false)?;
            }
        }
        DataComponentKind::UseRemainder => one(r, out, false)?,
        _ => {
            let mut cursor = std::io::Cursor::new(r.rest());
            azalea_inventory::components::DataComponentUnion::skip_as(kind, &mut cursor).ok()?;
            let length = usize::try_from(cursor.position()).ok()?;
            out.extend_from_slice(r.take(length)?);
        }
    }
    Some(())
}

/// Tags name their entries by id, and the registries tags cover most are the
/// ones that shift between versions. An entry with no counterpart is left out.
pub(super) fn update_tags(ids: &Ids, body: &[u8]) -> Option<Box<[u8]>> {
    let mut r = Reader::new(body);
    let mut out = Vec::with_capacity(body.len());
    let registries = r.count()?;
    write_varint(&mut out, registries as i32);
    for _ in 0..registries {
        let name_len = r.count()?;
        let name = r.take(name_len)?;
        write_varint(&mut out, name_len as i32);
        out.extend_from_slice(name);
        let space = match name.strip_prefix(b"minecraft:").unwrap_or(name) {
            b"block" => Some(IdSpace::Block),
            b"item" => Some(IdSpace::Item),
            b"entity_type" => Some(IdSpace::EntityType),
            b"game_event" => Some(IdSpace::GameEvent),
            b"block_entity_type" => Some(IdSpace::BlockEntityType),
            b"mob_effect" => Some(IdSpace::MobEffect),
            b"potion" => Some(IdSpace::Potion),
            b"attribute" => Some(IdSpace::Attribute),
            b"particle_type" => Some(IdSpace::ParticleType),
            b"sound_event" => Some(IdSpace::SoundEvent),
            b"data_component_type" => Some(IdSpace::DataComponentType),
            _ => None,
        };
        let tags = r.count()?;
        write_varint(&mut out, tags as i32);
        for _ in 0..tags {
            identifier(&mut r, &mut out)?;
            let entries = r.count()?;
            let mut moved = Vec::with_capacity(entries);
            for _ in 0..entries {
                let id = r.varint()?;
                match space {
                    // `shifted`: a mod's entries (past vanilla's ids) stay, renumbered.
                    Some(space) => moved.extend(shifted(ids, space, id)),
                    None => moved.push(id),
                }
            }
            write_varint(&mut out, moved.len() as i32);
            for id in moved {
                write_varint(&mut out, id);
            }
        }
    }
    (r.remaining() == 0).then(|| out.into_boxed_slice())
}

pub(super) fn entity_data(ids: &Ids, body: &[u8]) -> Option<Box<[u8]>> {
    let mut r = Reader::new(body);
    let mut out = Vec::with_capacity(body.len() + 8);
    write_varint(&mut out, r.varint()?);

    let mut probe = Vec::new();
    loop {
        let index = r.u8()?;
        out.push(index);
        if index == 0xFF {
            return Some(out.into_boxed_slice());
        }
        let serializer = shifted(ids, IdSpace::EntityDataSerializer, r.varint()?)?;
        write_varint(&mut out, serializer);

        match serializer {
            SERIALIZER_ITEM_STACK => {
                item_stack(ids, &mut r, &mut out)?;
                continue;
            }
            SERIALIZER_BLOCK_STATE | SERIALIZER_OPTIONAL_BLOCK_STATE => {
                let id = state(ids, r.varint()?)?;
                write_varint(&mut out, id);
                continue;
            }
            SERIALIZER_PARTICLE => {
                particle(ids, &mut r, &mut out, &mut probe)?;
                continue;
            }
            SERIALIZER_PARTICLES => {
                let count = r.count()?;
                write_varint(&mut out, count as i32);
                for _ in 0..count {
                    particle(ids, &mut r, &mut out, &mut probe)?;
                }
                continue;
            }
            _ => {}
        }

        let kind = ids.kind(IdSpace::EntityDataSerializer, serializer)?;
        copy_payload(&mut r, &mut out, &mut probe, kind, |cursor| {
            azalea::entity::EntityDataValue::azalea_read(cursor).is_ok()
        })?;
    }
}

pub(super) fn stacks(
    ids: &Ids,
    body: &[u8],
    header: usize,
    counted: bool,
    trailing: usize,
) -> Option<Box<[u8]>> {
    let mut r = Reader::new(body);
    let mut out = Vec::with_capacity(body.len() + 16);
    for _ in 0..header {
        write_varint(&mut out, r.varint()?);
    }
    let count = if counted {
        let count = r.count()?;
        write_varint(&mut out, count as i32);
        count
    } else {
        1
    };
    for _ in 0..count {
        item_stack(ids, &mut r, &mut out)?;
    }
    for _ in 0..trailing {
        item_stack(ids, &mut r, &mut out)?;
    }
    Some(out.into_boxed_slice())
}

pub(super) fn container_set_content(ids: &Ids, body: &[u8]) -> Option<Box<[u8]>> {
    stacks(ids, body, 2, true, 1)
}

pub(super) fn set_cursor_item(ids: &Ids, body: &[u8]) -> Option<Box<[u8]>> {
    stacks(ids, body, 0, false, 0)
}

pub(super) fn set_player_inventory(ids: &Ids, body: &[u8]) -> Option<Box<[u8]>> {
    stacks(ids, body, 1, false, 0)
}

const SLOT_DISPLAY_TO_NATIVE: [i32; 8] = [0, 1, 4, 5, 6, 8, 9, 10];

const SLOT_DISPLAY_ITEM: i32 = 2;
const SLOT_DISPLAY_ITEM_STACK: i32 = 3;
const SLOT_DISPLAY_TAG: i32 = 4;
const SLOT_DISPLAY_SMITHING_TRIM: i32 = 5;
const SLOT_DISPLAY_WITH_REMAINDER: i32 = 6;
const SLOT_DISPLAY_COMPOSITE: i32 = 7;

fn update_recipes(ids: &Ids, body: &[u8]) -> Option<Box<[u8]>> {
    let mut r = Reader::new(body);
    let mut out = Vec::with_capacity(body.len() + 64);

    let sets = r.count()?;
    write_varint(&mut out, sets as i32);
    for _ in 0..sets {
        identifier(&mut r, &mut out)?;
        let items = r.count()?;
        write_varint(&mut out, items as i32);
        for _ in 0..items {
            item(ids, &mut r, &mut out)?;
        }
    }

    let entries = r.count()?;
    write_varint(&mut out, entries as i32);
    for _ in 0..entries {
        ingredient(ids, &mut r, &mut out)?;
        slot_display(ids, &mut r, &mut out)?;
    }

    (r.remaining() == 0).then(|| out.into_boxed_slice())
}

pub(super) fn identifier(r: &mut Reader, out: &mut Vec<u8>) -> Option<()> {
    let len = r.count()?;
    write_varint(out, len as i32);
    out.extend_from_slice(r.take(len)?);
    Some(())
}

pub(super) fn item(ids: &Ids, r: &mut Reader, out: &mut Vec<u8>) -> Option<()> {
    let id = shifted(ids, IdSpace::Item, r.varint()?)?;
    write_varint(out, id);
    Some(())
}

pub(super) fn ingredient(ids: &Ids, r: &mut Reader, out: &mut Vec<u8>) -> Option<()> {
    let size = r.count()?;
    write_varint(out, size as i32);
    if size == 0 {
        return identifier(r, out);
    }
    for _ in 1..size {
        item(ids, r, out)?;
    }
    Some(())
}

fn slot_display(ids: &Ids, r: &mut Reader, out: &mut Vec<u8>) -> Option<()> {
    let kind = r.varint()?;
    let native = *SLOT_DISPLAY_TO_NATIVE.get(usize::try_from(kind).ok()?)?;
    write_varint(out, native);
    match kind {
        SLOT_DISPLAY_ITEM => item(ids, r, out)?,
        SLOT_DISPLAY_ITEM_STACK => {
            let mut stack = Vec::new();
            item_stack(ids, r, &mut stack)?;
            let mut s = Reader::new(&stack);
            let count = s.varint()?;
            if count <= 0 {
                return None;
            }
            write_varint(out, s.varint()?);
            write_varint(out, count);
            out.extend_from_slice(s.rest());
        }
        SLOT_DISPLAY_TAG => identifier(r, out)?,
        SLOT_DISPLAY_SMITHING_TRIM => {
            slot_display(ids, r, out)?;
            slot_display(ids, r, out)?;
            let pattern = r.varint()?;
            if pattern == 0 {
                return None;
            }
            write_varint(out, pattern);
        }
        SLOT_DISPLAY_WITH_REMAINDER => {
            slot_display(ids, r, out)?;
            slot_display(ids, r, out)?;
        }
        SLOT_DISPLAY_COMPOSITE => {
            let count = r.count()?;
            write_varint(out, count as i32);
            for _ in 0..count {
                slot_display(ids, r, out)?;
            }
        }
        _ => {}
    }
    Some(())
}

pub(super) fn container_set_slot(ids: &Ids, body: &[u8]) -> Option<Box<[u8]>> {
    let mut r = Reader::new(body);
    let mut out = Vec::with_capacity(body.len() + 4);
    write_varint(&mut out, r.varint()?);
    write_varint(&mut out, r.varint()?);
    out.extend_from_slice(r.take(2)?);
    item_stack(ids, &mut r, &mut out)?;
    Some(out.into_boxed_slice())
}

pub(super) fn set_equipment(ids: &Ids, body: &[u8]) -> Option<Box<[u8]>> {
    let mut r = Reader::new(body);
    let mut out = Vec::with_capacity(body.len() + 8);
    write_varint(&mut out, r.varint()?);
    loop {
        let slot = r.u8()?;
        out.push(slot);
        item_stack(ids, &mut r, &mut out)?;
        if slot & 0x80 == 0 {
            return Some(out.into_boxed_slice());
        }
    }
}

pub(super) fn hashed_stack(ids: &Ids, r: &mut Reader, out: &mut Vec<u8>) -> Option<bool> {
    let present = r.u8()?;
    out.push(present);
    if present == 0 {
        return Some(true);
    }

    let mut ok = true;
    back(ids, IdSpace::Item, r.varint()?, out, &mut ok);
    write_varint(out, r.varint()?);
    // `HashedPatchMap`: the added map (count, then type and hash each),
    // then the removed set.
    let added = r.count()?;
    write_varint(out, added as i32);
    for _ in 0..added {
        back(ids, IdSpace::DataComponentType, r.varint()?, out, &mut ok);
        out.extend_from_slice(r.take(4)?);
    }
    let removed = r.count()?;
    write_varint(out, removed as i32);
    for _ in 0..removed {
        back(ids, IdSpace::DataComponentType, r.varint()?, out, &mut ok);
    }
    Some(ok)
}

pub(super) fn back(ids: &Ids, space: IdSpace, raw: i32, out: &mut Vec<u8>, ok: &mut bool) {
    let id = unshifted(ids, space, raw);
    *ok &= id.is_some();
    write_varint(out, id.unwrap_or_default());
}

pub(super) fn container_click(ids: &Ids, body: &[u8]) -> Option<Box<[u8]>> {
    let mut r = Reader::new(body);
    let mut out = Vec::with_capacity(body.len());
    write_varint(&mut out, r.varint()?);
    write_varint(&mut out, r.varint()?);
    out.extend_from_slice(r.take(2 + 1)?);
    write_varint(&mut out, r.varint()?);

    let count = r.count()?;
    let mut slots = Vec::new();
    let mut ok = true;
    for _ in 0..count {
        slots.extend_from_slice(r.take(2)?);
        ok &= hashed_stack(ids, &mut r, &mut slots)?;
    }
    if ok {
        write_varint(&mut out, count as i32);
        out.extend_from_slice(&slots);
    } else {
        write_varint(&mut out, 0);
    }

    let carried = out.len();
    if !hashed_stack(ids, &mut r, &mut out)? {
        out.truncate(carried);
        out.push(0);
    }
    Some(out.into_boxed_slice())
}

pub(super) fn creative_slot(ids: &Ids, body: &[u8]) -> Option<Box<[u8]>> {
    let mut r = Reader::new(body);
    let mut out = Vec::with_capacity(body.len() + 4);
    out.extend_from_slice(r.take(2)?);

    let count = r.varint()?;
    write_varint(&mut out, count);
    if count <= 0 {
        return Some(out.into_boxed_slice());
    }

    let Some(item) = unshifted(ids, IdSpace::Item, r.varint()?) else {
        crate::log_warn!(
            "net",
            "clearing a creative slot: this server has no id for what was put in it"
        );
        out.truncate(2);
        write_varint(&mut out, 0);
        return Some(out.into_boxed_slice());
    };
    write_varint(&mut out, item);

    let with_payload = r.count()?;
    let without = r.count()?;
    write_varint(&mut out, with_payload as i32);
    write_varint(&mut out, without as i32);
    for _ in 0..with_payload {
        let kind = unshifted(ids, IdSpace::DataComponentType, r.varint()?)?;
        write_varint(&mut out, kind);
        let length = r.count()?;
        write_varint(&mut out, length as i32);
        out.extend_from_slice(r.take(length)?);
    }
    for _ in 0..without {
        let kind = unshifted(ids, IdSpace::DataComponentType, r.varint()?)?;
        write_varint(&mut out, kind);
    }
    Some(out.into_boxed_slice())
}

fn level_particles(ids: &Ids, body: &[u8]) -> Option<Box<[u8]>> {
    const HEADER: usize = 1 + 1 + 3 * 8 + 4 * 4 + 4;
    let mut r = Reader::new(body);
    let mut out = Vec::with_capacity(body.len() + 4);
    out.extend_from_slice(r.take(HEADER)?);
    particle(ids, &mut r, &mut out, &mut Vec::new())?;
    Some(out.into_boxed_slice())
}

pub(super) fn explode(ids: &Ids, body: &[u8]) -> Option<Box<[u8]>> {
    let mut r = Reader::new(body);
    let mut out = Vec::with_capacity(body.len() + 8);
    out.extend_from_slice(r.take(3 * 8 + 4 + 4)?);
    let knockback = r.u8()?;
    out.push(knockback);
    if knockback != 0 {
        out.extend_from_slice(r.take(3 * 8)?);
    }

    let mut probe = Vec::new();
    particle(ids, &mut r, &mut out, &mut probe)?;
    sound_holder(ids, &mut r, &mut out)?;

    let count = r.count()?;
    write_varint(&mut out, count as i32);
    for _ in 0..count {
        particle(ids, &mut r, &mut out, &mut probe)?;
        out.extend_from_slice(r.take(4 + 4)?);
        write_varint(&mut out, r.varint()?);
    }
    Some(out.into_boxed_slice())
}

pub(super) fn sound(ids: &Ids, body: &[u8]) -> Option<Box<[u8]>> {
    let mut r = Reader::new(body);
    let mut out = Vec::with_capacity(body.len() + 2);
    sound_holder(ids, &mut r, &mut out)?;
    out.extend_from_slice(r.rest());
    Some(out.into_boxed_slice())
}

pub(super) fn block_event(ids: &Ids, body: &[u8]) -> Option<Box<[u8]>> {
    let mut r = Reader::new(body);
    let mut out = Vec::with_capacity(body.len() + 1);
    out.extend_from_slice(r.take(8 + 1 + 1)?);
    let id = block(ids, r.varint()?)?;
    write_varint(&mut out, id);
    Some(out.into_boxed_slice())
}

const STAT_MINED: i32 = 0;
const STAT_DROPPED: i32 = 5;

pub(super) fn award_stats(ids: &Ids, body: &[u8]) -> Option<Box<[u8]>> {
    let mut r = Reader::new(body);
    let count = r.count()?;
    let mut out = Vec::with_capacity(body.len() + count);
    write_varint(&mut out, count as i32);
    for _ in 0..count {
        let kind = r.varint()?;
        write_varint(&mut out, kind);
        let value = r.varint()?;
        let value = match kind {
            STAT_MINED => block(ids, value)?,
            k if (STAT_MINED + 1..=STAT_DROPPED).contains(&k) => {
                shifted(ids, IdSpace::Item, value)?
            }
            _ => value,
        };
        write_varint(&mut out, value);
        write_varint(&mut out, r.varint()?);
    }
    Some(out.into_boxed_slice())
}

fn add_entity(ids: &Ids, body: &[u8]) -> Option<Box<[u8]>> {
    let mut r = Reader::new(body);
    r.varint()?;
    r.take(16)?;
    let native = shifted(ids, IdSpace::EntityType, r.varint()?)?;
    if ids.kind(IdSpace::EntityType, native)? != EntityKind::FallingBlock.to_u32() as i32 {
        return None;
    }
    r.take(3 * 8)?;
    skip_lp_vec3(&mut r)?;
    r.take(3)?;

    let head = r.slice_from(0);
    let data = state(ids, r.varint()?)?;
    let mut out = Vec::with_capacity(head.len() + varint_len(data));
    out.extend_from_slice(head);
    write_varint(&mut out, data);
    Some(out.into_boxed_slice())
}

const LEVEL_EVENT_DESTROY_BLOCK: u32 = 2001;
const LEVEL_EVENT_BRUSH_COMPLETE: u32 = 3008;

pub(super) fn level_event(ids: &Ids, body: &[u8]) -> Option<Box<[u8]>> {
    let mut r = Reader::new(body);
    let event = r.take(4)?;
    let kind = u32::from_be_bytes(event.try_into().ok()?);
    if !matches!(kind, LEVEL_EVENT_DESTROY_BLOCK | LEVEL_EVENT_BRUSH_COMPLETE) {
        return None;
    }
    let pos = r.take(8)?;
    let data = state(ids, i32::from_be_bytes(r.take(4)?.try_into().ok()?))?;

    let mut out = Vec::with_capacity(body.len());
    out.extend_from_slice(event);
    out.extend_from_slice(pos);
    out.extend_from_slice(&data.to_be_bytes());
    out.extend_from_slice(r.rest());
    Some(out.into_boxed_slice())
}

pub(super) fn block_update(ids: &Ids, body: &[u8]) -> Option<Box<[u8]>> {
    let mut r = Reader::new(body);
    let pos = r.take(8)?;
    let id = state(ids, r.varint()?)?;
    let mut out = Vec::with_capacity(8 + varint_len(id));
    out.extend_from_slice(pos);
    write_varint(&mut out, id);
    Some(out.into_boxed_slice())
}

pub(super) fn section_blocks_update(ids: &Ids, body: &[u8]) -> Option<Box<[u8]>> {
    let mut r = Reader::new(body);
    let section = r.take(8)?;
    let count = r.count()?;

    let mut out = Vec::with_capacity(body.len() + count);
    out.extend_from_slice(section);
    write_varint(&mut out, count as i32);
    for _ in 0..count {
        let packed = r.varlong()? as u64;
        let id = state(ids, i32::try_from(packed >> 12).ok()?)?;
        write_varlong(
            &mut out,
            ((i64::from(id) as u64) << 12 | (packed & 0xFFF)) as i64,
        );
    }
    Some(out.into_boxed_slice())
}

pub(super) const SECTION_STATES: usize = 4096;
pub(super) const SECTION_BIOMES: usize = 64;
pub(super) const STATES_INDIRECT_MAX: u8 = 8;
pub(super) const BIOMES_INDIRECT_MAX: u8 = 3;

fn level_chunk(ids: &Ids, body: &[u8]) -> Option<Box<[u8]>> {
    match rewrite_level_chunk(ids, body) {
        Ok(out) => Some(out),
        Err(why) => {
            crate::log_error!(
                "proto",
                "{why}. The 774 body is passing through untranslated and will not \
                 decode as 775; that column is lost"
            );
            None
        }
    }
}

fn rewrite_level_chunk(ids: &Ids, body: &[u8]) -> Result<Box<[u8]>, String> {
    let mut r = Reader::new(body);
    let pos = r
        .u64()
        .ok_or_else(|| "a chunk packet ended before its position".to_owned())?;
    let (x, z) = ((pos >> 32) as i32, pos as i32);
    let short = |what: &str| format!("chunk {x},{z} ended early reading {what}");

    let heightmaps = r.count().ok_or_else(|| short("the heightmap count"))?;
    for _ in 0..heightmaps {
        r.varint().ok_or_else(|| short("a heightmap kind"))?;
        let longs = r.count().ok_or_else(|| short("a heightmap length"))?;
        r.take(longs.checked_mul(8).ok_or_else(|| short("a heightmap"))?)
            .ok_or_else(|| short("a heightmap"))?;
    }
    let head = r.slice_from(0);
    let length = r.count().ok_or_else(|| short("the section blob length"))?;
    let blob = r.take(length).ok_or_else(|| short("the section blob"))?;
    let tail = r.rest();

    let sections = sections(ids, blob).map_err(|why| {
        format!("chunk {x},{z} was not translated: {why} (the blob is {length} bytes)")
    })?;
    let mut out = Vec::with_capacity(head.len() + 5 + sections.len() + tail.len());
    out.extend_from_slice(head);
    let length = i32::try_from(sections.len())
        .map_err(|_| format!("chunk {x},{z} rewrote to a blob too long to length-prefix"))?;
    write_varint(&mut out, length);
    out.extend_from_slice(&sections);
    out.extend_from_slice(tail);
    Ok(out.into_boxed_slice())
}

#[derive(Debug)]
pub(super) enum Bail {
    Short,
    NoTarget(i32),
    TooWide { id: i32, bits: u8 },
}

#[derive(Debug)]
pub(super) struct Failure {
    bail: Bail,
    section: usize,
    part: &'static str,
    at: usize,
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "section {} {}, at blob byte {}: ",
            self.section, self.part, self.at
        )?;
        match self.bail {
            Bail::Short => write!(f, "the blob ended early"),
            Bail::NoTarget(id) => {
                write!(
                    f,
                    "block state {id} has no counterpart in the newer version"
                )
            }
            Bail::TooWide { id, bits } => write!(
                f,
                "block state {id} moved to an id too wide for the {bits}-bit \
                 container the server packed"
            ),
        }
    }
}

pub(super) fn sections(ids: &Ids, blob: &[u8]) -> Result<Vec<u8>, Failure> {
    remap_sections(ids, blob, false)
}

/// Rewrites every section's block states. A wire older than 26.1 has no fluid
/// count, so one is added.
pub(super) fn remap_sections(
    ids: &Ids,
    blob: &[u8],
    fluid_count_on_wire: bool,
) -> Result<Vec<u8>, Failure> {
    let counts = if fluid_count_on_wire { 4 } else { 2 };
    let mut r = Reader::new(blob);
    let mut out = Vec::with_capacity(blob.len() + 64);
    let mut section = 0;
    while r.remaining() > 0 {
        let Some(count) = r.take(counts) else {
            let bail = Bail::Short;
            return Err(Failure {
                bail,
                section,
                part: "the block count",
                at: r.pos(),
            });
        };
        out.extend_from_slice(count);
        if !fluid_count_on_wire {
            out.extend_from_slice(&[0, 0]);
        }
        if let Err(bail) = container(
            ids,
            &mut r,
            &mut out,
            SECTION_STATES,
            STATES_INDIRECT_MAX,
            true,
        ) {
            return Err(Failure {
                bail,
                section,
                part: "block states",
                at: r.pos(),
            });
        }
        if let Err(bail) = container(
            ids,
            &mut r,
            &mut out,
            SECTION_BIOMES,
            BIOMES_INDIRECT_MAX,
            false,
        ) {
            return Err(Failure {
                bail,
                section,
                part: "biomes",
                at: r.pos(),
            });
        }
        section += 1;
    }
    Ok(out)
}

pub(super) fn container(
    ids: &Ids,
    r: &mut Reader,
    out: &mut Vec<u8>,
    size: usize,
    indirect_max: u8,
    remap: bool,
) -> Result<(), Bail> {
    let bits = r.u8().ok_or(Bail::Short)?;
    let direct = bits > indirect_max && remap;
    // A direct container is read at the width of the reader's own registry,
    // which is wider than the server's once enough states were added.
    let out_bits = if direct {
        bits.max(native_state_bits(ids))
    } else {
        bits
    };
    out.push(out_bits);

    let id = |r: &mut Reader, out: &mut Vec<u8>| -> Result<(), Bail> {
        let raw = r.varint().ok_or(Bail::Short)?;
        let moved = if remap {
            state(ids, raw).ok_or(Bail::NoTarget(raw))?
        } else {
            raw
        };
        write_varint(out, moved);
        Ok(())
    };

    if bits == 0 {
        id(r, out)?;
        return Ok(());
    }
    if bits <= indirect_max {
        let entries = r.count().ok_or(Bail::Short)?;
        write_varint(out, entries as i32);
        for _ in 0..entries {
            id(r, out)?;
        }
    }

    let per_long = 64 / usize::from(bits);
    let longs = size.div_ceil(per_long);
    let packed = r
        .take(longs.checked_mul(8).ok_or(Bail::Short)?)
        .ok_or(Bail::Short)?;

    if !direct {
        out.extend_from_slice(packed);
        return Ok(());
    }

    let mask = (1u64 << bits) - 1;
    let out_mask = (1u64 << out_bits) - 1;
    let out_per_long = 64 / usize::from(out_bits);
    let mut word_out = 0u64;
    let mut filled = 0;
    let mut index = 0;
    for word in packed.chunks_exact(8) {
        let word = u64::from_be_bytes(word.try_into().map_err(|_| Bail::Short)?);
        for slot in 0..per_long {
            if index >= size {
                break;
            }
            let raw = i32::try_from((word >> (slot * usize::from(bits))) & mask)
                .map_err(|_| Bail::Short)?;
            let moved = state(ids, raw).ok_or(Bail::NoTarget(raw))?;
            let moved = u64::try_from(moved).map_err(|_| Bail::TooWide { id: raw, bits })?;
            if moved > out_mask {
                return Err(Bail::TooWide {
                    id: raw,
                    bits: out_bits,
                });
            }
            word_out |= moved << (filled * usize::from(out_bits));
            filled += 1;
            if filled == out_per_long {
                out.extend_from_slice(&word_out.to_be_bytes());
                word_out = 0;
                filled = 0;
            }
            index += 1;
        }
    }
    if filled > 0 {
        out.extend_from_slice(&word_out.to_be_bytes());
    }
    Ok(())
}

/// The bit width a reader on the native side gives a direct block-state
/// container: enough for every state its registry has.
fn native_state_bits(ids: &Ids) -> u8 {
    let states = ids.from_native.count(IdSpace::BlockState).max(2);
    (u32::BITS - (states as u32 - 1).leading_zeros()) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hop() -> &'static Hop {
        Hop::v774()
    }

    fn ids() -> &'static Ids {
        &hop().ids
    }

    fn native_serverbound(name: &str) -> u32 {
        PacketTable::v26_1()
            .id(Phase::Game, Direction::Serverbound, name)
            .unwrap_or_else(|| panic!("775 has {name}"))
    }

    #[test]
    fn every_inbound_id_lands_on_the_same_name() {
        let h = hop();
        let old = PacketTable::v1_21_11();
        let new = PacketTable::v26_1();
        for wire in 0..old.count(Phase::Game, Direction::Clientbound) {
            let name = old
                .name_of(Phase::Game, Direction::Clientbound, wire as u32)
                .unwrap();
            let native = h.phases[Phase::Game as usize].inbound[wire].expect("775 has it");
            assert_eq!(
                new.name_of(Phase::Game, Direction::Clientbound, native),
                Some(name),
                "774 clientbound {wire} ({name}) landed wrong"
            );
        }
    }

    #[test]
    fn every_outbound_id_lands_on_the_same_name_or_is_suppressed() {
        let h = hop();
        let old = PacketTable::v1_21_11();
        let new = PacketTable::v26_1();
        let mut suppressed = Vec::new();
        for native in 0..new.count(Phase::Game, Direction::Serverbound) {
            let name = new
                .name_of(Phase::Game, Direction::Serverbound, native as u32)
                .unwrap();
            match h.phases[Phase::Game as usize].outbound[native] {
                Some(wire) => assert_eq!(
                    old.name_of(Phase::Game, Direction::Serverbound, wire),
                    Some(name)
                ),
                None => suppressed.push(name),
            }
        }
        suppressed.sort_unstable();
        assert_eq!(
            suppressed,
            ["attack", "set_game_rule", "spectate_entity"],
            "774 has no packet of any of these names"
        );
    }

    #[test]
    fn attack_is_rewritten_rather_than_suppressed() {
        let h = hop();
        let mut frame = Vec::new();
        write_varint(&mut frame, native_serverbound("attack") as i32);
        write_varint(&mut frame, 99);
        let out = h.outbound(ConnectionProtocol::Game, frame.into_boxed_slice());
        assert!(!out.is_empty(), "attacking must reach the server");

        let old = PacketTable::v1_21_11();
        let mut r = Reader::new(&out);
        assert_eq!(
            old.name_of(
                Phase::Game,
                Direction::Serverbound,
                r.varint().unwrap() as u32
            ),
            Some("interact")
        );
        assert_eq!(r.varint(), Some(99));
        assert_eq!(r.varint(), Some(ACTION_ATTACK));
    }

    #[test]
    fn a_packet_774_never_had_is_dropped() {
        let h = hop();
        let native = PacketTable::v26_1();
        for name in ["set_game_rule", "spectate_entity"] {
            let id = native
                .id(Phase::Game, Direction::Serverbound, name)
                .unwrap_or_else(|| panic!("775 has {name}"));
            let mut frame = Vec::new();
            write_varint(&mut frame, id as i32);
            frame.push(0);
            assert!(
                h.outbound(ConnectionProtocol::Game, frame.into_boxed_slice())
                    .is_empty(),
                "{name} has no 774 id and must not be sent at someone else's"
            );
        }
    }

    #[test]
    fn a_chained_774_stack_lands_on_777_ids() {
        let mut body = Vec::new();
        write_varint(&mut body, 1);
        write_varint(&mut body, ITEM_AT_THE_SEAM);
        write_varint(&mut body, 0);
        write_varint(&mut body, 0);
        let mut middle = Vec::new();
        item_stack(ids(), &mut Reader::new(&body), &mut middle).unwrap();
        let mut out = Vec::new();
        item_stack(Hop::v775().ids(), &mut Reader::new(&middle), &mut out).unwrap();

        let mut cursor = std::io::Cursor::new(&out[..]);
        let stack = azalea_inventory::ItemStack::azalea_read(&mut cursor).unwrap();
        let expected = Remap::v775_to_v777()
            .map(IdSpace::Item, ITEM_AT_THE_SEAM + 1)
            .unwrap();
        assert_eq!(stack.kind().to_u32() as i32, expected);
    }

    #[test]
    fn tags_move_by_their_registry() {
        let mut body = Vec::new();
        write_varint(&mut body, 2);
        for (registry, id) in [
            ("minecraft:item", ITEM_AT_THE_SEAM),
            ("minecraft:dialog", 7),
        ] {
            write_varint(&mut body, registry.len() as i32);
            body.extend_from_slice(registry.as_bytes());
            write_varint(&mut body, 1);
            write_varint(&mut body, 3);
            body.extend_from_slice(b"a:b");
            write_varint(&mut body, 1);
            write_varint(&mut body, id);
        }
        let out = update_tags(ids(), &body).expect("a whole packet");
        let mut r = Reader::new(&out);
        r.count();
        for (registry, id) in [
            ("minecraft:item", ITEM_AT_THE_SEAM + 1),
            ("minecraft:dialog", 7),
        ] {
            assert_eq!(r.count().and_then(|n| r.take(n)), Some(registry.as_bytes()));
            r.count();
            r.count().and_then(|n| r.take(n));
            assert_eq!(r.count(), Some(1));
            assert_eq!(r.varint(), Some(id), "{registry}");
        }
    }

    #[test]
    fn the_other_phases_pass_through() {
        let h = hop();
        for phase in [
            ConnectionProtocol::Handshake,
            ConnectionProtocol::Status,
            ConnectionProtocol::Login,
            ConnectionProtocol::Configuration,
        ] {
            let raw: Box<[u8]> = Box::new([0x01, 0xAA, 0xBB]);
            assert_eq!(&*h.inbound(phase, raw.clone()), &*raw);
            assert_eq!(&*h.outbound(phase, raw.clone()), &*raw);
        }
    }

    #[test]
    fn a_truncated_frame_is_passed_through_untouched() {
        let h = hop();
        for raw in [vec![], vec![0x80], vec![0xFF, 0xFF]] {
            let raw: Box<[u8]> = raw.into_boxed_slice();
            assert_eq!(&*h.inbound(ConnectionProtocol::Game, raw.clone()), &*raw);
        }
    }

    #[test]
    fn set_time_becomes_a_one_entry_clock_map() {
        let mut body = Vec::new();
        body.extend_from_slice(&1234u64.to_be_bytes());
        body.extend_from_slice(&600u64.to_be_bytes());
        body.push(1);
        let out = set_time(ids(), &body).expect("17 bytes is a whole packet");

        let mut r = Reader::new(&out);
        assert_eq!(r.u64(), Some(1234));
        assert_eq!(r.count(), Some(1), "exactly one clock, for the fallback");
        assert_eq!(r.varint(), Some(0));
        assert_eq!(r.varint(), Some(600), "day time became total ticks");
        assert_eq!(r.take(4), Some(&0f32.to_be_bytes()[..]));
        assert_eq!(r.take(4), Some(&1f32.to_be_bytes()[..]));
        assert_eq!(r.remaining(), 0);
    }

    #[test]
    fn a_frozen_day_time_becomes_a_rate_of_zero() {
        let mut body = Vec::new();
        body.extend_from_slice(&0u64.to_be_bytes());
        body.extend_from_slice(&18000u64.to_be_bytes());
        body.push(0);
        let out = set_time(ids(), &body).unwrap();
        let mut r = Reader::new(&out);
        r.u64();
        r.count();
        r.varint();
        assert_eq!(r.varint(), Some(18000));
        r.take(4);
        assert_eq!(r.take(4), Some(&0f32.to_be_bytes()[..]));
    }

    #[test]
    fn a_short_set_time_does_not_rewrite() {
        assert!(set_time(ids(), &[0u8; 16]).is_none());
    }

    #[test]
    fn attack_becomes_an_interact_action() {
        let mut body = Vec::new();
        write_varint(&mut body, 42);
        let out = interact(&body, true).unwrap();
        let mut r = Reader::new(&out);
        assert_eq!(r.varint(), Some(42));
        assert_eq!(r.varint(), Some(ACTION_ATTACK));
        assert_eq!(r.u8(), Some(0), "775 carries no sneaking flag to forward");
        assert_eq!(r.remaining(), 0);
    }

    #[test]
    fn interact_keeps_the_hand_and_drops_the_location() {
        for location in [
            vec![0x00],
            vec![0x01, 0x02, 0xAA, 0xBB, 0xCC, 0xDD],
            vec![0x05, 0x02, 0xAA, 0xBB, 0xCC, 0xDD, 0x81, 0x01],
        ] {
            let mut body = Vec::new();
            write_varint(&mut body, 7);
            write_varint(&mut body, 1);
            body.extend_from_slice(&location);
            body.push(1);
            let out = interact(&body, false)
                .unwrap_or_else(|| panic!("location {location:?} was not skipped"));
            let mut r = Reader::new(&out);
            assert_eq!(r.varint(), Some(7));
            assert_eq!(r.varint(), Some(ACTION_INTERACT));
            assert_eq!(r.varint(), Some(1), "off hand survived");
            assert_eq!(r.u8(), Some(1), "sneaking survived");
            assert_eq!(r.remaining(), 0);
        }
    }

    const BELOW_FIRST_RUN: i32 = 100;
    const FIRST_RUN: i32 = 1381;
    const SECOND_RUN: i32 = 2500;
    const LAST_RUN: i32 = 20000;

    fn moved(id: i32) -> i32 {
        state(ids(), id).unwrap_or_else(|| panic!("774 state {id} does not map"))
    }

    fn container_bytes(bits: u8, palette: &[i32], packed: &[u64]) -> Vec<u8> {
        let mut out = vec![bits];
        if bits == 0 {
            write_varint(&mut out, palette[0]);
            return out;
        }
        if !palette.is_empty() {
            write_varint(&mut out, palette.len() as i32);
            for id in palette {
                write_varint(&mut out, *id);
            }
        }
        for word in packed {
            out.extend_from_slice(&word.to_be_bytes());
        }
        out
    }

    fn empty_biomes() -> Vec<u8> {
        container_bytes(0, &[7], &[])
    }

    fn section_bytes(states: &[u8]) -> Vec<u8> {
        let mut out = vec![0x01, 0x00];
        out.extend_from_slice(states);
        out.extend_from_slice(&empty_biomes());
        out
    }

    #[test]
    fn a_section_gains_a_fluid_count_and_keeps_its_block_count() {
        let out = sections(
            ids(),
            &section_bytes(&container_bytes(0, &[FIRST_RUN], &[])),
        )
        .expect("a whole section");
        let mut r = Reader::new(&out);
        assert_eq!(r.take(2), Some(&[0x01, 0x00][..]), "block count survived");
        assert_eq!(r.take(2), Some(&[0x00, 0x00][..]), "fluid count was added");
        assert_eq!(r.u8(), Some(0), "still a single-value palette");
        assert_eq!(r.varint(), Some(moved(FIRST_RUN)));
    }

    #[test]
    fn an_indirect_palette_is_remapped_and_its_indices_are_not() {
        let palette = [BELOW_FIRST_RUN, FIRST_RUN, SECOND_RUN, LAST_RUN];
        let packed = [0x0123_4567_89AB_CDEFu64; 4096 / (64 / 4)];
        let states = container_bytes(4, &palette, &packed);
        let out = sections(ids(), &section_bytes(&states)).expect("a whole section");

        let mut r = Reader::new(&out);
        r.take(4);
        assert_eq!(r.u8(), Some(4));
        assert_eq!(r.count(), Some(palette.len()));
        for id in palette {
            assert_eq!(r.varint(), Some(moved(id)));
        }
        for word in packed {
            assert_eq!(
                r.u64(),
                Some(word),
                "an index into the palette is not an id and must not move"
            );
        }
    }

    #[test]
    fn a_direct_palette_is_unpacked_remapped_and_repacked() {
        const BITS: usize = 15;
        let per_long = 64 / BITS;
        let ids: Vec<i32> = (0..SECTION_STATES)
            .map(|i| match i % 4 {
                0 => BELOW_FIRST_RUN,
                1 => FIRST_RUN,
                2 => SECOND_RUN,
                _ => LAST_RUN,
            })
            .collect();

        let pack = |values: &[i32]| -> Vec<u64> {
            let mut out = vec![0u64; SECTION_STATES.div_ceil(per_long)];
            for (i, id) in values.iter().enumerate() {
                out[i / per_long] |= (*id as u64) << ((i % per_long) * BITS);
            }
            out
        };

        let states = container_bytes(BITS as u8, &[], &pack(&ids));
        let out = sections(self::ids(), &section_bytes(&states)).expect("a whole section");

        let expected: Vec<i32> = ids.iter().map(|id| moved(*id)).collect();
        let mut r = Reader::new(&out);
        r.take(4);
        assert_eq!(r.u8(), Some(BITS as u8), "the width did not need to change");
        for word in pack(&expected) {
            assert_eq!(r.u64(), Some(word));
        }
    }

    #[test]
    fn every_section_in_the_blob_is_rewritten() {
        let one = section_bytes(&container_bytes(0, &[FIRST_RUN], &[]));
        let blob: Vec<u8> = one.iter().chain(&one).chain(&one).copied().collect();
        let out = sections(ids(), &blob).expect("three whole sections");
        assert_eq!(out.len(), blob.len() + 3 * 2, "one fluid count each");
        let mut r = Reader::new(&out);
        for _ in 0..3 {
            r.take(4);
            r.u8();
            assert_eq!(r.varint(), Some(moved(FIRST_RUN)));
            r.u8();
            r.varint();
        }
        assert_eq!(r.remaining(), 0);
    }

    #[test]
    fn the_chunk_packet_keeps_its_head_and_tail() {
        let blob = section_bytes(&container_bytes(0, &[SECOND_RUN], &[]));
        let tail = [0xDEu8, 0xAD, 0xBE, 0xEF];

        let mut body = Vec::new();
        body.extend_from_slice(&1i32.to_be_bytes());
        body.extend_from_slice(&(-2i32).to_be_bytes());
        write_varint(&mut body, 1);
        write_varint(&mut body, 4);
        write_varint(&mut body, 2);
        body.extend_from_slice(&7u64.to_be_bytes());
        body.extend_from_slice(&9u64.to_be_bytes());
        let head_len = body.len();
        write_varint(&mut body, blob.len() as i32);
        body.extend_from_slice(&blob);
        body.extend_from_slice(&tail);

        let out = level_chunk(ids(), &body).expect("a whole chunk");
        assert_eq!(&out[..head_len], &body[..head_len], "head is untouched");
        let mut r = Reader::new(&out[head_len..]);
        assert_eq!(
            r.count(),
            Some(blob.len() + 2),
            "the length prefix grew by the one fluid count"
        );
        r.take(blob.len() + 2);
        assert_eq!(r.rest(), tail, "block entities and light are untouched");
    }

    #[test]
    fn a_truncated_chunk_does_not_rewrite() {
        assert!(level_chunk(ids(), &[]).is_none());
        assert!(matches!(
            sections(ids(), &[0x01]),
            Err(Failure {
                bail: Bail::Short,
                ..
            })
        ));
        let short = sections(ids(), &section_bytes(&container_bytes(4, &[1], &[0; 2])));
        assert!(matches!(
            short,
            Err(Failure {
                bail: Bail::Short,
                section: 0,
                part: "block states",
                ..
            })
        ));
    }

    #[test]
    fn a_modded_state_keeps_its_distance_past_the_native_range() {
        let wire = ids().to_native.count(IdSpace::BlockState);
        let native = ids().from_native.count(IdSpace::BlockState);
        assert_eq!(state(ids(), wire), Some(native));
        assert_eq!(state(ids(), wire + 9), Some(native + 9));
        assert_eq!(state(ids(), -1), None);
        assert_eq!(state(ids(), i32::MAX), None, "no overflow");

        let single = sections(ids(), &section_bytes(&container_bytes(0, &[wire], &[])));
        assert!(single.is_ok());
        let indirect = sections(
            ids(),
            &section_bytes(&container_bytes(4, &[wire], &[0; 256])),
        );
        assert!(indirect.is_ok());
    }

    #[test]
    fn an_unmappable_state_says_which_id_stopped_it() {
        let single = sections(ids(), &section_bytes(&container_bytes(0, &[-1], &[])));
        assert!(matches!(
            single,
            Err(Failure {
                bail: Bail::NoTarget(-1),
                part: "block states",
                ..
            })
        ));
    }

    #[test]
    fn a_rewritten_column_decodes_as_775() {
        let palette = [BELOW_FIRST_RUN, FIRST_RUN, SECOND_RUN, LAST_RUN];
        let one = section_bytes(&container_bytes(4, &palette, &[0x3210_3210_3210_3210; 256]));
        let mut blob = Vec::new();
        for _ in 0..24 {
            blob.extend_from_slice(&one);
        }

        let out = sections(ids(), &blob).expect("a whole column");
        let chunk = azalea_world::Chunk::read_with_dimension_height(
            &mut std::io::Cursor::new(&out[..]),
            384,
            -64,
            &[],
        )
        .expect("azalea decodes the rewritten column");
        assert_eq!(chunk.sections.len(), 24, "one section per sixteen blocks");
        assert_eq!(
            chunk.sections[0].fluid_count, 0,
            "the invented fluid count landed where 775 reads it"
        );
    }

    #[test]
    fn the_failure_names_its_section() {
        let good = section_bytes(&container_bytes(0, &[FIRST_RUN], &[]));
        let bad = section_bytes(&container_bytes(0, &[-1], &[]));
        let mut blob = good.clone();
        blob.extend_from_slice(&good);
        blob.extend_from_slice(&bad);
        assert!(matches!(
            sections(ids(), &blob),
            Err(Failure {
                bail: Bail::NoTarget(_),
                section: 2,
                ..
            })
        ));
    }

    #[test]
    fn a_block_update_moves_its_state() {
        let mut body = vec![0u8; 8];
        body[7] = 0x2A;
        write_varint(&mut body, LAST_RUN);
        let out = block_update(ids(), &body).unwrap();
        let mut r = Reader::new(&out);
        assert_eq!(r.take(8), Some(&body[..8]), "the position is untouched");
        assert_eq!(r.varint(), Some(moved(LAST_RUN)));
        assert_eq!(r.remaining(), 0);
    }

    #[test]
    fn a_section_update_moves_states_and_keeps_positions() {
        let changes = [
            (FIRST_RUN, 0xABCu64),
            (SECOND_RUN, 0x001),
            (LAST_RUN, 0xFFF),
        ];
        let mut body = vec![0u8; 8];
        write_varint(&mut body, changes.len() as i32);
        for (id, pos) in changes {
            write_varlong(&mut body, ((id as u64) << 12 | pos) as i64);
        }

        let out = section_blocks_update(ids(), &body).unwrap();
        let mut r = Reader::new(&out);
        assert_eq!(r.take(8), Some(&[0u8; 8][..]));
        assert_eq!(r.count(), Some(changes.len()));
        for (id, pos) in changes {
            let packed = r.varlong().unwrap() as u64;
            assert_eq!(packed & 0xFFF, pos, "the position moved");
            assert_eq!(i32::try_from(packed >> 12).unwrap(), moved(id));
        }
        assert_eq!(r.remaining(), 0);
    }

    #[test]
    fn an_impossible_state_does_not_rewrite() {
        let mut body = vec![0u8; 8];
        write_varint(&mut body, -1);
        assert!(block_update(ids(), &body).is_none());
    }

    const ITEM_AT_THE_SEAM: i32 = 230;
    const COMPONENT_AT_THE_SEAM: i32 = 41;
    const COW_VARIANT_774: i32 = 22;
    const COW_VARIANT_775: i32 = 23;

    fn translated(f: impl FnOnce(&mut Reader, &mut Vec<u8>) -> Option<()>, body: &[u8]) -> Vec<u8> {
        let mut r = Reader::new(body);
        let mut out = Vec::new();
        f(&mut r, &mut out).expect("a whole value");
        assert_eq!(r.remaining(), 0, "the walker did not consume the input");
        out
    }

    #[test]
    fn the_item_stack_serializer_is_where_we_think() {
        let mut probe = Vec::new();
        write_varint(&mut probe, SERIALIZER_ITEM_STACK);
        write_varint(&mut probe, 0);
        let mut cursor = std::io::Cursor::new(&probe[..]);
        assert!(matches!(
            azalea::entity::EntityDataValue::azalea_read(&mut cursor),
            Ok(azalea::entity::EntityDataValue::ItemStack(_))
        ));
    }

    #[test]
    fn an_empty_stack_is_a_count_and_nothing_else() {
        let mut body = Vec::new();
        write_varint(&mut body, 0);
        assert_eq!(translated(|r, out| item_stack(ids(), r, out), &body), body);
    }

    #[test]
    fn a_stack_moves_its_item_and_its_component_names() {
        let mut body = Vec::new();
        write_varint(&mut body, 3);
        write_varint(&mut body, ITEM_AT_THE_SEAM);
        write_varint(&mut body, 0);
        write_varint(&mut body, 2);
        write_varint(&mut body, COMPONENT_AT_THE_SEAM - 1);
        write_varint(&mut body, COMPONENT_AT_THE_SEAM);

        let out = translated(|r, out| item_stack(ids(), r, out), &body);
        let mut r = Reader::new(&out);
        assert_eq!(r.varint(), Some(3), "the count is not an id");
        assert_eq!(r.varint(), Some(ITEM_AT_THE_SEAM + 1));
        assert_eq!(r.count(), Some(0));
        assert_eq!(r.count(), Some(2));
        assert_eq!(
            r.varint(),
            Some(COMPONENT_AT_THE_SEAM - 1),
            "below the seam"
        );
        assert_eq!(r.varint(), Some(COMPONENT_AT_THE_SEAM + 1), "at it");
        assert_eq!(r.remaining(), 0);
    }

    #[test]
    fn a_component_past_the_seam_keeps_its_payload() {
        let native = Remap::v777_to_v775()
            .map(
                IdSpace::DataComponentType,
                DataComponentKind::MapId.to_u32() as i32,
            )
            .expect("map_id exists in 775");
        let wire = Remap::v775_to_v774()
            .map(IdSpace::DataComponentType, native)
            .expect("775 map_id exists in 774");
        assert_ne!(wire, native, "pick a component that actually moved");

        let mut body = Vec::new();
        write_varint(&mut body, 1);
        write_varint(&mut body, 0);
        write_varint(&mut body, 1);
        write_varint(&mut body, 0);
        write_varint(&mut body, wire);
        write_varint(&mut body, 1234);

        let out = translated(|r, out| item_stack(ids(), r, out), &body);
        let mut r = Reader::new(&out);
        r.varint();
        r.varint();
        assert_eq!(r.count(), Some(1));
        assert_eq!(r.count(), Some(0));
        assert_eq!(r.varint(), Some(native), "the component moved");
        assert_eq!(r.varint(), Some(1234), "and its payload came with it");
        assert_eq!(r.remaining(), 0);
    }

    #[test]
    fn entity_metadata_moves_serializer_ids_and_keeps_values() {
        let mut body = Vec::new();
        write_varint(&mut body, 77);
        body.push(0);
        write_varint(&mut body, 0);
        body.push(0x1F);
        body.push(9);
        write_varint(&mut body, COW_VARIANT_774);
        write_varint(&mut body, 3);
        body.push(0xFF);

        let out = entity_data(ids(), &body).expect("a whole packet");
        let mut r = Reader::new(&out);
        assert_eq!(r.varint(), Some(77));
        assert_eq!(r.u8(), Some(0));
        assert_eq!(r.varint(), Some(0));
        assert_eq!(r.u8(), Some(0x1F), "a byte value survived");
        assert_eq!(r.u8(), Some(9));
        assert_eq!(r.varint(), Some(COW_VARIANT_775), "the serializer moved");
        assert_eq!(r.varint(), Some(3), "and its value did not");
        assert_eq!(r.u8(), Some(0xFF));
        assert_eq!(r.remaining(), 0);
    }

    #[test]
    fn a_stack_inside_metadata_is_translated_too() {
        let mut body = Vec::new();
        write_varint(&mut body, 5);
        body.push(2);
        write_varint(&mut body, SERIALIZER_ITEM_STACK);
        write_varint(&mut body, 1);
        write_varint(&mut body, ITEM_AT_THE_SEAM);
        write_varint(&mut body, 0);
        write_varint(&mut body, 0);
        body.push(0xFF);

        let out = entity_data(ids(), &body).unwrap();
        let mut r = Reader::new(&out);
        r.varint();
        r.u8();
        assert_eq!(r.varint(), Some(SERIALIZER_ITEM_STACK));
        assert_eq!(r.varint(), Some(1));
        assert_eq!(
            r.varint(),
            Some(ITEM_AT_THE_SEAM + 1),
            "the held item moved"
        );
    }

    #[test]
    fn a_stonecutter_result_becomes_a_template_under_the_moved_type() {
        let mut body = Vec::new();
        write_varint(&mut body, 0);
        write_varint(&mut body, 1);
        write_varint(&mut body, 2);
        write_varint(&mut body, 1);
        write_varint(&mut body, SLOT_DISPLAY_ITEM_STACK);
        write_varint(&mut body, 2);
        write_varint(&mut body, 3);
        write_varint(&mut body, 0);
        write_varint(&mut body, 0);

        let out = update_recipes(ids(), &body).expect("rewrites");
        let mut expected = Vec::new();
        write_varint(&mut expected, 0);
        write_varint(&mut expected, 1);
        write_varint(&mut expected, 2);
        write_varint(&mut expected, 1);
        write_varint(&mut expected, 5);
        write_varint(&mut expected, 3);
        write_varint(&mut expected, 2);
        write_varint(&mut expected, 0);
        write_varint(&mut expected, 0);
        assert_eq!(&*out, &expected[..]);
    }

    #[test]
    fn slot_display_types_land_on_the_same_names() {
        use azalea_registry::builtin::SlotDisplay;
        let names = [
            "empty",
            "any_fuel",
            "item",
            "item_stack",
            "tag",
            "smithing_trim",
            "with_remainder",
            "composite",
        ];
        for (old, name) in names.iter().enumerate() {
            let native = SLOT_DISPLAY_TO_NATIVE[old] as u32;
            let kind = SlotDisplay::from_u32(native).expect("in range");
            assert_eq!(kind.to_str().trim_start_matches("minecraft:"), *name);
        }
    }

    #[test]
    fn a_truncated_stack_or_metadata_does_not_rewrite() {
        assert!(entity_data(ids(), &[]).is_none());
        assert!(entity_data(ids(), &[0x01, 0x00]).is_none());
        let mut body = Vec::new();
        write_varint(&mut body, 1);
        assert!(item_stack(ids(), &mut Reader::new(&body), &mut Vec::new()).is_none());
    }

    #[test]
    fn a_short_interact_does_not_rewrite() {
        assert!(interact(&[], true).is_none());
        let mut body = Vec::new();
        write_varint(&mut body, 7);
        write_varint(&mut body, 0);
        body.push(0x01);
        assert!(interact(&body, false).is_none());
    }

    #[test]
    fn an_unrewritable_attack_is_dropped_rather_than_sent() {
        let h = hop();
        let mut frame = Vec::new();
        write_varint(&mut frame, native_serverbound("attack") as i32);
        assert!(
            h.outbound(ConnectionProtocol::Game, frame.into_boxed_slice())
                .is_empty()
        );
    }

    const PAYLOAD_774: [i32; 18] = [
        1, 2, 8, 14, 15, 16, 21, 29, 36, 38, 42, 46, 47, 48, 49, 103, 109, 113,
    ];
    const PARTICLES_774: i32 = 115;

    #[test]
    fn a_particles_payload_shape_survives_the_remap() {
        for wire in 0..PARTICLES_774 {
            let native = Remap::v774_to_v775()
                .map(IdSpace::ParticleType, wire)
                .unwrap_or_else(|| panic!("774 particle {wire} does not map"));
            let kind = Remap::v775_to_v777()
                .map(IdSpace::ParticleType, native)
                .expect("every 775 particle exists in 777");
            let mut alone = Vec::new();
            write_varint(&mut alone, kind);
            let mut cursor = std::io::Cursor::new(&alone[..]);
            let payload_free = azalea::entity::particle::Particle::azalea_read(&mut cursor).is_ok();
            assert_eq!(
                payload_free,
                !PAYLOAD_774.contains(&wire),
                "774 particle {wire} lands on 775 {native}, which has the other shape"
            );
        }
    }

    #[test]
    fn without_the_remap_five_ids_would_change_shape() {
        let mismatched: Vec<i32> = (0..PARTICLES_774)
            .filter(|wire| {
                let kind = Remap::v775_to_v777()
                    .map(IdSpace::ParticleType, *wire)
                    .expect("a 774 particle id is a 775 one");
                let mut alone = Vec::new();
                write_varint(&mut alone, kind);
                let mut cursor = std::io::Cursor::new(&alone[..]);
                let payload_free =
                    azalea::entity::particle::Particle::azalea_read(&mut cursor).is_ok();
                payload_free == PAYLOAD_774.contains(wire)
            })
            .collect();
        assert_eq!(
            mismatched,
            [103, 105, 109, 111, 113],
            "shriek, dust_plume, dust_pillar, raid_omen and block_crumble"
        );
    }

    #[test]
    fn a_block_particle_moves_its_id_and_its_state() {
        let mut body = Vec::new();
        write_varint(&mut body, 109);
        write_varint(&mut body, SECOND_RUN);

        let mut r = Reader::new(&body);
        let mut out = Vec::new();
        particle(ids(), &mut r, &mut out, &mut Vec::new()).expect("a whole particle");
        assert_eq!(r.remaining(), 0);

        let mut r = Reader::new(&out);
        assert_eq!(
            r.varint(),
            Some(111),
            "dust_pillar moved by the two inserts"
        );
        assert_eq!(r.varint(), Some(moved(SECOND_RUN)));
        assert_eq!(r.remaining(), 0);
    }

    #[test]
    fn a_measured_particle_keeps_its_payload() {
        let mut body = Vec::new();
        write_varint(&mut body, 103);
        write_varint(&mut body, 40);

        let mut r = Reader::new(&body);
        let mut out = Vec::new();
        particle(ids(), &mut r, &mut out, &mut Vec::new()).unwrap();
        assert_eq!(r.remaining(), 0, "the delay was consumed");

        let mut r = Reader::new(&out);
        assert_eq!(r.varint(), Some(105));
        assert_eq!(r.varint(), Some(40));
    }

    #[test]
    fn a_payload_free_particle_is_its_id_alone() {
        let mut body = Vec::new();
        write_varint(&mut body, 3);
        body.extend_from_slice(&[0xAA, 0xBB]);

        let mut r = Reader::new(&body);
        let mut out = Vec::new();
        particle(ids(), &mut r, &mut out, &mut Vec::new()).unwrap();
        assert_eq!(out, [3], "only the id");
        assert_eq!(r.rest(), [0xAA, 0xBB], "and nothing after it was taken");
    }

    #[test]
    fn level_particles_keeps_its_header() {
        let mut body = vec![1, 0];
        body.extend_from_slice(&[0u8; 3 * 8]);
        body.extend_from_slice(&[0u8; 4 * 4]);
        body.extend_from_slice(&7i32.to_be_bytes());
        let header = body.len();
        write_varint(&mut body, 109);
        write_varint(&mut body, FIRST_RUN);

        let out = level_particles(ids(), &body).expect("a whole packet");
        assert_eq!(&out[..header], &body[..header]);
        let mut r = Reader::new(&out[header..]);
        assert_eq!(r.varint(), Some(111));
        assert_eq!(r.varint(), Some(moved(FIRST_RUN)));
    }

    const SOUND_774: i32 = 280;

    #[test]
    fn a_sound_moves_through_the_holder() {
        let native = Remap::v774_to_v775()
            .map(IdSpace::SoundEvent, SOUND_774)
            .expect("774 sound 280 exists in 775");
        assert_ne!(native, SOUND_774, "pick a sound that actually moved");

        let mut body = Vec::new();
        write_varint(&mut body, SOUND_774 + 1);
        body.extend_from_slice(&[0xAA; 4]);

        let out = sound(ids(), &body).expect("a whole packet");
        let mut r = Reader::new(&out);
        assert_eq!(
            r.varint(),
            Some(native + 1),
            "the holder is id + 1, not the id"
        );
        assert_eq!(r.rest(), [0xAA; 4], "the rest of the packet is copied");
    }

    #[test]
    fn a_mod_s_sound_goes_inline_by_its_synced_name() {
        let modded = ids().to_native.count(IdSpace::SoundEvent) + 40;
        crate::protocol::native_snapshot(
            crate::protocol::registries::RegistryId::SoundEvent,
            vec![(
                modded as u32,
                azalea_registry::identifier::Identifier::new("create:cog"),
            )],
        );
        let mut body = Vec::new();
        write_varint(&mut body, modded + 1);
        body.extend_from_slice(&[0; 40]);
        let mut r = Reader::new(&body);
        let mut out = Vec::new();
        sound_holder(ids(), &mut r, &mut out).expect("a holder");
        let mut expected = vec![0u8, 10];
        expected.extend_from_slice(b"create:cog");
        expected.push(0);
        assert_eq!(out, expected);
    }

    #[test]
    fn an_inline_sound_is_passed_through() {
        let mut body = Vec::new();
        write_varint(&mut body, 0);
        write_varint(&mut body, 3);
        body.extend_from_slice(b"a:b");
        body.push(1);
        body.extend_from_slice(&1f32.to_be_bytes());
        body.push(0x77);

        let out = sound(ids(), &body).expect("a whole packet");
        assert_eq!(&*out, &body[..], "an inline sound is copied verbatim");
    }

    #[test]
    fn explode_moves_its_particle_its_sound_and_every_weighted_one() {
        let mut body = Vec::new();
        body.extend_from_slice(&[0u8; 3 * 8]);
        body.extend_from_slice(&2f32.to_be_bytes());
        body.extend_from_slice(&5i32.to_be_bytes());
        body.push(0);
        write_varint(&mut body, 109);
        write_varint(&mut body, FIRST_RUN);
        write_varint(&mut body, SOUND_774 + 1);
        write_varint(&mut body, 1);
        write_varint(&mut body, 3);
        body.extend_from_slice(&[0u8; 8]);
        write_varint(&mut body, 4);

        let out = explode(ids(), &body).expect("a whole packet");
        let mut r = Reader::new(&out);
        assert_eq!(r.take(3 * 8 + 4 + 4), Some(&body[..32]));
        assert_eq!(r.u8(), Some(0));
        assert_eq!(r.varint(), Some(111));
        assert_eq!(r.varint(), Some(moved(FIRST_RUN)));
        assert_eq!(
            r.varint(),
            Remap::v774_to_v775()
                .map(IdSpace::SoundEvent, SOUND_774)
                .map(|id| id + 1)
        );
        assert_eq!(r.count(), Some(1));
        assert_eq!(r.varint(), Some(3), "below the seam, so unmoved");
        assert_eq!(r.take(8), Some(&[0u8; 8][..]));
        assert_eq!(r.varint(), Some(4));
        assert_eq!(r.remaining(), 0);
    }

    #[test]
    fn the_serializers_with_ids_are_where_we_think() {
        use azalea::entity::EntityDataValue as V;
        let read = |serializer: i32, payload: &[u8]| {
            let mut probe = Vec::new();
            write_varint(&mut probe, serializer);
            probe.extend_from_slice(payload);
            let mut cursor = std::io::Cursor::new(&probe[..]);
            V::azalea_read(&mut cursor)
        };
        let mut state = Vec::new();
        write_varint(&mut state, 1);
        assert!(matches!(
            read(SERIALIZER_BLOCK_STATE, &state),
            Ok(V::BlockState(_))
        ));
        assert!(matches!(
            read(SERIALIZER_OPTIONAL_BLOCK_STATE, &state),
            Ok(V::OptionalBlockState(_))
        ));
        assert!(matches!(
            read(SERIALIZER_PARTICLE, &[3]),
            Ok(V::Particle(_))
        ));
        assert!(matches!(
            read(SERIALIZER_PARTICLES, &[0]),
            Ok(V::Particles(_))
        ));
    }

    #[test]
    fn metadata_moves_block_states_and_particles() {
        let mut body = Vec::new();
        write_varint(&mut body, 4);
        body.push(0);
        write_varint(&mut body, SERIALIZER_BLOCK_STATE);
        write_varint(&mut body, LAST_RUN);
        body.push(1);
        write_varint(&mut body, SERIALIZER_PARTICLES);
        write_varint(&mut body, 1);
        write_varint(&mut body, 109);
        write_varint(&mut body, FIRST_RUN);
        body.push(0xFF);

        let out = entity_data(ids(), &body).expect("a whole packet");
        let mut r = Reader::new(&out);
        r.varint();
        r.u8();
        assert_eq!(r.varint(), Some(SERIALIZER_BLOCK_STATE));
        assert_eq!(r.varint(), Some(moved(LAST_RUN)));
        r.u8();
        assert_eq!(r.varint(), Some(SERIALIZER_PARTICLES));
        assert_eq!(r.count(), Some(1));
        assert_eq!(r.varint(), Some(111));
        assert_eq!(r.varint(), Some(moved(FIRST_RUN)));
        assert_eq!(r.u8(), Some(0xFF));
        assert_eq!(r.remaining(), 0);
    }

    #[test]
    fn a_block_event_moves_the_block_and_not_the_position() {
        let mut body = vec![0u8; 8];
        body[7] = 0x11;
        body.push(1);
        body.push(2);
        write_varint(&mut body, 500);

        let out = block_event(ids(), &body).unwrap();
        let mut r = Reader::new(&out);
        assert_eq!(r.take(10), Some(&body[..10]));
        assert_eq!(r.varint(), Some(502), "past both inserted blocks");
        assert_eq!(r.remaining(), 0);
    }

    #[test]
    fn award_stats_moves_blocks_and_items_by_their_own_tables() {
        let mut body = Vec::new();
        write_varint(&mut body, 3);
        write_varint(&mut body, STAT_MINED);
        write_varint(&mut body, 500);
        write_varint(&mut body, 7);
        write_varint(&mut body, STAT_DROPPED);
        write_varint(&mut body, ITEM_AT_THE_SEAM);
        write_varint(&mut body, 8);
        write_varint(&mut body, 6);
        write_varint(&mut body, 40);
        write_varint(&mut body, 9);

        let out = award_stats(ids(), &body).unwrap();
        let mut r = Reader::new(&out);
        assert_eq!(r.count(), Some(3));
        assert_eq!(
            (r.varint(), r.varint(), r.varint()),
            (Some(0), Some(502), Some(7))
        );
        assert_eq!(
            (r.varint(), r.varint(), r.varint()),
            (Some(5), Some(ITEM_AT_THE_SEAM + 1), Some(8))
        );
        assert_eq!(
            (r.varint(), r.varint(), r.varint()),
            (Some(6), Some(40), Some(9)),
            "entity types are identity between these versions"
        );
    }

    fn add_entity_bytes(kind: i32, data: i32) -> Vec<u8> {
        let mut body = Vec::new();
        write_varint(&mut body, 11);
        body.extend_from_slice(&[0u8; 16]);
        write_varint(&mut body, kind);
        body.extend_from_slice(&[0u8; 3 * 8]);
        body.push(0);
        body.extend_from_slice(&[0u8; 3]);
        write_varint(&mut body, data);
        body
    }

    #[test]
    fn a_falling_block_moves_its_state_and_nothing_else_does() {
        let entity_775 = |kind: EntityKind| {
            Remap::v777_to_v775()
                .map(IdSpace::EntityType, kind.to_u32() as i32)
                .expect("an entity 775 had")
        };
        let falling = entity_775(EntityKind::FallingBlock);
        let out = add_entity(ids(), &add_entity_bytes(falling, LAST_RUN)).expect("a falling block");
        let mut r = Reader::new(&out);
        r.varint();
        r.take(16);
        assert_eq!(r.varint(), Some(falling));
        r.take(3 * 8 + 1 + 3);
        assert_eq!(r.varint(), Some(moved(LAST_RUN)));

        let arrow = entity_775(EntityKind::Arrow);
        assert!(
            add_entity(ids(), &add_entity_bytes(arrow, LAST_RUN)).is_none(),
            "only a falling block reads that field as a state"
        );
    }

    #[test]
    fn the_two_block_breaking_level_events_move_their_data() {
        for kind in [LEVEL_EVENT_DESTROY_BLOCK, LEVEL_EVENT_BRUSH_COMPLETE] {
            let mut body = Vec::new();
            body.extend_from_slice(&kind.to_be_bytes());
            body.extend_from_slice(&[0u8; 8]);
            body.extend_from_slice(&FIRST_RUN.to_be_bytes());
            body.push(1);

            let out = level_event(ids(), &body).unwrap_or_else(|| panic!("event {kind}"));
            let mut r = Reader::new(&out);
            assert_eq!(r.take(4 + 8), Some(&body[..12]));
            assert_eq!(
                i32::from_be_bytes(r.take(4).unwrap().try_into().unwrap()),
                moved(FIRST_RUN)
            );
            assert_eq!(r.u8(), Some(1));
        }
        let mut body = Vec::new();
        body.extend_from_slice(&2013u32.to_be_bytes());
        body.extend_from_slice(&[0u8; 8]);
        body.extend_from_slice(&30i32.to_be_bytes());
        body.push(0);
        assert!(level_event(ids(), &body).is_none());
    }

    #[test]
    fn a_hashed_stack_moves_its_ids_backwards() {
        let mut body = vec![1];
        write_varint(&mut body, ITEM_AT_THE_SEAM + 1);
        write_varint(&mut body, 2);
        // `HashedPatchMap`: the added map, then the removed set.
        write_varint(&mut body, 1);
        write_varint(&mut body, COMPONENT_AT_THE_SEAM + 1);
        body.extend_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);
        write_varint(&mut body, 1);
        write_varint(&mut body, COMPONENT_AT_THE_SEAM + 3);

        let mut r = Reader::new(&body);
        let mut out = Vec::new();
        assert_eq!(hashed_stack(ids(), &mut r, &mut out), Some(true));
        assert_eq!(r.remaining(), 0);

        let mut r = Reader::new(&out);
        assert_eq!(r.u8(), Some(1));
        assert_eq!(r.varint(), Some(ITEM_AT_THE_SEAM));
        assert_eq!(r.varint(), Some(2), "the count is not an id");
        assert_eq!(r.count(), Some(1));
        assert_eq!(r.varint(), Some(COMPONENT_AT_THE_SEAM));
        assert_eq!(r.take(4), Some(&[0xDE, 0xAD, 0xBE, 0xEF][..]));
        assert_eq!(r.count(), Some(1));
        assert_eq!(r.varint(), Some(COMPONENT_AT_THE_SEAM + 1));
    }

    #[test]
    fn a_775_only_item_empties_the_desync_check_rather_than_the_frame() {
        const GOLDEN_DANDELION: i32 = 230;
        assert_eq!(
            Remap::v775_to_v774().map(IdSpace::Item, GOLDEN_DANDELION),
            None,
            "775 inserted this one, so 774 has nothing to call it"
        );

        let mut body = Vec::new();
        write_varint(&mut body, 1);
        write_varint(&mut body, 2);
        body.extend_from_slice(&3i16.to_be_bytes());
        body.push(0);
        write_varint(&mut body, 0);
        write_varint(&mut body, 1);
        body.extend_from_slice(&4u16.to_be_bytes());
        body.push(1);
        write_varint(&mut body, GOLDEN_DANDELION);
        write_varint(&mut body, 1);
        write_varint(&mut body, 0);
        write_varint(&mut body, 0);
        body.push(0);

        let out = container_click(ids(), &body).expect("the click still goes out");
        let mut r = Reader::new(&out);
        assert_eq!((r.varint(), r.varint()), (Some(1), Some(2)));
        r.take(3);
        r.varint();
        assert_eq!(r.count(), Some(0), "the map was emptied, not the frame");
        assert_eq!(r.u8(), Some(0), "the cursor was empty already");
        assert_eq!(r.remaining(), 0);
    }

    #[test]
    fn a_sound_id_that_would_underflow_is_refused() {
        let mut body = Vec::new();
        write_varint(&mut body, i32::MIN);
        let mut out = Vec::new();
        assert!(sound_holder(ids(), &mut Reader::new(&body), &mut out).is_none());
    }

    #[test]
    fn a_creative_slot_moves_its_item_and_copies_delimited_payloads() {
        let mut body = 9u16.to_be_bytes().to_vec();
        write_varint(&mut body, 1);
        write_varint(&mut body, ITEM_AT_THE_SEAM + 1);
        write_varint(&mut body, 1);
        write_varint(&mut body, 0);
        write_varint(&mut body, COMPONENT_AT_THE_SEAM + 1);
        write_varint(&mut body, 3);
        body.extend_from_slice(&[1, 2, 3]);

        let out = creative_slot(ids(), &body).expect("a whole stack");
        let mut r = Reader::new(&out);
        assert_eq!(r.take(2), Some(&9u16.to_be_bytes()[..]));
        assert_eq!(r.varint(), Some(1));
        assert_eq!(r.varint(), Some(ITEM_AT_THE_SEAM));
        assert_eq!((r.count(), r.count()), (Some(1), Some(0)));
        assert_eq!(r.varint(), Some(COMPONENT_AT_THE_SEAM));
        assert_eq!(r.count(), Some(3), "the payload keeps its own length");
        assert_eq!(r.take(3), Some(&[1, 2, 3][..]));
        assert_eq!(r.remaining(), 0);
    }

    #[test]
    fn a_creative_slot_of_a_modded_item_goes_back_under_the_server_s_id() {
        // A modded item, numbered past the server's vanilla items, as the
        // client got it.
        let wire = ids().to_native.count(IdSpace::Item) + 7;
        let native = shifted(ids(), IdSpace::Item, wire).expect("shifted past vanilla");
        let mut body = 9u16.to_be_bytes().to_vec();
        write_varint(&mut body, 1);
        write_varint(&mut body, native);
        write_varint(&mut body, 0);
        write_varint(&mut body, 0);

        let out = creative_slot(ids(), &body).expect("a whole stack");
        let mut r = Reader::new(&out);
        assert_eq!(r.take(2), Some(&9u16.to_be_bytes()[..]));
        assert_eq!(r.varint(), Some(1));
        assert_eq!(r.varint(), Some(wire));
    }

    #[test]
    fn a_creative_slot_of_a_775_only_item_is_cleared() {
        let mut body = 9u16.to_be_bytes().to_vec();
        write_varint(&mut body, 1);
        write_varint(&mut body, 230);
        write_varint(&mut body, 0);
        write_varint(&mut body, 0);

        let out = creative_slot(ids(), &body).expect("the slot is still set");
        let mut r = Reader::new(&out);
        assert_eq!(r.take(2), Some(&9u16.to_be_bytes()[..]));
        assert_eq!(r.varint(), Some(0), "an empty stack is a zero count");
        assert_eq!(r.remaining(), 0);
    }
}
