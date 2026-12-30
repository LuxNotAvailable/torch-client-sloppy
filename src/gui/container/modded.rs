//! A mod's menu screen. With a plugin's `Screen` (`modapi::screens`) it
//! draws as Java's `AbstractContainerScreen` does: `renderBg`'s blits, the
//! slots where the menu puts them, then the labels. Without one, the
//! menu's slots sit in a chest-style grid above the inventory.

use std::sync::Arc;

use parking_lot::RwLock;

use super::{
    CONTAINER_W, GuiState, InvAction, LABEL_COLOR, Layout, Painter, ScreenCtx, SlotStack, Snapshot,
    dim_background, draw_title, inventory_label, slots, window_origin,
};
use crate::gui::slots::{PLAYER_SLOTS, SLOT_PITCH, standard_inventory};

/// A plugin screen's client-side widgets: its text fields (with the text
/// the plugin last gave each), the scroll bar being dragged, and a close
/// the plugin asked for. Reset when another window opens.
#[derive(Default)]
pub struct PluginUi {
    window: i32,
    fields: std::collections::HashMap<String, (crate::gui::widgets::TextBox, String)>,
    drag: Option<String>,
    /// The screen takes raw input: the buttons held since a press on its
    /// area, where the mouse was, and when it last ticked.
    raw: Option<RawInput>,
    /// The plugin answered `close`: the screen closes as Escape would.
    pub close: bool,
}

#[derive(Default)]
struct RawInput {
    held: [bool; 3],
    at: (f32, f32),
    ticked: f32,
}

impl PluginUi {
    /// A text field has focus, or the screen takes every key: keys are
    /// typing, not binds.
    pub fn typing(&self) -> bool {
        self.raw.is_some() || self.field_focused()
    }

    /// Every key is the plugin's (`Screen::raw_input`).
    pub fn raw_keys(&self) -> bool {
        self.raw.is_some() && !self.field_focused()
    }

    fn field_focused(&self) -> bool {
        self.fields.values().any(|(f, _)| f.focused)
    }
}

/// Where a hidden slot goes: off every screen.
const HIDDEN: (f32, f32) = (-10_000.0, -10_000.0);

/// The open modded screen's size and slot positions, for `Layout::Modded`.
#[derive(Default)]
struct Placed {
    size: (f32, f32),
    slots: Vec<Option<(f32, f32)>>,
}

static PLACED: RwLock<Placed> = RwLock::new(Placed {
    size: (0.0, 0.0),
    slots: Vec::new(),
});

pub(crate) fn size() -> (f32, f32) {
    PLACED.read().size
}

pub(crate) fn slot_count() -> usize {
    PLACED.read().slots.len()
}

pub(crate) fn slot_pos(i: usize) -> (f32, f32) {
    PLACED
        .read()
        .slots
        .get(i)
        .copied()
        .flatten()
        .unwrap_or(HIDDEN)
}

/// The plain grid's rows for a menu of `count` slots, the player's 36
/// from `player` when they fit.
fn rows(count: usize, player: usize) -> usize {
    let own = if player + PLAYER_SLOTS <= count {
        count - PLAYER_SLOTS
    } else {
        count
    };
    own.div_ceil(9).max(1)
}

/// The menu's first player slot: `player` (azalea's match), else the last
/// 36; `count` (none) when the menu has fewer than 36.
fn player_start(count: usize, player: Option<usize>) -> usize {
    player
        .filter(|p| p + PLAYER_SLOTS <= count)
        .unwrap_or(count.checked_sub(PLAYER_SLOTS).unwrap_or(count))
}

