//! Network ID to name tables for the built-in registries. A vanilla server
//! numbers entries the way this client does; a modded one adds its own and
//! may renumber the rest, then syncs the order it uses (NeoForge's frozen
//! registry snapshots). Each session starts on vanilla's tables, and a
//! server's sync replaces the ones it sends.

use std::collections::HashMap;
use std::fmt::Display;
use std::sync::{Arc, LazyLock};

use azalea_registry::Registry;
use azalea_registry::builtin::{
    Attribute, BlockEntityKind, BlockKind, CommandArgumentKind, DataComponentKind, EntityKind,
    Fluid, ItemKind, MenuKind, MobEffect, ParticleKind, SoundEvent,
};
use azalea_registry::identifier::Identifier;

/// A built-in registry whose entries packets name by network ID.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum RegistryId {
    Block,
    Item,
    EntityType,
    BlockEntityType,
    Fluid,
    ParticleType,
    Menu,
    MobEffect,
    SoundEvent,
    DataComponentType,
    Attribute,
    CommandArgumentType,
}

impl RegistryId {
    pub(crate) const ALL: [RegistryId; 12] = [
        RegistryId::Block,
        RegistryId::Item,
        RegistryId::EntityType,
        RegistryId::BlockEntityType,
        RegistryId::Fluid,
        RegistryId::ParticleType,
        RegistryId::Menu,
        RegistryId::MobEffect,
        RegistryId::SoundEvent,
        RegistryId::DataComponentType,
        RegistryId::Attribute,
        RegistryId::CommandArgumentType,
    ];

    /// The registry's own name, as a sync names it.
    pub(crate) fn key(self) -> &'static str {
        match self {
            RegistryId::Block => "minecraft:block",
            RegistryId::Item => "minecraft:item",
            RegistryId::EntityType => "minecraft:entity_type",
            RegistryId::BlockEntityType => "minecraft:block_entity_type",
            RegistryId::Fluid => "minecraft:fluid",
            RegistryId::ParticleType => "minecraft:particle_type",
            RegistryId::Menu => "minecraft:menu",
            RegistryId::MobEffect => "minecraft:mob_effect",
            RegistryId::SoundEvent => "minecraft:sound_event",
            RegistryId::DataComponentType => "minecraft:data_component_type",
            RegistryId::Attribute => "minecraft:attribute",
            RegistryId::CommandArgumentType => "minecraft:command_argument_type",
        }
    }

    pub(crate) fn from_key(key: &Identifier) -> Option<RegistryId> {
        let key = key.to_string();
        RegistryId::ALL.into_iter().find(|id| id.key() == key)
    }

    /// The hops' id space for this registry, where they remap it.
    pub(crate) fn id_space(self) -> Option<crate::protocol::remap::IdSpace> {
        use crate::protocol::remap::IdSpace;
        Some(match self {
            RegistryId::Block => IdSpace::Block,
            RegistryId::Item => IdSpace::Item,
            RegistryId::EntityType => IdSpace::EntityType,
            RegistryId::BlockEntityType => IdSpace::BlockEntityType,
            RegistryId::ParticleType => IdSpace::ParticleType,
            RegistryId::Menu => IdSpace::Menu,
            RegistryId::MobEffect => IdSpace::MobEffect,
            RegistryId::SoundEvent => IdSpace::SoundEvent,
            RegistryId::DataComponentType => IdSpace::DataComponentType,
            RegistryId::Attribute => IdSpace::Attribute,
            RegistryId::Fluid | RegistryId::CommandArgumentType => return None,
        })
    }

    fn vanilla(self) -> &'static Arc<RegistryTable> {
        static TABLES: LazyLock<Vec<Arc<RegistryTable>>> = LazyLock::new(|| {
            RegistryId::ALL
                .into_iter()
                .map(|id| Arc::new(RegistryTable::new(id.vanilla_names())))
                .collect()
        });
        &TABLES[self as usize]
    }

    fn vanilla_names(self) -> Vec<Identifier> {
        match self {
            RegistryId::Block => names::<BlockKind>(),
            RegistryId::Item => names::<ItemKind>(),
            RegistryId::EntityType => names::<EntityKind>(),
            RegistryId::BlockEntityType => names::<BlockEntityKind>(),
            RegistryId::Fluid => names::<Fluid>(),
            RegistryId::ParticleType => names::<ParticleKind>(),
            RegistryId::Menu => names::<MenuKind>(),
            RegistryId::MobEffect => names::<MobEffect>(),
            RegistryId::SoundEvent => names::<SoundEvent>(),
            RegistryId::DataComponentType => names::<DataComponentKind>(),
            RegistryId::Attribute => names::<Attribute>(),
            RegistryId::CommandArgumentType => names::<CommandArgumentKind>(),
        }
    }
}

/// Every entry of a vanilla registry, in network ID order.
fn names<R: Registry + Display>() -> Vec<Identifier> {
    (0..)
        .map_while(R::from_u32)
        .map(|entry| Identifier::new(entry.to_string()))
        .collect()
}

/// One registry's entries, in network ID order. A synced table may skip IDs.
pub(crate) struct RegistryTable {
    names: Vec<Option<Identifier>>,
    ids: HashMap<Identifier, u32>,
}

impl RegistryTable {
    pub(crate) fn new(names: Vec<Identifier>) -> RegistryTable {
        RegistryTable::from_ids(names.into_iter().enumerate().map(|(id, n)| (id as u32, n)))
    }

