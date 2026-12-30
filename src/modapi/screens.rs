//! Mod menu screens (`Plugin::screen`): the extra data NeoForge opens a menu
//! with, kept until the GUI draws it, and the open screen's layout, asked
//! for again when the menu's data or slot count changes.

use std::sync::Arc;

use parking_lot::Mutex;

/// NeoForge open data by window id, until the GUI takes it.
static OPEN_DATA: Mutex<Vec<(i32, Vec<u8>)>> = Mutex::new(Vec::new());

/// The open modded screen and what its layout was asked with.
static OPEN: Mutex<Option<Open>> = Mutex::new(None);

/// The open menu's stacks as azalea holds them (set each tick), and a
/// count bumped when they change.
static MENU: Mutex<(u64, Vec<azalea_inventory::ItemStack>)> = Mutex::new((0, Vec::new()));

/// This tick's open menu (the player's inventory when none is open).
pub(crate) fn set_menu(slots: Vec<azalea_inventory::ItemStack>) {
    let mut menu = MENU.lock();
    if menu.1 != slots {
        menu.0 = menu.0.wrapping_add(1);
        menu.1 = slots;
    }
}

/// Menu slot `index`'s stack as plugins see it; `None` when empty.
pub(crate) fn menu_item(index: usize) -> Option<torch_mod_api::ItemView> {
    MENU.lock().1.get(index).and_then(super::item_view)
}

/// A plugin asked for its open screen again (`Redraw::screen`).
static REFRESH: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

struct Open {
    window: i32,
    kind: u32,
    extra: Vec<u8>,
    title: String,
    /// The menu's data, slot count, GUI size, player slots' start and
    /// items' change count the screen was asked with.
    asked: Option<(Vec<i32>, usize, [i32; 2], Option<usize>, u64)>,
    screen: Option<Arc<torch_mod_api::Screen>>,
}

impl Open {
    fn view(&self) -> Option<torch_mod_api::ScreenView> {
        let (data, slots, window, player_start, _) = self.asked.clone().unwrap_or_default();
        let items = MENU.lock().1.iter().map(super::item_view).collect();
        Some(torch_mod_api::ScreenView {
            menu: crate::protocol::modded_menu(self.kind)?.to_owned(),
            title: self.title.clone(),
            extra: self.extra.clone(),
            data,
            slots,
            window,
            player_start,
            items,
            container_id: self.window,
        })
    }
}

/// `neoforge:advanced_open_screen`'s data for `window` (the hop reads it).
pub(crate) fn on_open_data(window: i32, data: Vec<u8>) {
    let mut open = OPEN_DATA.lock();
    open.retain(|(w, _)| *w != window);
    open.push((window, data));
    // Only the latest few opens matter.
    if open.len() > 8 {
        open.remove(0);
    }
}

pub(crate) fn take_open_data(window: i32) -> Option<Vec<u8>> {
    let mut open = OPEN_DATA.lock();
    let at = open.iter().position(|(w, _)| *w == window)?;
    Some(open.remove(at).1)
}

/// The plugin's screen for the open modded menu (`kind`, the server's
/// menu type id), or `None` for the client's plain grid. Asks the plugin
/// again when the menu's data, its slot count, its items, the GUI's size or
/// where the player's slots start (`player`, once found) change, a block
/// entity near the player syncs, or the plugin asked to be ([`refresh`]).
pub(crate) fn current(
    window: i32,
    kind: u32,
    title: &str,
    data: &[i32],
    slots: usize,
    gui: [i32; 2],
    player: Option<usize>,
) -> Option<Arc<torch_mod_api::Screen>> {
    let mut guard = OPEN.lock();
    // New open data means a new open, even of a reused window id.
    let fresh = take_open_data(window);
    let same = guard
        .as_ref()
        .is_some_and(|o| o.window == window && o.kind == kind);
    if fresh.is_some() || !same {
        *guard = Some(Open {
            window,
            kind,
            extra: fresh.unwrap_or_default(),
            title: title.to_owned(),
            asked: None,
            screen: None,
        });
    }
    let open = guard.as_mut()?;
    let inputs = (data.to_vec(), slots, gui, player, MENU.lock().0);
    let refresh = REFRESH.swap(false, std::sync::atomic::Ordering::Relaxed);
    if open.asked.as_ref() == Some(&inputs) && !refresh {
        return open.screen.clone();
    }
    open.title = title.to_owned();
    open.asked = Some(inputs);
    let view = open.view()?;
    // The plugin may call back into the host; not under this lock.
    drop(guard);
    let screen = super::screen(&view).map(|s| Arc::new(translated(s)));
    let mut guard = OPEN.lock();
    let open = guard.as_mut().filter(|o| o.window == window)?;
    open.screen = screen;
    open.screen.clone()
}