/// Slot positions for the plain grid: the menu's own slots nine to a row
/// (those after the player's too, as upgrade slots), then the inventory.
fn plain_layout(count: usize, player: Option<usize>) -> Placed {
    let player = player_start(count, player);
    let rows = rows(count, player);
    let inv_y = 18.0 + rows as f32 * SLOT_PITCH + 13.0;
    let slots = (0..count)
        .map(|i| {
            Some(if (player..player + PLAYER_SLOTS).contains(&i) {
                standard_inventory(i - player, 8.0, inv_y)
            } else {
                let own = if i < player { i } else { i - PLAYER_SLOTS };
                (
                    8.0 + (own % 9) as f32 * SLOT_PITCH,
                    18.0 + (own / 9) as f32 * SLOT_PITCH,
                )
            })
        })
        .collect();
    Placed {
        size: (CONTAINER_W, 114.0 + rows as f32 * SLOT_PITCH),
        slots,
    }
}

/// Slot positions from a plugin's screen. Player slots it leaves out sit
/// where vanilla menus put them: from x 8, y `height - 82`.
fn screen_layout(screen: &torch_mod_api::Screen, count: usize, found: Option<usize>) -> Placed {
    // azalea's match first: the plugin's start only fills in for none.
    let player = player_start(count, found.or(screen.player_start));
    let inv = (8.0, screen.height as f32 - 82.0);
    let slots = (0..count)
        .map(|i| match screen.slots.get(i) {
            Some(Some([x, y])) => Some((*x as f32, *y as f32)),
            Some(None) => None,
            None if (player..player + PLAYER_SLOTS).contains(&i) => {
                Some(standard_inventory(i - player, inv.0, inv.1))
            }
            None => None,
        })
        .collect();
    Placed {
        size: (screen.width as f32, screen.height as f32),
        slots,
    }
}

pub fn draw(
    p: &mut Painter,
    state: &mut GuiState,
    ctx: &ScreenCtx,
    snap: &Snapshot,
    kind: u32,
    out: &mut Vec<InvAction>,
) -> Option<SlotStack> {
    let title: String = snap.container_title.iter().map(|s| &*s.text).collect();
    let data: Vec<i32> = snap.container_data.iter().map(|v| i32::from(*v)).collect();
    let count = snap.menu_slots.len();
    let gui = [ctx.vw as i32, ctx.vh as i32];
    let screen = crate::modapi::screens::current(
        snap.container_id,
        kind,
        &title,
        &data,
        count,
        gui,
        snap.container_player_start,
    );
    *PLACED.write() = match &screen {
        Some(screen) => screen_layout(screen, count, snap.container_player_start),
        None => plain_layout(count, snap.container_player_start),
    };
    let (left, top) = window_origin(Layout::Modded, ctx);
    dim_background(p, ctx.vw, ctx.vh);
    match screen {
        Some(screen) => draw_screen(p, state, ctx, snap, &screen, (left, top), out),
        None => draw_plain(p, state, ctx, snap, count, (left, top), out),
    }
}