    /// From `(id, name)` pairs in any order; IDs left out name nothing. An
    /// ID far past the entry count (a hostile snapshot) is dropped, so the
    /// table can't grow past `2 * count + 1024`.
    pub(crate) fn from_ids(entries: impl IntoIterator<Item = (u32, Identifier)>) -> RegistryTable {
        let entries: Vec<(u32, Identifier)> = entries.into_iter().collect();
        let limit = entries.len().saturating_mul(2).saturating_add(1024);
        let mut names = Vec::new();
        let mut ids = HashMap::new();
        let mut dropped = 0;
        for (id, name) in entries {
            let slot = id as usize;
            if slot >= limit {
                dropped += 1;
                continue;
            }
            if names.len() <= slot {
                names.resize(slot + 1, None);
            }
            ids.insert(name.clone(), id);
            names[slot] = Some(name);
        }
        if dropped > 0 {
            crate::log_warn!(
                "proto",
                "a registry snapshot had {dropped} id(s) out of range: dropped"
            );
        }
        RegistryTable { names, ids }
    }

    pub(crate) fn name(&self, id: u32) -> Option<&Identifier> {
        self.names.get(id as usize)?.as_ref()
    }

    pub(crate) fn id(&self, name: &Identifier) -> Option<u32> {
        self.ids.get(name).copied()
    }

    pub(crate) fn len(&self) -> usize {
        self.names.len()
    }
}

/// The tables a session reads: vanilla's, except where the server synced
/// its own.
#[derive(Default, Clone)]
pub(crate) struct Registries {
    synced: HashMap<RegistryId, Arc<RegistryTable>>,
}

impl Registries {
    pub(crate) fn table(&self, registry: RegistryId) -> &RegistryTable {
        self.synced
            .get(&registry)
            .unwrap_or_else(|| registry.vanilla())
    }

    pub(crate) fn name(&self, registry: RegistryId, id: u32) -> Option<&Identifier> {
        self.table(registry).name(id)
    }

    /// Takes the server's order for one registry, in network ID order.
    pub(crate) fn replace(&mut self, registry: RegistryId, names: Vec<Identifier>) {
        self.synced
            .insert(registry, Arc::new(RegistryTable::new(names)));
    }

    /// Takes a server's snapshot for one registry: `(id, name)` pairs.
    pub(crate) fn replace_ids(&mut self, registry: RegistryId, entries: Vec<(u32, Identifier)>) {
        self.synced
            .insert(registry, Arc::new(RegistryTable::from_ids(entries)));
    }

    pub(crate) fn is_synced(&self, registry: RegistryId) -> bool {
        self.synced.contains_key(&registry)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vanilla_tables_number_entries_the_way_azalea_does() {
        let registries = Registries::default();
        for (kind, id) in [(EntityKind::Cow, RegistryId::EntityType)] {
            let name = registries.name(id, kind.to_u32()).unwrap();
            assert_eq!(name.to_string(), "minecraft:cow");
            assert_eq!(registries.table(id).id(name), Some(kind.to_u32()));
        }
        let stone = BlockKind::Stone.to_u32();
        assert_eq!(
            registries
                .name(RegistryId::Block, stone)
                .unwrap()
                .to_string(),
            "minecraft:stone"
        );
        for id in RegistryId::ALL {
            assert!(registries.table(id).len() > 0, "{}", id.key());
        }
    }

    #[test]
    fn a_synced_table_replaces_only_its_registry() {
        let mut registries = Registries::default();
        let vanilla_items = registries.table(RegistryId::Item).len();
        let mut names = RegistryId::EntityType.vanilla_names();
        names.insert(0, Identifier::new("examplemod:gremlin"));
        registries.replace(RegistryId::EntityType, names);

        assert!(registries.is_synced(RegistryId::EntityType));
        assert_eq!(
            registries
                .name(RegistryId::EntityType, 0)
                .unwrap()
                .to_string(),
            "examplemod:gremlin"
        );
        let cow = registries
            .table(RegistryId::EntityType)
            .id(&Identifier::new("minecraft:cow"));
        assert_eq!(cow, Some(EntityKind::Cow.to_u32() + 1));
        assert_eq!(registries.table(RegistryId::Item).len(), vanilla_items);
        assert!(registries.name(RegistryId::Item, u32::MAX).is_none());
    }

    #[test]
    fn a_snapshot_with_gaps_names_only_its_ids() {
        let mut registries = Registries::default();
        registries.replace_ids(
            RegistryId::Item,
            vec![
                (2, Identifier::new("examplemod:gear")),
                (0, Identifier::new("minecraft:air")),
            ],
        );
        let items = registries.table(RegistryId::Item);
        assert_eq!(items.len(), 3);
        assert_eq!(items.name(0).unwrap().to_string(), "minecraft:air");
        assert!(items.name(1).is_none());
        assert_eq!(items.id(&Identifier::new("examplemod:gear")), Some(2));
    }

    #[test]
    fn a_hostile_snapshot_id_is_dropped_not_allocated() {
        let table = RegistryTable::from_ids([
            (u32::MAX, Identifier::new("examplemod:huge")),
            (1, Identifier::new("examplemod:gear")),
        ]);
        assert_eq!(table.len(), 2);
        assert_eq!(table.id(&Identifier::new("examplemod:huge")), None);
        assert_eq!(table.name(1).unwrap().to_string(), "examplemod:gear");
    }

    #[test]
    fn a_registry_is_found_by_the_name_a_sync_uses() {
        for id in RegistryId::ALL {
            assert_eq!(RegistryId::from_key(&Identifier::new(id.key())), Some(id));
        }
        assert_eq!(
            RegistryId::from_key(&Identifier::new("examplemod:thing")),
            None
        );
    }
}