/// `screen` with its language keys in the player's language (Java's
/// `Component.translatable`).
fn translated(mut screen: torch_mod_api::Screen) -> torch_mod_api::Screen {
    let translate = |s: &mut String| {
        // Formatting codes may stand before a key.
        let mut key = s.as_str();
        while let Some(rest) = key.strip_prefix('\u{a7}') {
            let mut chars = rest.chars();
            chars.next();
            key = chars.as_str();
        }
        if crate::gui::tooltip::has_translation(key) {
            let codes = s.len() - key.len();
            *s = format!(
                "{}{}",
                &s[..codes],
                crate::gui::tooltip::translate(key, &[])
            );
        }
    };
    screen.texts.iter_mut().for_each(|t| translate(&mut t.text));
    for b in &mut screen.buttons {
        translate(&mut b.label);
        b.tooltip.iter_mut().for_each(translate);
    }
    screen
        .text_fields
        .iter_mut()
        .for_each(|f| translate(&mut f.hint));
    screen
}

/// The open screen asked for again on its next draw.
pub(crate) fn refresh() {
    REFRESH.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Whether `window` shows a plugin's screen.
pub(crate) fn is_open(window: i32) -> bool {
    OPEN.lock()
        .as_ref()
        .is_some_and(|o| o.window == window && o.screen.is_some())
}

/// Input on the open plugin screen: the plugin hears it, the screen it
/// answers is shown from then on, and its answer comes back (consumed,
/// close).
pub(crate) fn input(window: i32, input: torch_mod_api::ScreenInput) -> torch_mod_api::ScreenAnswer {
    let view = {
        let guard = OPEN.lock();
        let Some(view) = guard
            .as_ref()
            .filter(|o| o.window == window && o.screen.is_some())
            .and_then(Open::view)
        else {
            return Default::default();
        };
        view
    };
    // The plugin may call back into the host; not under this lock.
    let mut answer = super::screen_input(&torch_mod_api::ScreenEvent {
        screen: view,
        input,
    });
    if let Some(screen) = answer.screen.take()
        && let Some(open) = OPEN.lock().as_mut().filter(|o| o.window == window)
    {
        open.screen = Some(Arc::new(translated(screen)));
    }
    answer
}

/// The container screen went away, whoever closed it: its plugin hears once.
pub(crate) fn closed() {
    let view = {
        let mut guard = OPEN.lock();
        let Some(open) = guard.as_mut().filter(|o| o.screen.is_some()) else {
            return;
        };
        let view = open.view();
        // Drawn again after all, it is asked for again.
        open.screen = None;
        open.asked = None;
        view
    };
    // The plugin may call back into the host; not under this lock.
    if let Some(screen) = view {
        super::screen_input(&torch_mod_api::ScreenEvent {
            screen,
            input: torch_mod_api::ScreenInput::Closed,
        });
    }
}

/// The open screen's window and where its player slots start, when its
/// plugin says (`Screen::player_start`).
pub(crate) fn player_start() -> Option<(i32, usize)> {
    let open = OPEN.lock();
    let open = open.as_ref()?;
    Some((open.window, open.screen.as_ref()?.player_start?))
}

/// Forgets everything (disconnect).
pub(crate) fn reset() {
    OPEN_DATA.lock().clear();
    *OPEN.lock() = None;
    *MENU.lock() = (0, Vec::new());
}

/// Tests: `screen` as a plugin's answer for `window`, no GUI needed.
#[cfg(test)]
pub(crate) fn open_for_test(window: i32, screen: torch_mod_api::Screen) {
    *OPEN.lock() = Some(Open {
        window,
        kind: 0,
        extra: Vec::new(),
        title: String::new(),
        asked: None,
        screen: Some(Arc::new(screen)),
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_data_waits_for_its_window() {
        on_open_data(91, vec![1]);
        on_open_data(92, vec![2]);
        on_open_data(91, vec![3]);
        assert_eq!(take_open_data(91), Some(vec![3]));
        assert_eq!(take_open_data(91), None);
        assert_eq!(take_open_data(92), Some(vec![2]));
    }

    #[test]
    fn a_closed_screen_is_gone_once() {
        open_for_test(93, torch_mod_api::Screen::default());
        assert!(is_open(93));
        closed();
        assert!(!is_open(93));
        closed();
    }

    #[test]
    fn a_screen_s_language_keys_are_translated() {
        let text = |t: &str| torch_mod_api::ScreenText {
            text: t.to_owned(),
            ..Default::default()
        };
        let screen = translated(torch_mod_api::Screen {
            texts: vec![text("\u{a7}cgui.done"), text("not.a.key")],
            ..Default::default()
        });
        assert_eq!(screen.texts[0].text, "\u{a7}cDone");
        assert_eq!(screen.texts[1].text, "not.a.key");
    }

    #[test]
    fn menu_stacks_count_their_changes_and_read_as_items() {
        use azalea_inventory::ItemStack;
        use azalea_registry::builtin::ItemKind;
        let stone = || vec![ItemStack::Empty, ItemStack::from(ItemKind::Stone)];
        set_menu(stone());
        let before = MENU.lock().0;
        set_menu(stone());
        assert_eq!(MENU.lock().0, before);
        assert_eq!(menu_item(1).unwrap().item, "minecraft:stone");
        assert_eq!(menu_item(0), None);
        set_menu(vec![ItemStack::Empty]);
        assert_ne!(MENU.lock().0, before);
    }
}