fn draw_screen(
    p: &mut Painter,
    state: &mut GuiState,
    ctx: &ScreenCtx,
    snap: &Snapshot,
    screen: &Arc<torch_mod_api::Screen>,
    (left, top): (f32, f32),
    out: &mut Vec<InvAction>,
) -> Option<SlotStack> {
    for b in &screen.background {
        blit(p, b, (left, top));
    }
    let mut events = Vec::new();
    let (pressed, tooltip) = draw_buttons(p, ctx, screen, (left, top));
    if let Some((button, menu_button)) = pressed {
        // Vanilla's `mouseClicked` presses on the left button only.
        if !ctx.input.right_click
            && let Some(id) = menu_button.and_then(|id| u8::try_from(id).ok())
        {
            out.push(InvAction::ButtonClick(id));
        }
        events.push(torch_mod_api::ScreenInput::Button {
            id: button,
            right: ctx.input.right_click,
            shift: ctx.input.shift,
            ctrl: ctx.input.ctrl,
        });
    }
    let ui = &mut state.container.plugin;
    if ui.window != snap.container_id {
        *ui = PluginUi {
            window: snap.container_id,
            ..PluginUi::default()
        };
    }
    text_fields(p, ctx, ui, screen, (left, top), &mut events);
    scroll_bars(p, ctx, ui, screen, (left, top), &mut events);
    raw_input(ctx, &mut ui.raw, screen.raw_input, (left, top), &mut events);
    let hovered = slots::panel(
        p,
        Layout::Modded,
        (left, top),
        ctx,
        snap,
        &mut state.slots,
        out,
    );
    // Clicks on the plugin's own slots are its, not the server's (and any
    // pickup the slot panel previewed is dropped).
    if !screen.plugin_slots.is_empty()
        && take_plugin_clicks(&screen.plugin_slots, ctx.input.ctrl, out, &mut events)
    {
        state.slots.cursor = None;
    }
    for d in &screen.overlay {
        draw_overlay(p, d, (left, top));
    }
    for input in events {
        let answer = crate::modapi::screens::input(snap.container_id, input);
        state.container.plugin.close |= answer.close;
    }
    if !screen.hide_title {
        let [x, y] = screen.title_at.unwrap_or([8, 6]);
        draw_title(p, &snap.container_title, left + x as f32, top + y as f32);
    }
    if !screen.hide_inventory_label {
        let [x, y] = screen.inventory_label_at.unwrap_or([8, screen.height - 94]);
        p.text_plain(
            inventory_label(),
            left + x as f32,
            top + y as f32,
            LABEL_COLOR,
            false,
        );
    }
    for t in &screen.texts {
        let text = shorten(&p.atlas.font, &t.text, t.max_width);
        let half = if t.center {
            (p.atlas.font.width_str(&text) / 2.0).floor()
        } else {
            0.0
        };
        p.text_plain(
            &text,
            left + t.x as f32 - half,
            top + t.y as f32,
            t.color,
            t.shadow,
        );
    }
    if let (Some(lines), Some(m)) = (tooltip, ctx.mouse()) {
        let lines: Vec<Vec<crate::text::Span>> = lines
            .iter()
            .map(|l| crate::text::parse_formatted(l))
            .collect();
        crate::gui::tooltip::draw_lines(p, &lines, m.x, m.y, ctx.vw, ctx.vh);
    }
    hovered
}

/// `s`, cut to end in `...` when wider than `max` pixels.
fn shorten<'a>(
    font: &crate::text::Font,
    s: &'a str,
    max: Option<i32>,
) -> std::borrow::Cow<'a, str> {
    match max.map(|m| m as f32) {
        Some(max) if font.width_str(s) > max => {
            let room = max - font.width_str("...");
            (crate::gui::widgets::trim_to_width(font, s, room) + "...").into()
        }
        _ => s.into(),
    }
}

/// Takes clicks on `plugin_slots` out of `out` into `events`; whether any
/// was taken. Only clicks `ScreenInput::SlotClick` can say are reported.
fn take_plugin_clicks(
    plugin_slots: &[u32],
    ctrl: bool,
    out: &mut Vec<InvAction>,
    events: &mut Vec<torch_mod_api::ScreenInput>,
) -> bool {
    use azalea_inventory::operations::{ClickOperation, PickupClick, QuickMoveClick};
    let ours = |op: &ClickOperation| {
        op.slot_num()
            .is_some_and(|s| plugin_slots.contains(&u32::from(s)))
    };
    // A drag touching a plugin slot is dropped whole: half a drag is malformed.
    let drag = out
        .iter()
        .any(|a| matches!(a, InvAction::Click(op @ ClickOperation::QuickCraft(_)) if ours(op)));
    let before = out.len();
    out.retain(|action| {
        let InvAction::Click(op) = action else {
            return true;
        };
        if drag && matches!(op, ClickOperation::QuickCraft(_)) {
            return false;
        }
        if !ours(op) {
            return true;
        }
        let (right, shift) = match op {
            ClickOperation::Pickup(PickupClick::Right { .. }) => (true, false),
            ClickOperation::Pickup(_) => (false, false),
            ClickOperation::QuickMove(QuickMoveClick::Left { .. }) => (false, true),
            ClickOperation::QuickMove(QuickMoveClick::Right { .. }) => (true, true),
            // Keys, middle and double clicks: no `SlotClick` says them.
            _ => return false,
        };
        events.push(torch_mod_api::ScreenInput::SlotClick {
            slot: op.slot_num().map_or(0, u32::from),
            right,
            shift,
            ctrl,
        });
        false
    });
    out.len() < before
}

