//! Block tags as the server sends them (`ClientboundUpdateTags`), so checks
//! follow the server's datapacks rather than a copy of vanilla's lists.

use std::collections::{HashMap, HashSet};

use azalea::block::BlockState;
use azalea_registry::Registry;

/// A tag's vanilla blocks (this client's ids) and modded ones (by name: the
/// tag packet's ids past vanilla's name them through the synced registry).
#[derive(Default)]
struct Entry {
    ids: HashSet<u32>,
    modded: HashSet<String>,
}

type Tags = Option<HashMap<String, Entry>>;

#[cfg(not(test))]
static TAGS: std::sync::RwLock<Tags> = std::sync::RwLock::new(None);

// Each test thread has its own tags, so one test's can't leak into another.
#[cfg(test)]
thread_local! {
    static TAGS: std::cell::RefCell<Tags> = const { std::cell::RefCell::new(None) };
}

fn with_tags<R>(f: impl FnOnce(&Tags) -> R) -> R {
    #[cfg(not(test))]
    return f(&TAGS.read().unwrap());
    #[cfg(test)]
    TAGS.with(|t| f(&t.borrow()))
}

/// Replaces the block tags with the `minecraft:block` registry's entries.
pub(crate) fn set(entries: impl IntoIterator<Item = (String, Vec<i32>)>) {
    let names = crate::protocol::native_names(crate::protocol::registries::RegistryId::Block);
    set_named(entries, &names);
}

/// [`set`], with the server's block names by id for its modded blocks.
pub(crate) fn set_named(
    entries: impl IntoIterator<Item = (String, Vec<i32>)>,
    names: &HashMap<u32, String>,
) {
    use azalea_registry::builtin::BlockKind;
    let tags = entries
        .into_iter()
        .map(|(name, ids)| {
            let name = name.strip_prefix("minecraft:").unwrap_or(&name).to_owned();
            let mut entry = Entry::default();
            for id in ids.into_iter().filter_map(|id| u32::try_from(id).ok()) {
                if BlockKind::from_u32(id).is_some() {
                    entry.ids.insert(id);
                } else if let Some(block) = names.get(&id) {
                    entry.modded.insert(block.clone());
                }
            }
            (name, entry)
        })
        .collect();
    #[cfg(not(test))]
    {
        *TAGS.write().unwrap() = Some(tags);
    }
    #[cfg(test)]
    TAGS.with(|t| *t.borrow_mut() = Some(tags));
    // Modded tools' rules name these tags.
    crate::items::modded::forget_defaults();
}

/// The vanilla block ids in `#minecraft:<tag>` (or `#ns:tag` for a mod's).
pub fn members(tag: &str) -> Vec<u32> {
    with_tags(|t| {
        t.as_ref()
            .and_then(|tags| tags.get(tag))
            .map(|e| e.ids.iter().copied().collect())
            .unwrap_or_default()
    })
}

/// The modded blocks in a tag, by name.
pub fn modded_members(tag: &str) -> Vec<String> {
    with_tags(|t| {
        t.as_ref()
            .and_then(|tags| tags.get(tag))
            .map(|e| e.modded.iter().cloned().collect())
            .unwrap_or_default()
    })
}

/// Whether modded block `name` is in the tag.
pub fn has_modded(name: &str, tag: &str) -> bool {
    with_tags(|t| {
        t.as_ref()
            .and_then(|tags| tags.get(tag))
            .is_some_and(|e| e.modded.contains(name))
    })
}

/// Whether the server has sent its block tags.
pub fn loaded() -> bool {
    with_tags(|t| t.is_some())
}

/// Whether the block is in `#minecraft:<tag>`; false before the server sent
/// its tags.
pub fn has(state: BlockState, tag: &str) -> bool {
    // A modded state reads as stone to azalea: ask by its name.
    if !state.is_vanilla() {
        return super::modded::with_state(state.id(), |s| s.name)
            .is_some_and(|name| has_modded(name, tag));
    }
    let id = state.as_block_kind().to_u32();
    with_tags(|t| {
        t.as_ref()
            .and_then(|tags| tags.get(tag))
            .is_some_and(|e| e.ids.contains(&id))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use azalea_registry::builtin::BlockKind;

    #[test]
    fn a_block_is_in_the_tags_the_server_lists_it_under() {
        let sand = BlockKind::Sand.to_u32() as i32;
        set([("minecraft:sand".to_owned(), vec![sand])]);
        assert!(has(BlockState::from(BlockKind::Sand), "sand"));
        assert!(!has(BlockState::from(BlockKind::Stone), "sand"));
        assert!(!has(BlockState::from(BlockKind::Sand), "logs"));
    }
}