/// One overlay drawing.
fn draw_overlay(p: &mut Painter, d: &torch_mod_api::Draw, (left, top): (f32, f32)) {
    match d {
        torch_mod_api::Draw::Blit(b) => blit(p, b, (left, top)),
        torch_mod_api::Draw::Fill {
            x,
            y,
            width,
            height,
            color,
        } => p.fill(
            left + *x as f32,
            top + *y as f32,
            *width as f32,
            *height as f32,
            *color,
        ),
        torch_mod_api::Draw::Item { item, count, x, y } => {
            let (x, y) = (left + *x as f32, top + *y as f32);
            p.item_icon(item.strip_prefix("minecraft:").unwrap_or(item), x, y);
            let count = u8::try_from(*count).unwrap_or(u8::MAX);
            p.item_decorations(x, y, count, 0, 0);
        }
        torch_mod_api::Draw::Characters { x, y, grid } => {
            let (left, top) = (left + *x as f32, top + *y as f32);
            for ([x, y, w, h], argb) in grid.backgrounds() {
                p.fill(left + x, top + y, w, h, argb);
            }
            let (w, h) = (grid.width as f32, grid.height as f32);
            let size = (grid.texture_width as f32, grid.texture_height as f32);
            for ([x, y, u, v], argb) in grid.characters() {
                p.texture_part(&grid.texture, (u, v, w, h), size, left + x, top + y, argb);
            }
        }
    }
}

/// A raw input screen's ticks, and the mouse on its `area`: presses and the
/// wheel over it, drags and releases of the buttons pressed on it.
fn raw_input(
    ctx: &ScreenCtx,
    raw: &mut Option<RawInput>,
    area: Option<[i32; 4]>,
    (left, top): (f32, f32),
    events: &mut Vec<torch_mod_api::ScreenInput>,
) {
    use torch_mod_api::{MouseAction, ScreenInput};
    let Some(area) = area else {
        *raw = None;
        return;
    };
    let input = ctx.input;
    let raw = raw.get_or_insert_with(|| RawInput {
        ticked: input.time,
        ..RawInput::default()
    });
    const TICK: f32 = 0.05;
    // After a stall, a few ticks and not all it missed.
    raw.ticked = raw.ticked.max(input.time - 5.0 * TICK);
    while input.time - raw.ticked >= TICK {
        raw.ticked += TICK;
        events.push(ScreenInput::Tick);
    }

    // Off the window, buttons are still let go, where the mouse last was.
    let at = ctx.mouse().map_or(raw.at, |m| (m.x - left, m.y - top));
    let [x, y, w, h] = area.map(|v| v as f32);
    let over = ctx.hovering(left + x, top + y, w, h);
    let mut mouse = |action, button| {
        events.push(ScreenInput::Mouse {
            action,
            button,
            x: at.0,
            y: at.1,
        });
    };
    let buttons = [
        (input.left_click, input.left_down),
        (input.right_click, input.right_down),
        (input.middle_click, input.middle_down),
    ];
    for (i, (click, down)) in buttons.into_iter().enumerate() {
        if click && over {
            raw.held[i] = true;
            mouse(MouseAction::Down, i as u8);
        } else if raw.held[i] && at != raw.at {
            mouse(MouseAction::Drag, i as u8);
        }
        if raw.held[i] && !down {
            raw.held[i] = false;
            mouse(MouseAction::Up, i as u8);
        }
    }
    if input.scroll != 0.0 && over {
        mouse(MouseAction::Wheel(input.scroll), 0);
    }
    raw.at = at;
}

/// The screen's text fields: focused by a click, edited by the client,
/// each change and Enter told to the plugin.
fn text_fields(
    p: &mut Painter,
    ctx: &ScreenCtx,
    ui: &mut PluginUi,
    screen: &torch_mod_api::Screen,
    (left, top): (f32, f32),
    events: &mut Vec<torch_mod_api::ScreenInput>,
) {
    let frame = p.frame;
    ui.fields
        .retain(|id, _| screen.text_fields.iter().any(|f| &f.id == id));
    for f in &screen.text_fields {
        let (x, y, w, h) = (
            left + f.x as f32,
            top + f.y as f32,
            f.width as f32,
            f.height as f32,
        );
        let max = if f.max_length == 0 { 32 } else { f.max_length };
        let (field, given) = ui.fields.entry(f.id.clone()).or_insert_with(|| {
            let mut field = crate::gui::widgets::TextBox::new(max, &f.hint);
            field.set_text(&f.text);
            (field, f.text.clone())
        });
        // The plugin set new text (a cleared search).
        if *given != f.text {
            field.set_text(&f.text);
            *given = f.text.clone();
        }
        field.max_len = max;
        field.bordered = f.bordered;
        field.placeholder.clone_from(&f.hint);
        if ctx.input.left_click {
            field.focused = ctx.hovering(x, y, w, h);
        }
        field.handle_mouse(ctx.input, &p.atlas.font, x, y, w, h);
        if field.focused {
            if field.handle_input(ctx.input) {
                given.clone_from(&field.text);
                events.push(torch_mod_api::ScreenInput::Text {
                    id: f.id.clone(),
                    text: field.text.clone(),
                });
            }
            if ctx.input.enter {
                events.push(torch_mod_api::ScreenInput::Submit {
                    id: f.id.clone(),
                    text: field.text.clone(),
                });
            }
        }
        field.draw(p, x, y, w, h, frame);
    }
}

/// The screen's scroll bars: the wheel over a bar's area steps it, a drag
/// of its track moves it; a new value is told to the plugin, whose answer
/// shows it.
fn scroll_bars(
    p: &mut Painter,
    ctx: &ScreenCtx,
    ui: &mut PluginUi,
    screen: &torch_mod_api::Screen,
    (left, top): (f32, f32),
    events: &mut Vec<torch_mod_api::ScreenInput>,
) {
    if !ctx.input.left_down {
        ui.drag = None;
    }
    for sb in &screen.scrolls {
        let (x, y, w, h) = (
            left + sb.x as f32,
            top + sb.y as f32,
            sb.width as f32,
            sb.height as f32,
        );
        let max = sb.max.max(0);
        let thumb = if sb.thumb_height > 0 {
            sb.thumb_height as f32
        } else {
            15.0
        };
        let [ax, ay, aw, ah] = sb.area.unwrap_or([sb.x, sb.y, sb.width, sb.height]);
        let over_area = ctx.hovering(left + ax as f32, top + ay as f32, aw as f32, ah as f32);
        if ctx.input.left_click && ctx.hovering(x, y, w, h) && max > 0 {
            ui.drag = Some(sb.id.clone());
        }
        let mut value = sb.value.clamp(0, max);
        if ui.drag.as_deref() == Some(sb.id.as_str())
            && let Some(m) = ctx.mouse()
        {
            let t = ((m.y - y - thumb / 2.0) / (h - thumb).max(1.0)).clamp(0.0, 1.0);
            value = (t * max as f32).round() as i32;
        } else if ctx.input.scroll != 0.0 && over_area {
            value = (value - ctx.input.scroll.signum() as i32).clamp(0, max);
        }
        if value != sb.value.clamp(0, max) {
            events.push(torch_mod_api::ScreenInput::Scroll {
                id: sb.id.clone(),
                value,
            });
        }
        let at = if max > 0 {
            (h - thumb) * sb.value.clamp(0, max) as f32 / max as f32
        } else {
            0.0
        };
        if sb.thumb.is_empty() {
            let sprite = if max > 0 {
                "container/creative_inventory/scroller"
            } else {
                "container/creative_inventory/scroller_disabled"
            };
            p.sprite(sprite, x, y + at, 12.0, thumb);
        } else {
            for b in &sb.thumb {
                blit(p, b, (x, y + at));
            }
        }
    }
}

fn blit(p: &mut Painter, b: &torch_mod_api::Blit, (left, top): (f32, f32)) {
    p.texture_part(
        &b.texture,
        (b.u, b.v, b.width as f32, b.height as f32),
        (b.texture_width as f32, b.texture_height as f32),
        left + b.x as f32,
        top + b.y as f32,
        0xFFFF_FFFF,
    );
}

/// The screen's buttons' looks (vanilla's, labelled, when they give none).
/// The one clicked this frame, with its `menu_button`, and the tooltip of
/// the one under the cursor (drawn last, over the slots).
fn draw_buttons<'s>(
    p: &mut Painter,
    ctx: &ScreenCtx,
    screen: &'s torch_mod_api::Screen,
    (left, top): (f32, f32),
) -> (Option<(String, Option<i32>)>, Option<&'s Vec<String>>) {
    let mut pressed = None;
    let mut tooltip = None;
    for b in &screen.buttons {
        let (x, y, w, h) = (
            left + b.x as f32,
            top + b.y as f32,
            b.width as f32,
            b.height as f32,
        );
        let hot = ctx.hovering(x, y, w, h);
        if b.look.is_empty() {
            crate::gui::widgets::Button::new(x, y, w, h, &b.label).draw(p, ctx);
        } else {
            let look = if hot && !b.hover.is_empty() {
                &b.hover
            } else {
                &b.look
            };
            for blit_ in look {
                blit(p, blit_, (left, top));
            }
            if !b.label.is_empty() {
                let tw = p.atlas.font.width_str(&b.label);
                p.text_plain(
                    &b.label,
                    x + ((w - tw) / 2.0).floor(),
                    y + ((h - 8.0) / 2.0).floor(),
                    0xFFFFFF,
                    true,
                );
            }
        }
        if hot {
            if ctx.input.left_click || ctx.input.right_click {
                pressed = Some((b.id.clone(), b.menu_button));
            }
            if !b.tooltip.is_empty() {
                tooltip = Some(&b.tooltip);
            }
        }
    }
    (pressed, tooltip)
}

fn draw_plain(
    p: &mut Painter,
    state: &mut GuiState,
    ctx: &ScreenCtx,
    snap: &Snapshot,
    count: usize,
    (left, top): (f32, f32),
    out: &mut Vec<InvAction>,
) -> Option<SlotStack> {
    let rows = rows(count, player_start(count, snap.container_player_start));
    // The chest sheet: its top edge, a slot row per row, then the inventory.
    let sheet = "container/generic_54";
    p.blit_sheet(sheet, 0.0, 0.0, CONTAINER_W, 17.0, left, top);
    for r in 0..rows {
        let y = top + 17.0 + r as f32 * SLOT_PITCH;
        p.blit_sheet(sheet, 0.0, 17.0, CONTAINER_W, SLOT_PITCH, left, y);
    }
    let bottom = top + 17.0 + rows as f32 * SLOT_PITCH;
    p.blit_sheet(sheet, 0.0, 126.0, CONTAINER_W, 96.0, left, bottom);
    let hovered = slots::panel(
        p,
        Layout::Modded,
        (left, top),
        ctx,
        snap,
        &mut state.slots,
        out,
    );
    let img_h = 114.0 + rows as f32 * SLOT_PITCH;
    super::draw_labels(p, snap, left, top, img_h, 8.0);
    hovered
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_too_wide_for_its_room_ends_in_dots() {
        let assets = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("reference/minecraft-26.3/assets/minecraft");
        let font = &crate::text::Font::load(&assets).0;
        let name = "Acoustic Grand Piano";
        assert_eq!(shorten(font, name, None), name);
        assert_eq!(shorten(font, name, Some(200)), name);
        let cut = shorten(font, name, Some(51));
        assert!(
            cut.ends_with("...") && font.width_str(&cut) <= 51.0,
            "{cut}"
        );
        assert!(font.width_str(&cut) > 40.0, "{cut}");
    }

    #[test]
    fn the_plain_grid_puts_the_inventory_under_the_menu_s_rows() {
        // 12 slots of the mod's: two rows.
        let placed = plain_layout(12 + PLAYER_SLOTS, None);
        assert_eq!(placed.size, (176.0, 150.0));
        assert_eq!(placed.slots[9], Some((8.0, 36.0)));
        // The inventory's first slot, then the hotbar's.
        assert_eq!(placed.slots[12], Some((8.0, 67.0)));
        assert_eq!(placed.slots[12 + 27], Some((8.0, 125.0)));
    }

    #[test]
    fn slots_after_the_player_s_join_the_menu_s_grid() {
        // 4 storage slots, the player's 36, then 3 upgrade slots: one row.
        let placed = plain_layout(4 + PLAYER_SLOTS + 3, Some(4));
        assert_eq!(placed.slots[3], Some((62.0, 18.0)));
        assert_eq!(placed.slots[4], Some((8.0, 49.0)));
        assert_eq!(placed.slots[4 + PLAYER_SLOTS], Some((80.0, 18.0)));
        assert_eq!(placed.slots[4 + PLAYER_SLOTS + 2], Some((116.0, 18.0)));
    }

    #[test]
    fn a_screen_s_missing_player_slots_sit_where_vanilla_s_do() {
        let screen = torch_mod_api::Screen {
            width: 176,
            height: 166,
            slots: vec![Some([56, 17]), None],
            ..Default::default()
        };
        let placed = screen_layout(&screen, 2 + PLAYER_SLOTS, None);
        assert_eq!(placed.slots[0], Some((56.0, 17.0)));
        assert_eq!(placed.slots[1], None);
        assert_eq!(placed.slots[2], Some((8.0, 84.0)));
        assert_eq!(placed.slots[2 + 27], Some((8.0, 142.0)));
        assert_eq!(slot_pos(usize::MAX), HIDDEN);
    }

    #[test]
    fn a_slot_hung_off_the_panel_isnt_outside() {
        let atlas = crate::gui::atlas::build_gui_atlas(&crate::assets_root());
        let mut p = Painter::new(&atlas, 0);
        let screen = torch_mod_api::Screen {
            width: 176,
            height: 166,
            slots: vec![Some([-15, 6])],
            ..Default::default()
        };
        *PLACED.write() = screen_layout(&screen, 1 + PLAYER_SLOTS, None);
        let snap = Snapshot {
            menu_slots: vec![SlotStack::default(); 1 + PLAYER_SLOTS].into(),
            carried: SlotStack {
                item: "stone",
                count: 1,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut release = |x: f32| {
            let input = crate::gui::GuiInput {
                mouse: Some(bevy::math::Vec2::new(100.0 + x, 110.0)),
                left_release: true,
                ..Default::default()
            };
            let ctx = ScreenCtx {
                input: &input,
                vw: 400.0,
                vh: 300.0,
            };
            let mut out = Vec::new();
            let state = &mut slots::SlotState::default();
            slots::panel(
                &mut p,
                Layout::Modded,
                (100.0, 100.0),
                &ctx,
                &snap,
                state,
                &mut out,
            );
            out.len()
        };
        assert_eq!(release(-10.0), 0, "over the slot: nothing dropped");
        assert_eq!(release(-40.0), 1, "past it: the stack is dropped");
    }

    #[test]
    fn a_raw_screen_hears_ticks_and_a_drag_off_its_area() {
        use torch_mod_api::{MouseAction, ScreenInput};
        let mut raw = None;
        let mut frame = |time, mouse, click, down, scroll| {
            let input = crate::gui::render::GuiInput {
                mouse: Some(bevy::math::Vec2::from(mouse)),
                time,
                left_click: click,
                left_down: down,
                scroll,
                ..Default::default()
            };
            let ctx = ScreenCtx {
                input: &input,
                vw: 400.0,
                vh: 300.0,
            };
            let mut events = Vec::new();
            let area = Some([10, 10, 20, 20]);
            raw_input(&ctx, &mut raw, area, (100.0, 50.0), &mut events);
            events
        };
        let mouse = |action, x, y| ScreenInput::Mouse {
            action,
            button: 0,
            x,
            y,
        };
        // Pressed outside: not its press, nor its drag.
        assert_eq!(frame(1.0, [5.0, 5.0], true, true, 1.0), []);
        assert_eq!(frame(1.0, [115.0, 65.0], false, false, 0.0), []);
        let down = frame(1.0, [115.0, 65.0], true, true, 0.0);
        assert_eq!(down, [mouse(MouseAction::Down, 15.0, 15.0)]);
        assert_eq!(frame(1.0, [115.0, 65.0], false, true, 0.0), []);
        let drag = frame(1.0, [200.0, 65.0], false, true, 0.0);
        assert_eq!(drag, [mouse(MouseAction::Drag, 100.0, 15.0)]);
        let up = frame(1.0, [200.0, 65.0], false, false, 0.0);
        assert_eq!(up, [mouse(MouseAction::Up, 100.0, 15.0)]);
        let wheel = frame(1.0, [115.0, 65.0], false, false, -1.0);
        assert_eq!(wheel, [mouse(MouseAction::Wheel(-1.0), 15.0, 15.0)]);
        let ticks = |events: Vec<_>| events.iter().filter(|e| **e == ScreenInput::Tick).count();
        assert_eq!(ticks(frame(1.12, [0.0, 0.0], false, false, 0.0)), 2);
        assert!(ticks(frame(60.0, [0.0, 0.0], false, false, 0.0)) <= 5);
    }

    #[test]
    fn a_menu_smaller_than_the_inventory_has_no_player_slots() {
        assert_eq!(player_start(9, None), 9);
        let placed = plain_layout(27, None);
        // Three rows of its own, none taken for the inventory.
        assert_eq!(placed.size, (176.0, 168.0));
        assert_eq!(placed.slots[26], Some((152.0, 54.0)));
    }

    #[test]
    fn plugin_slot_clicks_go_to_the_plugin_only() {
        use azalea_inventory::operations::*;
        let click = |op: ClickOperation| InvAction::Click(op);
        let craft = |status| {
            click(ClickOperation::QuickCraft(QuickCraftClick {
                kind: QuickCraftKind::Left,
                status,
            }))
        };
        let mut out = vec![
            click(PickupClick::Left { slot: Some(3) }.into()),
            click(QuickMoveClick::Right { slot: 3 }.into()),
            click(ThrowClick::All { slot: 3 }.into()),
            click(PickupClick::Left { slot: Some(5) }.into()),
            craft(QuickCraftStatus::Start),
            craft(QuickCraftStatus::Add { slot: 5 }),
            craft(QuickCraftStatus::Add { slot: 3 }),
            craft(QuickCraftStatus::End),
        ];
        let mut events = Vec::new();
        assert!(take_plugin_clicks(&[3], true, &mut out, &mut events));
        // Only the click on slot 5 reaches the server; the drag is gone whole.
        assert_eq!(out.len(), 1);
        assert!(matches!(
            out[0],
            InvAction::Click(ClickOperation::Pickup(PickupClick::Left { slot: Some(5) }))
        ));
        use torch_mod_api::ScreenInput::SlotClick;
        assert_eq!(
            events,
            [
                SlotClick {
                    slot: 3,
                    right: false,
                    shift: false,
                    ctrl: true
                },
                SlotClick {
                    slot: 3,
                    right: true,
                    shift: true,
                    ctrl: true
                },
            ]
        );
    }
}
