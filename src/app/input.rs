use bevy::input::keyboard::{Key, KeyboardInput};
use bevy::input::mouse::{AccumulatedMouseMotion, AccumulatedMouseScroll, MouseScrollUnit};
use bevy::prelude::*;
use bevy::window::{CursorGrabMode, CursorOptions, PrimaryWindow, WindowFocused};

use crate::app::systems::{Shared, WorldCamera, enter_screen};
use crate::gui::keybinds::Action;
use crate::session::{
    DropRequest, Gamemode, InvAction, MOVE_BACK, MOVE_DESCEND, MOVE_FORWARD, MOVE_JUMP, MOVE_LEFT,
    MOVE_RIGHT, MOVE_SNEAK, MOVE_SPRINT,
};

/// The wait before a reconnect, for the server to see the last one close.
const RECONNECT_DELAY: std::time::Duration = std::time::Duration::from_millis(500);

#[derive(Resource, Default)]
pub(crate) struct CameraAngles {
    pub(crate) yaw: f32,
    pub(crate) pitch: f32,
}

impl CameraAngles {
    pub(crate) fn rotation(&self) -> Quat {
        Quat::from_rotation_y(self.yaw.to_radians())
            * Quat::from_rotation_x(self.pitch.to_radians())
    }
}

#[derive(Resource, Default)]
pub struct FreecamState {
    pub active: bool,
}

#[derive(Resource, Default)]
pub struct ThirdPersonState {
    pub active: bool,
}

pub(crate) const THIRD_PERSON_DISTANCE: f32 = 4.0;

pub(crate) fn run_exit_tasks() {
    save_on_session_end();
    crate::client::bot::shutdown_connection();
}

#[inline]
fn save_on_session_end() {
    crate::modules::save();
    crate::gui::command_history::save();
}

fn reset_session_gui(
    state: &mut crate::gui::GuiState,
    #[cfg(feature = "skins")] faces: &mut crate::gui::player_faces::PlayerFaces,
) {
    save_on_session_end();
    state.chat.reset_for_session();
    state.hud = Default::default();
    state.hud_overlays = Default::default();
    state.toasts = Default::default();
    state.advancements = Default::default();
    #[cfg(feature = "skins")]
    faces.reset();
}

struct NavPoll {
    ended: Option<Option<Vec<crate::text::Span>>>,
    container_id: i32,
    container_kind: crate::session::ContainerKind,

    sleeping: bool,
    dead: bool,
    death_opening: Option<(Option<Vec<crate::text::Span>>, i32, bool)>,
}

pub(crate) fn apply_gui_nav(
    shared: Res<Shared>,
    mut state: ResMut<crate::gui::GuiState>,
    mut windows: Query<(&mut Window, &mut CursorOptions), With<PrimaryWindow>>,
    mut exit: bevy::ecs::message::MessageWriter<AppExit>,
    mut last_container_id: Local<i32>,
    mut reconnect: Local<Option<(String, crate::platform::time::Instant)>>,
    #[cfg(feature = "skins")] mut faces: ResMut<crate::gui::player_faces::PlayerFaces>,
) {
    if std::mem::take(&mut state.quit) {
        crate::client::bus::request(crate::client::bus::ClientRequest::Quit);
        let _ = &shared;
        exit.write(AppExit::Success);
        return;
    }
    if std::mem::take(&mut state.disconnect) {
        crate::client::bot::request_disconnect();
        reset_session_gui(
            &mut state,
            #[cfg(feature = "skins")]
            &mut faces,
        );
    }
    use crate::gui::Screen;
    let poll = {
        let mut s = shared.0.lock().unwrap();
        let ended = std::mem::replace(&mut s.disconnected_pending, false)
            .then(|| s.disconnect_reason.take());
        let dead = s.session.vitals.dead;
        let death_opening = dead
            && (state.screen == Screen::None
                || state.screen.is_modal()
                || state.screen == Screen::Advancements)
            && s.session.vitals.show_death_screen;
        NavPoll {
            ended,
            container_id: s.session.container.container_id,
            container_kind: s.session.container.container_kind,

            sleeping: s.session.sleeping,
            dead,
            death_opening: death_opening.then(|| {
                (
                    s.session.vitals.death_cause.clone(),
                    s.session.vitals.death_score,
                    s.session.hardcore,
                )
            }),
        }
    };
    if let Some(mut reason) = poll.ended {
        reset_session_gui(
            &mut state,
            #[cfg(feature = "skins")]
            &mut faces,
        );
        // A NeoForge server named channels to claim, or a server its
        // version: join again with them.
        let switched = crate::protocol::switch::take_retry();
        if let Some(address) = crate::client::neoforge::take_retry().or(switched) {
            shared.0.lock().unwrap().session.status =
                Some(format!("Connecting to {address}...").into());
            *reconnect = Some((address, crate::platform::time::Instant::now()));
            state.nav = Some(crate::gui::Screen::None);
        } else {
            let lines = crate::client::neoforge::take_failure_lines();
            if !lines.is_empty() {
                let spans = reason.get_or_insert_with(Vec::new);
                spans.push(crate::text::Span {
                    text: format!("\n\n{}", lines.join("\n")),
                    style: crate::text::Style::colored(0xAAAAAA),
                });
            }
            state.nav = Some(crate::gui::Screen::Disconnected);
            state.disconnect_reason = reason;
        }
    }
    // The player picked a server: that replaces any reconnect.
    if state.connect.is_some() {
        *reconnect = None;
        crate::protocol::switch::clear();
    }
    // The last connection must wind down first, or the new one is refused.
    if reconnect
        .as_ref()
        .is_some_and(|(_, at)| at.elapsed() >= RECONNECT_DELAY)
        && !crate::client::bot::is_started()
        && crate::client::bot::may_login_again()
    {
        state.connect = reconnect.take().map(|(address, _)| address);
    }
    if let Some(address) = state.connect.take() {
        crate::client::bot::start_bot(address);
        let mut s = shared.0.lock().unwrap();
        s.render_distance_sent = None;
        s.skin_prefs_sent = None;
        s.chat_prefs_sent = None;
    }
    let (container_id, kind) = (poll.container_id, poll.container_kind);
    if container_id != *last_container_id && container_id != 0 {
        if kind.is_some() {
            crate::app::systems::reset_menu_state(&mut state);
            state.nav = Some(Screen::Container(kind));
        } else if state.screen.is_container() {
            crate::app::systems::reset_menu_state(&mut state);
            state.nav = Some(Screen::None);
        }
    } else if container_id == 0 && state.screen.is_container() {
        state.nav = Some(Screen::None);
    }
    *last_container_id = container_id;

    let mut sign_editor_open = None;
    let mut signing_prompt = false;
    let mut book_open = None;
    let mut book_edit_open = None;
    let mut command_block_open = None;
    let mut dialog_show = None;
    let mut dialog_clear = false;
    // The game's events, in order.
    for event in crate::client::bus::take_events() {
        use crate::client::bus::ClientEvent;
        match event {
            ClientEvent::ShowCredits => {
                state.win.pending = true;
                state.nav = Some(Screen::EndPoem);
            }
            ClientEvent::OpenOpBlock(kind, pos) => {
                state.op_block.open(kind, pos);
                state.nav = Some(Screen::OpBlock);
            }
            ClientEvent::TotemActivated => state.effects.totem(),
            ClientEvent::ElderGuardian => {
                state.effects.elder = Some(crate::platform::time::Instant::now())
            }
            ClientEvent::OpenCommandBlock(req) => command_block_open = Some(req),
            ClientEvent::OpenSignEditor(req) => sign_editor_open = Some(req),
            ClientEvent::OpenBook(hand) => book_open = Some(hand),
            ClientEvent::EditBook(req) => book_edit_open = Some(req),
            ClientEvent::ShowDialog(dialog) => dialog_show = Some(dialog),
            ClientEvent::ClearDialog => dialog_clear = true,
            ClientEvent::SigningPrompt => signing_prompt = true,
            ClientEvent::CustomPayload { .. } => {}
        }
    }
    if let Some(req) = command_block_open {
        state.command_block.open(req.pos, req.mode, req.conditional);
        state.nav = Some(Screen::CommandBlock);
    }
    if let Some(req) = sign_editor_open {
        let pos = req.pos;
        if state.screen == Screen::SignEdit {
            let mut s = shared.0.lock().unwrap();
            s.session.editors.sign_update = Some(state.sign_edit.close(None));
        }
        state.sign_edit.open(req);
        state.nav = Some(Screen::SignEdit);
        shared.0.lock().unwrap().session.editors.sign_edit_open_pos = Some(pos);
    }

    if book_open.is_some() || book_edit_open.is_some() {
        let (view, edit) = {
            let s = shared.0.lock().unwrap();
            let selected = s.session.inventory.hotbar_selected;
            let book_of = |hand: crate::session::InteractionHand| {
                s.session
                    .inventory
                    .hotbar
                    .get(hand.hotbar_index(selected))
                    .and_then(|slot| slot.book.as_deref())
                    .cloned()
            };
            (
                book_open.and_then(&book_of),
                book_edit_open.and_then(|req| book_of(req.hand).map(|book| (req, book, selected))),
            )
        };
        if let Some(book) = view {
            state.book.open_view(&book);
            state.nav = Some(Screen::BookView);
        } else if let Some((req, book, selected)) = edit {
            state.book.open_edit(&book, req.hand, selected, &req.author);
            state.nav = Some(Screen::BookEdit);
        }
    }

    if let Some(dialog) = dialog_show {
        let current = state.screen;
        state.dialog.show(dialog, current);
        state.nav = Some(Screen::Dialog);
    }
    if dialog_clear && state.screen == Screen::Dialog {
        state.nav = Some(state.dialog.clear());
    }

    if signing_prompt && state.screen != Screen::SignedChatPrompt {
        state.nav = Some(Screen::SignedChatPrompt);
    }

    if state.nav.is_none() {
        let (sleeping, dead) = (poll.sleeping, poll.dead);
        if let Some((cause, score, hardcore)) = poll.death_opening {
            state.death.open(cause, score, hardcore);
            state.nav = Some(Screen::Death);
        } else if !dead && state.screen == Screen::Death {
            state.nav = Some(Screen::None);
        } else if sleeping && matches!(state.screen, Screen::None | Screen::Chat) {
            // In bed the chat stays up, with what was being typed.
            if state.screen == Screen::None {
                state.chat.open("");
            }
            state.nav = Some(Screen::Sleep);
        } else if !sleeping && state.screen == Screen::Sleep {
            // `onPlayerWokeUp`: a message being typed carries on in chat.
            if state.chat.draft_is_empty() {
                state.chat.close();
                state.nav = Some(Screen::None);
            } else {
                state.nav = Some(Screen::Chat);
            }
        }
    }

    let Some(next) = state.nav.take() else { return };
    if next == state.screen {
        return;
    }
    let is_container_screen = |s: Screen| s.is_modal();
    if is_container_screen(state.screen) && !is_container_screen(next) {
        shared
            .0
            .lock()
            .unwrap()
            .session
            .inventory
            .inv_actions
            .push(InvAction::Close);
    }
    if state.screen == Screen::Dialog && next != Screen::Dialog {
        state.dialog.clear();
    }
    if state.screen == Screen::CommandBlock && next != Screen::CommandBlock {
        let mut s = shared.0.lock().unwrap();
        s.session.editors.command_block_pos = None;
        s.session.editors.command_block_data = None;
    }
    if state.screen == Screen::SignEdit && next != Screen::SignEdit {
        let mut s = shared.0.lock().unwrap();
        let rev = s
            .session
            .world
            .block_entities
            .get(&state.sign_edit.key())
            .map(|info| info.rev);
        s.session.editors.sign_update = Some(state.sign_edit.close(rev));
        s.session.editors.sign_edit_open_pos = None;
    }
    enter_screen(next, &mut state, &shared, &mut windows);
}

/// Minecraft's yaw and pitch from `from` towards `to`, as `Entity.lookAt`.
fn look_at_angles(from: [f64; 3], to: [f64; 3]) -> (f32, f32) {
    let (dx, dy, dz) = (to[0] - from[0], to[1] - from[1], to[2] - from[2]);
    let horizontal = (dx * dx + dz * dz).sqrt();
    let pitch = -(dy.atan2(horizontal).to_degrees());
    let yaw = dz.atan2(dx).to_degrees() - 90.0;
    (yaw as f32, pitch as f32)
}

pub(crate) fn mouse_look(
    motion: Res<AccumulatedMouseMotion>,
    mut angles: ResMut<CameraAngles>,
    shared: Res<Shared>,
    freecam: Res<FreecamState>,
    mut camera: Query<&mut Transform, With<WorldCamera>>,
    state: Res<crate::gui::GuiState>,
    time: Res<Time>,
    mut boat_turn: Local<BoatTurn>,
    zoom: Res<ZoomState>,
) {
    // A teleport turns the view to the look it carries. Minecraft's yaw is
    // -camera yaw - 180 and its pitch the camera's negated.
    let teleport = shared.0.lock().unwrap().session.teleport_look.take();
    if let Some((yaw, pitch, relative_yaw, relative_pitch)) = teleport
        && !freecam.active
    {
        angles.yaw = if relative_yaw {
            angles.yaw - yaw
        } else {
            -yaw - 180.0
        };
        angles.pitch = if relative_pitch {
            angles.pitch - pitch
        } else {
            -pitch
        }
        .clamp(-89.0, 89.0);
        if let Ok(mut t) = camera.single_mut() {
            t.rotation = angles.rotation();
        }
        let mut s = shared.0.lock().unwrap();
        s.camera_yaw = angles.yaw;
        s.camera_pitch = angles.pitch;
    }
    // A look-at (`LocalPlayer.lookAt`): aimed from the player's feet or eyes
    // at the point.
    let look_at = {
        let mut s = shared.0.lock().unwrap();
        s.session.look_at.take().map(|target| {
            let eye = if target.1 {
                f64::from(crate::app::systems::session_eye_height(&s.session))
            } else {
                0.0
            };
            let p = s.session.player_pos;
            (
                target.0,
                [f64::from(p[0]), f64::from(p[1]) + eye, f64::from(p[2])],
            )
        })
    };
    if let Some((target, from)) = look_at
        && !freecam.active
    {
        let (yaw, pitch) = look_at_angles(from, target);
        angles.yaw = -yaw - 180.0;
        angles.pitch = (-pitch).clamp(-89.0, 89.0);
        if let Ok(mut t) = camera.single_mut() {
            t.rotation = angles.rotation();
        }
        let mut s = shared.0.lock().unwrap();
        s.camera_yaw = angles.yaw;
        s.camera_pitch = angles.pitch;
    }
    // Spectating: the view turns with the spectated entity, not the mouse.
    let spectate = shared.0.lock().unwrap().session.spectate;
    if let Some((_, yaw, pitch)) = spectate
        && !freecam.active
    {
        angles.yaw = -yaw - 180.0;
        angles.pitch = (-pitch).clamp(-89.0, 89.0);
        if let Ok(mut t) = camera.single_mut() {
            t.rotation = angles.rotation();
        }
        let mut s = shared.0.lock().unwrap();
        s.camera_yaw = angles.yaw;
        s.camera_pitch = angles.pitch;
        return;
    }
    // On mobile, the touch controls drive the camera unless the user picked a
    // physical mouse.
    if crate::gui::touch_active(&state.options) {
        return;
    }
    // The boat being steered turns the view with it. Minecraft's yaw runs
    // the other way to the camera's.
    let nudge = boat_turn.step(
        std::mem::take(&mut shared.0.lock().unwrap().session.vehicle_yaw_nudge),
        time.delta_secs(),
    );
    if nudge != 0.0 && !freecam.active {
        angles.yaw -= nudge;
        if let Ok(mut t) = camera.single_mut() {
            t.rotation = angles.rotation();
        }
        let mut s = shared.0.lock().unwrap();
        s.camera_yaw = angles.yaw;
    }
    {
        let hand = if state.screen.is_open() {
            Vec2::ZERO
        } else {
            // Zoomed in, the mouse slows with the view.
            motion.delta * state.options.look_scale() * zoom.factor
        };
        if hand == Vec2::ZERO && !crate::modules::hooks::drives_look() {
            return;
        }
        apply_look(
            hand.x,
            hand.y,
            &mut angles,
            &mut camera,
            &shared,
            freecam.active,
            time.delta_secs(),
        );
    }
}

/// The steered boat's turn, handed to the view at the pace it arrives.
/// `positionRider` turns only `yRot` once a tick, and the camera draws
/// `lerp(partialTick, yRotO, yRot)`, so vanilla's view glides with the boat.
/// Each tick's turn plays out over a tick's worth of frame time, faster when
/// turns back up, so the view never steps.
#[derive(Default)]
pub(crate) struct BoatTurn {
    remaining: f32,
    /// Degrees a second of the last tick's turn.
    rate: f32,
}

const TICK_SECONDS: f32 = 0.05;

impl BoatTurn {
    fn step(&mut self, arrived: f32, dt: f32) -> f32 {
        if arrived != 0.0 {
            self.remaining += arrived;
            self.rate = arrived.abs() / TICK_SECONDS;
        }
        if self.remaining == 0.0 {
            return 0.0;
        }
        // At least the last tick's pace; a backlog drains within a tick.
        let rate = self.rate.max(self.remaining.abs() / TICK_SECONDS);
        let turn = (rate * dt)
            .min(self.remaining.abs())
            .copysign(self.remaining);
        self.remaining -= turn;
        if self.remaining.abs() < 1e-4 {
            self.remaining = 0.0;
        }
        turn
    }
}

pub(crate) const LOOK_SCALE: f32 = 0.15;

pub(crate) fn apply_look(
    dx: f32,
    dy: f32,
    angles: &mut CameraAngles,
    camera: &mut Query<&mut Transform, With<WorldCamera>>,
    shared: &Shared,
    freecam_active: bool,
    dt: f32,
) {
    let (dx, dy) = if !freecam_active && crate::modules::hooks::shapes_look() {
        let s = shared.0.lock().unwrap();
        crate::modules::hooks::look_delta(&s, angles.yaw, angles.pitch, dt, (dx, dy))
    } else {
        (dx, dy)
    };

    angles.yaw -= dx;
    angles.pitch = (angles.pitch - dy).clamp(-89., 89.);
    // `Entity.turn` then `onPassengerTurned`: a boat's driver looks no more
    // than 105° off its bow. Minecraft's yaw is -camera yaw - 180.
    if !freecam_active && let Some(boat_yaw) = shared.0.lock().unwrap().session.steered_boat_yaw {
        let yaw = crate::play::boat::clamp_driver_yaw(-angles.yaw - 180.0, boat_yaw);
        angles.yaw = -yaw - 180.0;
    }
    if let Ok(mut t) = camera.single_mut() {
        t.rotation = angles.rotation();
    }
    if freecam_active {
        return;
    }
    let mut s = shared.0.lock().unwrap();
    s.camera_yaw = angles.yaw;
    s.camera_pitch = angles.pitch;
}

pub(crate) fn bot_movement_input(
    keys: Res<ButtonInput<KeyCode>>,
    buttons: Res<ButtonInput<MouseButton>>,
    freecam: Res<FreecamState>,
    time: Res<Time>,
    shared: Res<Shared>,
    state: Res<crate::gui::GuiState>,
    mut intent: ResMut<crate::app::intent::Intent>,
    mut last_forward_tap: Local<Option<f32>>,
    mut sprint_latch: Local<bool>,
    mut toggled: Local<Toggled>,
) {
    if freecam.active || state.screen.is_open() || crate::gui::keyboard_elsewhere() {
        *last_forward_tap = None;
        *sprint_latch = false;
        return;
    }
    let options = &state.options;
    toggled.update(
        options.toggle_crouch,
        state.keybinds.just(Action::Sneak, &keys, &buttons),
        options.toggle_sprint,
        state.keybinds.just(Action::Sprint, &keys, &buttons),
    );
    let binds = &state.keybinds;
    let down = |action| binds.down(action, &keys, &buttons);
    let fwd = down(Action::Forward);
    let back = down(Action::Back);
    let left = down(Action::Left);
    let right = down(Action::Right);
    let jump = down(Action::Jump);
    let shift = if options.toggle_crouch {
        toggled.crouch
    } else {
        down(Action::Sneak)
    };
    let sprint_key = if options.toggle_sprint {
        toggled.sprint
    } else {
        down(Action::Sprint)
    };

    let flying = {
        let mut s = shared.0.lock().unwrap();
        s.session.auto_jump = state.options.auto_jump;
        s.session.flying
    };
    let now = time.elapsed_secs();
    if binds.just(Action::Forward, &keys, &buttons) {
        if last_forward_tap.is_some_and(|t| now - t <= FLY_DOUBLE_TAP_SECS) {
            *sprint_latch = true;
            *last_forward_tap = None;
        } else {
            *last_forward_tap = Some(now);
        }
    }
    if !fwd || shift {
        *sprint_latch = false;
    }

    let sprint = sprint_key || *sprint_latch;
    let descend = flying && shift;

    intent.walk(
        (fwd as u8) * MOVE_FORWARD
            | (back as u8) * MOVE_BACK
            | (left as u8) * MOVE_LEFT
            | (right as u8) * MOVE_RIGHT
            | (jump as u8) * MOVE_JUMP
            | (sprint as u8) * MOVE_SPRINT
            | (descend as u8) * MOVE_DESCEND
            | (shift as u8) * MOVE_SNEAK,
    );
}

/// Latched sneak and sprint for the toggle options; a latch drops when its
/// option is switched back to hold.
#[derive(Default)]
pub(crate) struct Toggled {
    crouch: bool,
    sprint: bool,
}

impl Toggled {
    fn update(&mut self, crouch_on: bool, crouch_tap: bool, sprint_on: bool, sprint_tap: bool) {
        self.crouch = crouch_on && (self.crouch != crouch_tap);
        self.sprint = sprint_on && (self.sprint != sprint_tap);
    }
}

pub(crate) const FLY_DOUBLE_TAP_SECS: f32 = 7.0 / 20.0;

pub(crate) fn flight_toggle_input(
    keys: Res<ButtonInput<KeyCode>>,
    buttons: Res<ButtonInput<MouseButton>>,
    freecam: Res<FreecamState>,
    time: Res<Time>,
    shared: Res<Shared>,
    mut last_tap: Local<Option<f32>>,
    state: Res<crate::gui::GuiState>,
) {
    if !state.keybinds.just(Action::Jump, &keys, &buttons)
        || freecam.active
        || state.screen.is_open()
    {
        return;
    }
    let now = time.elapsed_secs();
    let doubled = last_tap.is_some_and(|t| now - t <= FLY_DOUBLE_TAP_SECS);
    if !doubled {
        *last_tap = Some(now);
        return;
    }
    *last_tap = None;

    let mut s = shared.0.lock().unwrap();
    if matches!(s.session.gamemode, Gamemode::Creative | Gamemode::Spectator) {
        s.session.fly_toggle = true;
    }
}

/// Lets the cursor go when the window loses focus, and takes it back when
/// the window regains focus with no screen open, so the game has the mouse
/// again without a trip through the pause menu. Coming back with the cursor
/// outside the window, the OS can refuse the grab for a frame or two while
/// the window comes to the front, so the grab is pressed again for a few
/// frames, each time with the cursor put back in the window's centre.
pub(crate) fn window_focus_cursor(
    mut events: bevy::ecs::message::MessageReader<WindowFocused>,
    mut windows: Query<(&mut Window, &mut CursorOptions), With<PrimaryWindow>>,
    mut state: ResMut<crate::gui::GuiState>,
    mut regrab: Local<u8>,
) {
    const REGRAB_FRAMES: u8 = 10;
    for ev in events.read() {
        let Ok((_, opts)) = windows.single_mut() else {
            continue;
        };
        if !ev.focused {
            *regrab = 0;
            crate::app::systems::apply_cursor(opts, CursorGrabMode::None, true);
            // `pauseOnLostFocus`.
            if state.options.pause_on_lost_focus && state.screen == crate::gui::Screen::None {
                state.nav = Some(crate::gui::Screen::Pause);
            }
        } else if !state.screen.is_open() {
            *regrab = REGRAB_FRAMES;
        }
    }
    if *regrab == 0 {
        return;
    }
    *regrab -= 1;
    let Ok((window, opts)) = windows.single_mut() else {
        return;
    };
    if !window.focused || state.screen.is_open() {
        *regrab = 0;
        return;
    }
    let (grab, visible) = crate::app::systems::world_cursor();
    #[cfg(not(target_os = "android"))]
    {
        let mut window = window;
        let center = Vec2::new(window.width() / 2.0, window.height() / 2.0);
        window.set_cursor_position(Some(center));
    }
    #[cfg(target_os = "android")]
    let _ = window;
    // Written every time, so the window backend sends the grab again.
    crate::app::systems::apply_cursor(opts, grab, visible);
}

pub(crate) fn track_lifecycle(
    mut lifecycle: bevy::ecs::message::MessageReader<bevy::window::AppLifecycle>,
) {
    for event in lifecycle.read() {
        match event {
            bevy::window::AppLifecycle::Suspended => crate::platform::notify::suspended(),
            bevy::window::AppLifecycle::Running => crate::platform::notify::resumed(),
            _ => {}
        }
    }
}

pub(crate) fn fullscreen_key(
    keys: Res<ButtonInput<KeyCode>>,
    buttons: Res<ButtonInput<MouseButton>>,
    state: Res<crate::gui::GuiState>,
) {
    if state.keybinds.just(Action::Fullscreen, &keys, &buttons) {
        crate::platform::fullscreen::toggle();
    }
}

/// Screenshot key, global as vanilla's `handleGlobalKeyPress`: menus,
/// screens and text fields too; not with F3 held. A press that binds a
/// key in Controls is skipped (capture now or last frame, either order).
pub(crate) fn screenshot_key(
    keys: Res<ButtonInput<KeyCode>>,
    buttons: Res<ButtonInput<MouseButton>>,
    state: Res<crate::gui::GuiState>,
    mut commands: Commands,
    mut was_capturing: Local<bool>,
) {
    let capturing = state.keybinds.capturing.is_some();
    let binding = std::mem::replace(&mut *was_capturing, capturing) || capturing;
    if !binding
        && !state.keybinds.down(Action::DebugModifier, &keys, &buttons)
        && state.keybinds.just(Action::Screenshot, &keys, &buttons)
    {
        crate::app::screenshot::request(&mut commands);
    }
}

pub(crate) fn poll_module_binds(
    keys: Res<ButtonInput<KeyCode>>,
    buttons: Res<ButtonInput<MouseButton>>,
    state: Res<crate::gui::GuiState>,
) {
    use crate::gui::keybinds::Bound;
    use crate::modules::store;

    if state.screen.is_open() {
        return;
    }
    for id in crate::modules::registry::Id::ALL {
        let pressed = match store().bind(id) {
            Bound::Unbound => false,
            Bound::Key(code) => keys.just_pressed(code),
            Bound::Mouse(button) => buttons.just_pressed(button),
        };
        if pressed {
            store().toggle(id);
        }
    }
}

pub(crate) fn toggle_third_person(
    keys: Res<ButtonInput<KeyCode>>,
    buttons: Res<ButtonInput<MouseButton>>,
    mut third_person: ResMut<ThirdPersonState>,
    state: Res<crate::gui::GuiState>,
) {
    if state.screen.is_open() {
        return;
    }
    if state
        .keybinds
        .just(Action::TogglePerspective, &keys, &buttons)
    {
        third_person.active = !third_person.active;
    }
}

pub(crate) fn toggle_freecam(
    keys: Res<ButtonInput<KeyCode>>,
    buttons: Res<ButtonInput<MouseButton>>,
    mut freecam: ResMut<FreecamState>,
    mut angles: ResMut<CameraAngles>,
    shared: Res<Shared>,
    mut camera: Query<&mut Transform, With<WorldCamera>>,
    mut state: ResMut<crate::gui::GuiState>,
) {
    if state.screen.is_open() {
        return;
    }
    if state.keybinds.just(Action::Freecam, &keys, &buttons) && state.options.freecam {
        crate::modules::freecam::toggle();
    }
    // Turned off in Features: leave freecam.
    if !state.options.freecam && crate::modules::freecam::active() {
        crate::modules::freecam::toggle();
    }
    if state.keybinds.just(Action::ToggleLighting, &keys, &buttons) {
        state.options.lighting_enabled = !state.options.lighting_enabled;
        crate::gui::save_options(&state.options);
    }
    if state
        .keybinds
        .just(Action::ToggleShaderPack, &keys, &buttons)
    {
        state.shaderpacks.toggle();
    }
    let want = crate::modules::freecam::active();

    if want != freecam.active {
        freecam.active = want;
        if !freecam.active {
            let s = shared.0.lock().unwrap();
            angles.yaw = s.camera_yaw;
            angles.pitch = s.camera_pitch;
            drop(s);
            if let Ok(mut t) = camera.single_mut() {
                t.rotation = angles.rotation();
            }
        }
    }
}

pub(crate) fn freecam_movement(
    keys: Res<ButtonInput<KeyCode>>,
    buttons: Res<ButtonInput<MouseButton>>,
    freecam: Res<FreecamState>,
    angles: Res<CameraAngles>,
    mut camera: Query<&mut Transform, With<WorldCamera>>,
    time: Res<Time>,
    state: Res<crate::gui::GuiState>,
) {
    if !freecam.active || state.screen.is_open() {
        return;
    }
    let Ok(mut transform) = camera.single_mut() else {
        return;
    };

    let binds = &state.keybinds;
    let down = |action| binds.down(action, &keys, &buttons);
    let speed = crate::modules::freecam::speed(down(Action::Sprint));
    let dt = time.delta_secs();

    let yaw_rad = angles.yaw.to_radians();
    let forward = Vec3::new(-yaw_rad.sin(), 0.0, -yaw_rad.cos());
    let right = Vec3::new(yaw_rad.cos(), 0.0, -yaw_rad.sin());

    if down(Action::Forward) {
        transform.translation += forward * speed * dt;
    }
    if down(Action::Back) {
        transform.translation -= forward * speed * dt;
    }
    if down(Action::Right) {
        transform.translation += right * speed * dt;
    }
    if down(Action::Left) {
        transform.translation -= right * speed * dt;
    }
    if down(Action::Jump) {
        transform.translation.y += speed * dt;
    }
    if down(Action::Sneak) {
        transform.translation.y -= speed * dt;
    }
}

pub(crate) fn handle_mouse_input(
    buttons: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    shared: Res<Shared>,
    state: ResMut<crate::gui::GuiState>,
    intent: ResMut<crate::app::intent::Intent>,
) {
    // Mouse attack/use are the touch controls' job on mobile.
    if crate::gui::touch_active(&state.options) {
        return;
    }
    handle_mouse_input_desktop(buttons, keys, shared, state, intent);
}

fn handle_mouse_input_desktop(
    buttons: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    shared: Res<Shared>,
    mut state: ResMut<crate::gui::GuiState>,
    mut intent: ResMut<crate::app::intent::Intent>,
) {
    if state.screen.is_open() {
        shared.0.lock().unwrap().session.clear_clicks();
        return;
    }
    if std::mem::take(&mut state.suppress_click) {
        shared.0.lock().unwrap().session.clear_clicks();
        return;
    }
    let binds = &state.keybinds;
    intent.hold(
        binds.down(Action::Attack, &keys, &buttons),
        binds.down(Action::Use, &keys, &buttons),
    );
    intent.click(
        binds.just(Action::Attack, &keys, &buttons),
        binds.just(Action::Use, &keys, &buttons),
    );
    if binds.just(Action::PickItem, &keys, &buttons) {
        intent.pick(keys.pressed(KeyCode::ControlLeft) || keys.pressed(KeyCode::ControlRight));
    }
}

pub(crate) fn handle_hotbar_keys(
    keys: Res<ButtonInput<KeyCode>>,
    buttons: Res<ButtonInput<MouseButton>>,
    time: Res<Time>,
    shared: Res<Shared>,
    mut state: ResMut<crate::gui::GuiState>,
) {
    if state.screen.is_open() {
        return;
    }
    for (i, action) in crate::gui::keybinds::HOTBAR.into_iter().enumerate() {
        if state.keybinds.just(action, &keys, &buttons) {
            let mut s = shared.0.lock().unwrap();
            if s.session.gamemode == Gamemode::Spectator {
                let tab_list = s.session.hud.tab_list.clone();
                drop(s);
                if let Some(uuid) =
                    state
                        .spectator_menu
                        .on_hotbar_selected(i as u8, &tab_list, time.elapsed_secs())
                {
                    shared.0.lock().unwrap().session.spectator_teleport_target = Some(uuid);
                }
            } else {
                s.session.inventory.hotbar_target = Some(i as u8);
            }
            break;
        }
    }
}

pub(crate) fn handle_spectator_action_key(
    keys: Res<ButtonInput<KeyCode>>,
    buttons: Res<ButtonInput<MouseButton>>,
    time: Res<Time>,
    shared: Res<Shared>,
    mut state: ResMut<crate::gui::GuiState>,
) {
    if state.screen.is_open() {
        return;
    }
    if !state
        .keybinds
        .just(Action::SpectatorAction, &keys, &buttons)
    {
        return;
    }
    let s = shared.0.lock().unwrap();
    if s.session.gamemode != Gamemode::Spectator {
        return;
    }
    let tab_list = s.session.hud.tab_list.clone();
    drop(s);
    if let Some(uuid) = state
        .spectator_menu
        .on_action_key(&tab_list, time.elapsed_secs())
    {
        shared.0.lock().unwrap().session.spectator_teleport_target = Some(uuid);
    }
}

pub(crate) fn wheel_notches(
    wheel: &AccumulatedMouseScroll,
    options: &crate::gui::GuiOptions,
) -> Vec2 {
    const PIXELS_PER_NOTCH: f32 = 100.0;

    const LINES_PER_NOTCH: f32 = 1.0;

    let per = match wheel.unit {
        MouseScrollUnit::Line => LINES_PER_NOTCH,
        MouseScrollUnit::Pixel => PIXELS_PER_NOTCH,
    };
    options.scroll(wheel.delta / per)
}

pub(crate) fn accumulate_scroll(acc: &mut (f64, f64), dx: f64, dy: f64) -> (i32, i32) {
    if acc.0 != 0.0 && dx.signum() != acc.0.signum() {
        acc.0 = 0.0;
    }
    if acc.1 != 0.0 && dy.signum() != acc.1.signum() {
        acc.1 = 0.0;
    }
    acc.0 += dx;
    acc.1 += dy;
    let (wx, wy) = (acc.0.trunc() as i32, acc.1.trunc() as i32);
    if wx == 0 && wy == 0 {
        return (0, 0);
    }
    acc.0 -= wx as f64;
    acc.1 -= wy as f64;
    (wx, wy)
}

pub(crate) fn next_scroll_selection(wheel: f64, current: i32, limit: i32) -> i32 {
    let step = if wheel > 0.0 {
        1
    } else if wheel < 0.0 {
        -1
    } else {
        0
    };
    let mut selected = (current - step).max(-1);
    while selected < 0 {
        selected += limit;
    }
    while selected >= limit {
        selected -= limit;
    }
    selected
}

/// The zoom key: held, the view narrows to a share of the FOV, and the
/// wheel narrows or widens it further instead of turning the hotbar.
#[derive(Resource)]
pub(crate) struct ZoomState {
    pub held: bool,
    /// How many times narrower than the FOV the zoomed view is.
    pub divisor: f32,
    /// The view's FOV this frame over the unzoomed one, which slows the
    /// mouse to match.
    pub factor: f32,
    /// The furthest the wheel zooms in.
    pub max: f32,
}

impl Default for ZoomState {
    fn default() -> Self {
        ZoomState {
            held: false,
            divisor: ZOOM_DEFAULT,
            factor: 1.0,
            max: ZOOM_MAX,
        }
    }
}

const ZOOM_DEFAULT: f32 = 4.0;
const ZOOM_MIN: f32 = 1.5;
const ZOOM_MAX: f32 = 50.0;
/// Each wheel notch zooms this much further.
const ZOOM_STEP: f32 = 1.2;

impl ZoomState {
    /// One wheel movement while zoomed: up zooms in, down zooms out.
    pub(crate) fn scroll(&mut self, notches: f32) {
        self.divisor =
            (self.divisor * ZOOM_STEP.powf(notches)).clamp(ZOOM_MIN, self.max.max(ZOOM_MIN));
    }
}

pub(crate) fn handle_zoom(
    keys: Res<ButtonInput<KeyCode>>,
    buttons: Res<ButtonInput<MouseButton>>,
    wheel: Res<AccumulatedMouseScroll>,
    mut state: ResMut<crate::gui::GuiState>,
    mut zoom: ResMut<ZoomState>,
) {
    let held = !state.screen.is_open()
        && state.keybinds.capturing.is_none()
        && state.keybinds.down(Action::Zoom, &keys, &buttons);
    let settings = state.options.zoom;
    zoom.max = settings.max_zoom();
    if held && !zoom.held {
        // Each press starts from the default zoom.
        zoom.divisor = settings.default_zoom();
    }
    zoom.held = held;
    if state.zooming != held {
        state.zooming = held;
    }
    if held {
        let notches = wheel_notches(&wheel, &state.options).y;
        if notches != 0.0 {
            zoom.scroll(notches);
        }
    }
}

pub(crate) fn handle_hotbar_scroll(
    wheel: Res<AccumulatedMouseScroll>,
    shared: Res<Shared>,
    state: Res<crate::gui::GuiState>,
    zoom: Res<ZoomState>,
    mut acc: Local<(f64, f64)>,
) {
    if state.screen.is_open() || zoom.held {
        return;
    }
    let notches = wheel_notches(&wheel, &state.options);
    let (dx, dy) = (notches.x as f64, notches.y as f64);
    if dx == 0.0 && dy == 0.0 {
        return;
    }
    let mut s = shared.0.lock().unwrap();
    if s.session.gamemode == Gamemode::Spectator {
        return;
    }
    let (wx, wy) = accumulate_scroll(&mut acc, dx, dy);
    if wx == 0 && wy == 0 {
        return;
    }
    let notches = if wy == 0 { -wx } else { wy };

    let current = s
        .session
        .inventory
        .hotbar_target
        .unwrap_or(s.session.inventory.hotbar_selected) as i32;
    let next = next_scroll_selection(notches as f64, current, HOTBAR_SLOTS);
    if next != current {
        s.session.inventory.hotbar_target = Some(next as u8);
    }
}

pub(crate) const HOTBAR_SLOTS: i32 = 9;

pub(crate) fn handle_spectator_fly_speed_scroll(
    wheel: Res<AccumulatedMouseScroll>,
    time: Res<Time>,
    shared: Res<Shared>,
    mut state: ResMut<crate::gui::GuiState>,
    zoom: Res<ZoomState>,
    mut acc: Local<(f64, f64)>,
) {
    if state.screen.is_open() || zoom.held {
        return;
    }
    let dy = wheel_notches(&wheel, &state.options).y;
    if dy == 0.0 {
        return;
    }
    let mut s = shared.0.lock().unwrap();
    if s.session.gamemode != Gamemode::Spectator {
        return;
    }
    if !state.spectator_menu.is_open() {
        s.session.fly_speed_scroll += dy * 0.005;
        return;
    }
    let tab_list = s.session.hud.tab_list.clone();
    drop(s);
    let (_, notches) = accumulate_scroll(&mut acc, 0.0, dy as f64);
    if notches != 0 {
        state
            .spectator_menu
            .on_scroll(notches, &tab_list, time.elapsed_secs());
    }
}

/// Keys mod plugins bind (`Plugin::key`), pressed in the world or in a
/// modded menu (Java's `consumeClick` loop, a screen's `keyPressed`).
fn mod_keys(
    keys: &ButtonInput<KeyCode>,
    buttons: &ButtonInput<MouseButton>,
    shared: &Shared,
    state: &mut crate::gui::GuiState,
) {
    use crate::gui::Screen;
    state.keybinds.sync();
    let pressed = state.keybinds.mod_just(keys, buttons);
    if pressed.is_empty() || state.anvil_typing() {
        return;
    }
    // In the world, or a menu screen (Java's `AbstractContainerScreen`):
    // with the slot under the mouse.
    let mut view = torch_mod_api::KeyView {
        shift: keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]),
        ctrl: keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]),
        alt: keys.any_pressed([KeyCode::AltLeft, KeyCode::AltRight]),
        ..Default::default()
    };
    if state.screen != Screen::None {
        let s = shared.0.lock().unwrap();
        let kind = s.session.container.container_kind;
        view.screen = Some(match state.screen {
            Screen::Inventory => "minecraft:inventory".to_owned(),
            Screen::Container(_) => menu_type(kind),
            _ => return,
        });
        let slots = &s.session.inventory.menu_slots;
        if let Some(i) = state.slots.hovered.filter(|&i| i < slots.len()) {
            let stack = &slots[i];
            let player =
                (state.screen != Screen::Inventory).then(|| s.session.container.player_start);
            view.slot = Some(torch_mod_api::SlotView {
                index: i as u32,
                item: (stack.count > 0).then(|| {
                    crate::modapi::screens::menu_item(i).unwrap_or_else(|| {
                        torch_mod_api::ItemView {
                            item: if stack.item.contains(':') {
                                stack.item.to_owned()
                            } else {
                                format!("minecraft:{}", stack.item)
                            },
                            count: u32::from(stack.count),
                            ..Default::default()
                        }
                    })
                }),
                inventory_slot: inventory_slot(slots.len(), player, i),
            });
        }
    }
    for name in pressed {
        crate::modapi::key(&torch_mod_api::KeyView {
            name: name.to_owned(),
            ..view.clone()
        });
    }
}

/// The open menu's type id, as plugins see it.
fn menu_type(kind: crate::session::ContainerKind) -> String {
    use crate::session::ContainerKind as K;
    match kind {
        K::Modded(id) => crate::protocol::modded_menu(id)
            .unwrap_or("minecraft:unknown")
            .to_owned(),
        K::Chest(rows) => format!("minecraft:generic_9x{rows}"),
        K::Horse(_) => "minecraft:horse".to_owned(),
        // The rest by name: `BrewingStand` as `minecraft:brewing_stand`.
        other => {
            let debug = format!("{other:?}");
            let name = debug.split('(').next().unwrap_or_default();
            let mut out = String::from("minecraft:");
            for (n, c) in name.chars().enumerate() {
                if c.is_uppercase() && n > 0 {
                    out.push('_');
                }
                out.push(c.to_ascii_lowercase());
            }
            out
        }
    }
}

#[cfg(test)]
mod plugin_key_tests {
    use super::{inventory_slot, menu_type};
    use crate::session::ContainerKind;

    #[test]
    fn a_hovered_slot_maps_to_the_player_s_inventory_index() {
        // The inventory screen: head, main, hotbar, offhand.
        assert_eq!(inventory_slot(46, None, 5), Some(39));
        assert_eq!(inventory_slot(46, None, 9), Some(9));
        assert_eq!(inventory_slot(46, None, 37), Some(1));
        assert_eq!(inventory_slot(46, None, 45), Some(40));
        assert_eq!(inventory_slot(46, None, 2), None);
        // A backpack: 27 storage, the player's 36 from 27, an upgrade.
        assert_eq!(inventory_slot(64, Some(Some(27)), 26), None);
        assert_eq!(inventory_slot(64, Some(Some(27)), 27), Some(9));
        assert_eq!(inventory_slot(64, Some(Some(27)), 54), Some(0));
        assert_eq!(inventory_slot(64, Some(Some(27)), 63), None);
        // A chest: the last 36.
        assert_eq!(inventory_slot(63, Some(None), 62), Some(8));
    }

    #[test]
    fn vanilla_menus_have_their_type_names() {
        assert_eq!(menu_type(ContainerKind::Chest(3)), "minecraft:generic_9x3");
        assert_eq!(
            menu_type(ContainerKind::BrewingStand),
            "minecraft:brewing_stand"
        );
    }
}

/// A menu slot's index in the player's own inventory (Java's
/// `Slot.getSlotIndex`), when it is one of the player's. `player` is `None`
/// for the inventory screen's own menu, else the open menu's first player
/// slot when known (the last 36 otherwise).
fn inventory_slot(len: usize, player: Option<Option<usize>>, i: usize) -> Option<u32> {
    let index = match player {
        // The inventory menu: armor head first, main, hotbar, offhand.
        None => match i {
            5..=8 => 44 - i,
            9..=35 => i,
            36..=44 => i - 36,
            45 => 40,
            _ => return None,
        },
        Some(start) => {
            let start = start.unwrap_or(len.saturating_sub(36));
            match i.checked_sub(start)? {
                rel @ 0..=26 => 9 + rel,
                rel @ 27..=35 => rel - 27,
                _ => return None,
            }
        }
    };
    Some(index as u32)
}

/// The frame's keys, told to a plugin's raw input screen
/// (`Screen::raw_input`) as they came: whether it asked to close, and
/// whether it consumed Escape.
fn raw_keys(window: i32, keys: &ButtonInput<KeyCode>, events: &[KeyboardInput]) -> (bool, bool) {
    use torch_mod_api::ScreenInput;
    let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    let ctrl = keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]);
    let alt = keys.any_pressed([KeyCode::AltLeft, KeyCode::AltRight]);
    let (mut close, mut escape_consumed) = (false, false);
    for ev in events {
        let down = ev.state.is_pressed();
        if down && ev.key_code == KeyCode::KeyV && ctrl && !shift && !alt {
            let text = crate::gui::render::clipboard_get();
            close |= crate::modapi::screens::input(window, ScreenInput::Paste { text }).close;
            continue;
        }
        let bound = crate::gui::keybinds::Bound::Key(ev.key_code);
        let key = bound.serialized_name();
        if key != "key.keyboard.unknown" {
            let answer = crate::modapi::screens::input(
                window,
                ScreenInput::RawKey {
                    key: key.to_owned(),
                    down,
                    repeat: ev.repeat,
                    shift,
                    ctrl,
                    alt,
                },
            );
            close |= answer.close;
            escape_consumed |= ev.key_code == KeyCode::Escape && answer.consumed;
        }
        // Ctrl alone types nothing; with Alt it is AltGr.
        if down && (!ctrl || alt) {
            let text: String = match &ev.logical_key {
                Key::Character(s) => s.chars().filter(|c| !c.is_control()).collect(),
                Key::Space => " ".to_owned(),
                _ => String::new(),
            };
            if !text.is_empty() {
                close |= crate::modapi::screens::input(window, ScreenInput::Char { text }).close;
            }
        }
    }
    (close, escape_consumed)
}

pub(crate) fn toggle_screen(
    keys: Res<ButtonInput<KeyCode>>,
    mut key_events: MessageReader<KeyboardInput>,
    buttons: Res<ButtonInput<MouseButton>>,
    shared: Res<Shared>,
    mut state: ResMut<crate::gui::GuiState>,
    mut windows: Query<(&mut Window, &mut CursorOptions), With<PrimaryWindow>>,
) {
    use crate::gui::Screen;

    // Read first: a frame that returns early leaves none for the next.
    let key_events: Vec<KeyboardInput> = key_events.read().cloned().collect();
    if crate::gui::keyboard_elsewhere() {
        return;
    }

    // Tune Settings ends only by Apply or Cancel.
    if state.tune.active() {
        return;
    }

    let guard = std::mem::take(&mut state.keybinds.escape_guard);
    if state.keybinds.capturing.is_some() || (guard && keys.just_pressed(KeyCode::Escape)) {
        return;
    }
    mod_keys(&keys, &buttons, &shared, &mut state);

    #[cfg(feature = "click_gui")]
    {
        let click_gui = state.keybinds.just(Action::ClickGui, &keys, &buttons);
        if state.screen == Screen::ClickGui {
            let escape = keys.just_pressed(KeyCode::Escape) && !state.clickgui.escape();
            if click_gui || escape {
                let back = state.clickgui_parent;
                enter_screen(back, &mut state, &shared, &mut windows);
            }
            return;
        }
        if click_gui && (state.screen == Screen::None || state.screen.is_menu()) {
            state.clickgui_parent = state.screen;
            enter_screen(Screen::ClickGui, &mut state, &shared, &mut windows);
            return;
        }
    }

    #[cfg(feature = "hud_editor")]
    {
        let hud_key = state.keybinds.just(Action::HudEditor, &keys, &buttons);
        if state.screen == Screen::HudEditor {
            let escape = keys.just_pressed(KeyCode::Escape) && !state.hud_state.escape();
            if hud_key || escape {
                let back = state.hud_state.parent;
                enter_screen(back, &mut state, &shared, &mut windows);
            }
            return;
        }
        if hud_key && (state.screen == Screen::None || state.screen.is_menu()) {
            state.hud_state.parent = state.screen;
            state.hud_state.over_menu = state.screen.is_menu();
            enter_screen(Screen::HudEditor, &mut state, &shared, &mut windows);
            return;
        }
    }

    let creative_search_focused =
        state.screen == Screen::Creative && state.creative.search_focused();
    let toggle_key = state.keybinds.just(Action::Inventory, &keys, &buttons)
        && !state.screen.chat_open()
        && state.screen != Screen::SignEdit
        && state.screen != Screen::CommandBlock
        && !matches!(
            state.screen,
            Screen::BookView | Screen::BookEdit | Screen::BookSign
        )
        && !state.screen.is_local_overlay()
        && !creative_search_focused
        && !state.anvil_typing();
    let close_key = keys.just_pressed(KeyCode::Escape);
    // The recipe viewer takes Escape first: out of its search, or back out of
    // its recipe window, leaving the screen open.
    if close_key
        && crate::gui::recipe_viewer::beside(&state).is_some()
        && state.recipe_viewer.take_escape()
    {
        return;
    }

    // A plugin's screen hears keys first (Java's `keyPressed`): one it
    // consumes isn't the client's; a close it asks for is Escape's.
    let (mut close_key, mut toggle_key) = (close_key, toggle_key);
    if state.raw_keys() {
        let window = shared.0.lock().unwrap().session.container.container_id;
        let (close, escape_consumed) = raw_keys(window, &keys, &key_events);
        close_key = close || (close_key && !escape_consumed);
    } else if let Screen::Container(crate::session::ContainerKind::Modded(_)) = state.screen
        && !state.container.plugin.typing()
    {
        let window = shared.0.lock().unwrap().session.container.container_id;
        if crate::modapi::screens::is_open(window) {
            let shift = keys.pressed(KeyCode::ShiftLeft) || keys.pressed(KeyCode::ShiftRight);
            let ctrl = keys.pressed(KeyCode::ControlLeft) || keys.pressed(KeyCode::ControlRight);
            let inventory = state.keybinds.bound(Action::Inventory);
            for code in keys.get_just_pressed() {
                let bound = crate::gui::keybinds::Bound::Key(*code);
                let name = bound.serialized_name();
                if name == "key.keyboard.unknown" {
                    continue;
                }
                let answer = crate::modapi::screens::input(
                    window,
                    torch_mod_api::ScreenInput::Key {
                        key: name.to_owned(),
                        shift,
                        ctrl,
                    },
                );
                if answer.consumed {
                    close_key &= *code != KeyCode::Escape;
                    toggle_key &= bound != inventory;
                }
                close_key |= answer.close;
            }
        }
    }
    // Only while its screen is still up: a stale one would open the pause
    // menu.
    let plugin_close = std::mem::take(&mut state.container.plugin.close);
    close_key |= plugin_close
        && matches!(
            state.screen,
            Screen::Container(crate::session::ContainerKind::Modded(_))
        );

    let pause_key = false;
    let submit_key = state.screen.chat_open()
        && (keys.just_pressed(KeyCode::Enter) || keys.just_pressed(KeyCode::NumpadEnter));

    if state.screen.is_menu() {
        return;
    }

    let next = if state.screen == Screen::Pause || state.screen.is_options() {
        if close_key || (pause_key && state.screen == Screen::Pause) {
            #[cfg(feature = "shader_support")]
            let stepped_within =
                state.screen == Screen::ShaderOptions && state.shaderpacks.pop_screen();
            #[cfg(not(feature = "shader_support"))]
            let stepped_within = false;

            if stepped_within {
                None
            } else {
                Some(match state.screen {
                    Screen::Options => state.options_parent,
                    s => s.settings_parent().unwrap_or(Screen::None),
                })
            }
        } else {
            None
        }
    } else if state.screen == Screen::Chat {
        if (close_key || submit_key) && state.chat.dismiss_link_prompt() {
            None
        } else if close_key && state.chat.hide_suggestions() {
            None
        } else if close_key || submit_key {
            if submit_key && let Some(line) = state.chat.submit() {
                let mut locked = shared.0.lock().unwrap();
                locked.session.chat.outgoing_chat.push(line);
            }
            if submit_key && crate::gui::chat::texting() {
                None
            } else {
                state.chat.close();
                Some(Screen::None)
            }
        } else {
            None
        }
    } else if state.screen == Screen::CommandBlock {
        if close_key && state.command_block.hide_suggestions() {
            None
        } else if close_key {
            Some(Screen::None)
        } else {
            None
        }
    } else if state.screen == Screen::Dialog {
        if close_key {
            let out = state.dialog.on_escape(&shared.0);
            if let Some(command) = out.chat {
                state.chat.open(&command);
                Some(Screen::Chat)
            } else {
                out.nav
            }
        } else {
            None
        }
    } else if state.screen == Screen::Sleep {
        // `InBedChatScreen`: Enter sends and stays in bed; Escape, once the
        // link prompt and suggestions are out of the way, gets up.
        if (close_key || submit_key) && state.chat.dismiss_link_prompt() {
        } else if close_key && state.chat.hide_suggestions() {
        } else if submit_key {
            if let Some(line) = state.chat.submit() {
                shared
                    .0
                    .lock()
                    .unwrap()
                    .session
                    .chat
                    .outgoing_chat
                    .push(line);
            }
        } else if close_key {
            crate::client::bus::request(crate::client::bus::ClientRequest::LeaveBed);
        }
        None
    } else if state.screen == Screen::Death {
        None
    } else if state.screen == Screen::Advancements {
        if close_key {
            Some(state.advancements.parent)
        } else if state.keybinds.just(Action::Advancements, &keys, &buttons) {
            Some(Screen::None)
        } else {
            None
        }
    } else if state.screen.is_open() {
        if toggle_key || close_key {
            Some(Screen::None)
        } else {
            None
        }
    } else if toggle_key {
        let creative = shared.0.lock().unwrap().session.gamemode == Gamemode::Creative;
        if creative {
            state.creative.open();
        }
        Some(if creative {
            Screen::Creative
        } else {
            Screen::Inventory
        })
    } else if state.keybinds.just(Action::Advancements, &keys, &buttons) {
        state.advancements.parent = Screen::None;
        Some(Screen::Advancements)
    } else if state
        .keybinds
        .just(Action::SocialInteractions, &keys, &buttons)
    {
        Some(Screen::SocialInteractions)
    } else if state.keybinds.just(Action::Chat, &keys, &buttons) {
        state.chat.open("");
        Some(Screen::Chat)
    } else if state.keybinds.just(Action::Command, &keys, &buttons) {
        state.chat.open("/");
        Some(Screen::Chat)
    } else if close_key || pause_key {
        Some(Screen::Pause)
    } else {
        None
    };

    let Some(next) = next else { return };
    if next == Screen::None
        && !matches!(state.screen, Screen::Chat | Screen::Pause)
        && !state.screen.is_options()
        && !state.screen.is_local_overlay()
    {
        shared
            .0
            .lock()
            .unwrap()
            .session
            .inventory
            .inv_actions
            .push(InvAction::Close);
    }
    enter_screen(next, &mut state, &shared, &mut windows);
}

fn debug_combo(
    action: Action,
    keys: &ButtonInput<KeyCode>,
    buttons: &ButtonInput<MouseButton>,
    state: &crate::gui::GuiState,
) -> bool {
    !state.screen.is_open()
        && state.keybinds.down(Action::DebugModifier, keys, buttons)
        && state.keybinds.just(action, keys, buttons)
}

pub(crate) fn toggle_advanced_tooltips(
    keys: Res<ButtonInput<KeyCode>>,
    buttons: Res<ButtonInput<MouseButton>>,
    mut state: ResMut<crate::gui::GuiState>,
    shared: Res<Shared>,
) {
    if debug_combo(Action::AdvancedTooltips, &keys, &buttons, &state) {
        state.advanced_tooltips = !state.advanced_tooltips;
        shared.0.lock().unwrap().session.advanced_tooltips = state.advanced_tooltips;
    }
}

pub(crate) fn toggle_hitboxes(
    keys: Res<ButtonInput<KeyCode>>,
    buttons: Res<ButtonInput<MouseButton>>,
    mut state: ResMut<crate::gui::GuiState>,
) {
    if debug_combo(Action::Hitboxes, &keys, &buttons, &state) {
        state.hitboxes = !state.hitboxes;
    }
}

/// F3+F4 opens the switcher; F4 steps it while F3 is held; letting go of
/// F3 switches (`GameModeSwitcherScreen.keyReleased`).
pub(crate) fn game_mode_switcher(
    keys: Res<ButtonInput<KeyCode>>,
    buttons: Res<ButtonInput<MouseButton>>,
    mut state: ResMut<crate::gui::GuiState>,
    shared: Res<Shared>,
) {
    use crate::gui::Screen;
    let (current, op_level) = {
        let s = shared.0.lock().unwrap();
        (s.session.gamemode, s.session.op_level)
    };
    state.switcher.note_mode(current);
    if state.screen == Screen::GameModeSwitcher {
        if state
            .keybinds
            .just(Action::GameModeSwitcher, &keys, &buttons)
        {
            state.switcher.next();
        }
        if !state.keybinds.down(Action::DebugModifier, &keys, &buttons) {
            let mut s = shared.0.lock().unwrap();
            if let Some(command) = state.switcher.command(current) {
                if op_level >= 2 {
                    s.session.chat.outgoing_chat.push(format!("/{command}"));
                } else {
                    s.session
                        .chat
                        .chat_incoming
                        .push(crate::session::ChatEntry {
                            spans: vec![crate::text::Span {
                                text: "Unable to switch game mode; no permission".into(),
                                style: crate::text::Style::colored(0xFF5555),
                            }],
                            events: None,
                            tag: crate::session::ChatTag::System,
                            original: None,
                        });
                }
            }
            drop(s);
            state.nav = Some(Screen::None);
        }
        return;
    }
    if debug_combo(Action::GameModeSwitcher, &keys, &buttons, &state) {
        state.switcher.open(current);
        state.nav = Some(Screen::GameModeSwitcher);
    }
}

pub(crate) fn toggle_chunk_borders(
    keys: Res<ButtonInput<KeyCode>>,
    buttons: Res<ButtonInput<MouseButton>>,
    mut state: ResMut<crate::gui::GuiState>,
) {
    if debug_combo(Action::ChunkBorders, &keys, &buttons, &state) {
        state.chunk_borders = !state.chunk_borders;
    }
}

pub(crate) fn reload_all_chunks(
    keys: Res<ButtonInput<KeyCode>>,
    buttons: Res<ButtonInput<MouseButton>>,
    state: Res<crate::gui::GuiState>,
    shared: Res<Shared>,
) {
    if debug_combo(Action::ReloadChunks, &keys, &buttons, &state) {
        crate::client::bus::request(crate::client::bus::ClientRequest::ReloadChunks);
        let _ = &shared;
    }
}

pub(crate) fn handle_keybinds(
    keys: Res<ButtonInput<KeyCode>>,
    buttons: Res<ButtonInput<MouseButton>>,
    mut state: ResMut<crate::gui::GuiState>,
    shared: Res<Shared>,
    mut key_events: MessageReader<bevy::input::keyboard::KeyboardInput>,
) {
    // The OS's key repeats, which vanilla counts as clicks (GLFW `REPEAT`):
    // holding drop drops on after the repeat delay.
    let drop_repeat = match state.keybinds.bound(Action::Drop) {
        crate::gui::keybinds::Bound::Key(code) => key_events.read().any(|e| {
            e.key_code == code && e.repeat && e.state == bevy::input::ButtonState::Pressed
        }),
        _ => {
            key_events.clear();
            false
        }
    };
    let held = state.keybinds.down(Action::PlayerList, &keys, &buttons) && !state.screen.is_open();
    if state.tab_list_held != held {
        state.tab_list_held = held;
    }

    #[cfg(voice)]
    {
        // Push-to-talk and whisper are held; a screen open lets them go,
        // as the mod's key handling does.
        let in_game = !state.screen.is_open();
        crate::voice::set_push_to_talk(
            in_game
                && state
                    .keybinds
                    .down(Action::VoicePushToTalk, &keys, &buttons),
        );
        crate::voice::set_whisper(
            in_game && state.keybinds.down(Action::VoiceWhisper, &keys, &buttons),
        );
        if in_game && state.keybinds.just(Action::VoiceMute, &keys, &buttons) {
            state.options.voice.muted = !state.options.voice.muted;
            state.options.voice.apply();
            crate::gui::save_options(&state.options);
        }
        if in_game && state.keybinds.just(Action::VoiceDisable, &keys, &buttons) {
            state.options.voice.disabled = !state.options.voice.disabled;
            state.options.voice.apply();
            crate::gui::save_options(&state.options);
        }
    }

    if state.screen.is_open() {
        return;
    }

    if state.keybinds.just(Action::ToggleGui, &keys, &buttons) {
        state.hide_gui = !state.hide_gui;
    }

    if state.keybinds.just(Action::SwapOffhand, &keys, &buttons) {
        shared.0.lock().unwrap().session.inventory.swap_hands = true;
    }

    if state.keybinds.just(Action::Drop, &keys, &buttons) || drop_repeat {
        let ctrl = keys.pressed(KeyCode::ControlLeft) || keys.pressed(KeyCode::ControlRight);
        shared.0.lock().unwrap().session.inventory.pending_drop = Some(if ctrl {
            DropRequest::HeldStack
        } else {
            DropRequest::HeldItem
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{BoatTurn, ZoomState, look_at_angles};

    #[test]
    fn a_look_at_faces_the_point_as_vanilla() {
        // North (-z): yaw 180 (or -180); east (+x): -90; straight up: pitch -90.
        let (yaw, pitch) = look_at_angles([0.0; 3], [0.0, 0.0, -5.0]);
        assert!((yaw.rem_euclid(360.0) - 180.0).abs() < 1e-3 && pitch.abs() < 1e-3);
        let (yaw, _) = look_at_angles([0.0; 3], [5.0, 0.0, 0.0]);
        assert!((yaw + 90.0).abs() < 1e-3);
        let (_, pitch) = look_at_angles([0.0; 3], [0.0, 5.0, 0.0]);
        assert!((pitch + 90.0).abs() < 1e-3);
    }

    #[test]
    fn the_wheel_zooms_within_limits() {
        let mut zoom = ZoomState::default();
        zoom.scroll(1.0);
        assert!((zoom.divisor - 4.8).abs() < 1e-4);
        zoom.scroll(-2.0);
        assert!(zoom.divisor < 4.0);
        zoom.scroll(100.0);
        assert_eq!(zoom.divisor, 50.0);
        zoom.scroll(-100.0);
        assert_eq!(zoom.divisor, 1.5);
    }

    #[test]
    fn a_boat_turn_plays_out_over_a_tick() {
        let mut t = BoatTurn::default();
        assert!((t.step(4.0, 0.0125) - 1.0).abs() < 1e-4);
        assert!((t.step(0.0, 0.025) - 2.0).abs() < 1e-4);
        assert!((t.step(0.0, 0.05) - 1.0).abs() < 1e-4);
        assert_eq!(t.step(0.0, 0.05), 0.0);
        // Turns arriving faster than frames drain: never more than a tick behind.
        t.step(4.0, 0.0);
        t.step(4.0, 0.0);
        assert!((t.step(0.0, 0.05) - 8.0).abs() < 1e-4);
    }

    use super::{HOTBAR_SLOTS, accumulate_scroll, next_scroll_selection};

    #[test]
    fn a_toggle_latches_on_tap_and_drops_with_its_option() {
        let mut t = super::Toggled::default();
        t.update(true, true, false, true);
        assert!(t.crouch && !t.sprint);
        t.update(true, false, false, false);
        assert!(t.crouch);
        t.update(true, true, false, false);
        assert!(!t.crouch);
        t.update(true, true, false, false);
        t.update(false, false, false, false);
        assert!(!t.crouch);
    }

    #[test]
    fn default_sensitivity_is_vanillas_look_scale() {
        let mut o = crate::gui::GuiOptions::default();
        o.mouse_sensitivity = crate::gui::MOUSE_SENSITIVITY_DEFAULT;
        o.invert_x = false;
        o.invert_y = true;
        let k = o.look_scale();
        assert!((k.x - super::LOOK_SCALE).abs() < 1e-6);
        assert!((k.y + super::LOOK_SCALE).abs() < 1e-6);
        o.discrete_scrolling = true;
        assert_eq!(
            o.scroll(bevy::math::Vec2::new(0.0, -2.5)),
            bevy::math::Vec2::new(0.0, -1.0)
        );
    }

    #[test]
    fn scroll_direction_matches_vanilla() {
        assert_eq!(next_scroll_selection(1.0, 4, HOTBAR_SLOTS), 3);
        assert_eq!(next_scroll_selection(-1.0, 4, HOTBAR_SLOTS), 5);
        assert_eq!(next_scroll_selection(0.0, 4, HOTBAR_SLOTS), 4);
    }

    #[test]
    fn scroll_wraps_at_both_ends() {
        assert_eq!(next_scroll_selection(1.0, 0, HOTBAR_SLOTS), 8);
        assert_eq!(next_scroll_selection(-1.0, 8, HOTBAR_SLOTS), 0);
    }

    #[test]
    fn multi_notch_scroll_moves_one_slot() {
        assert_eq!(next_scroll_selection(3.0, 4, HOTBAR_SLOTS), 3);
        assert_eq!(next_scroll_selection(-7.0, 4, HOTBAR_SLOTS), 5);
        assert_eq!(next_scroll_selection(9.0, 0, HOTBAR_SLOTS), 8);
    }

    #[test]
    fn scroll_accumulator_banks_fractions() {
        let mut acc = (0.0, 0.0);
        assert_eq!(accumulate_scroll(&mut acc, 0.0, 0.4), (0, 0));
        assert_eq!(accumulate_scroll(&mut acc, 0.0, 0.4), (0, 0));
        assert_eq!(accumulate_scroll(&mut acc, 0.0, 0.4), (0, 1));
        assert_eq!(accumulate_scroll(&mut acc, 0.0, 0.9), (0, 1));
    }

    #[test]
    fn scroll_accumulator_resets_on_reversal() {
        let mut acc = (0.0, 0.0);
        assert_eq!(accumulate_scroll(&mut acc, 0.0, 0.9), (0, 0));
        assert_eq!(accumulate_scroll(&mut acc, 0.0, -0.9), (0, 0));
        assert_eq!(accumulate_scroll(&mut acc, 0.0, -0.2), (0, -1));
    }

    #[test]
    fn scroll_accumulator_passes_whole_notches() {
        let mut acc = (0.0, 0.0);
        assert_eq!(accumulate_scroll(&mut acc, 0.0, 1.0), (0, 1));
        assert_eq!(accumulate_scroll(&mut acc, 0.0, -1.0), (0, -1));
        assert_eq!(accumulate_scroll(&mut acc, 0.0, 2.0), (0, 2));
        assert_eq!(acc.1, 0.0);
    }

    #[test]
    fn repeated_notches_walk_the_hotbar() {
        let mut slot = 1;
        for _ in 0..3 {
            slot = next_scroll_selection(1.0, slot, HOTBAR_SLOTS);
        }
        assert_eq!(slot, 7);
        for _ in 0..3 {
            slot = next_scroll_selection(-1.0, slot, HOTBAR_SLOTS);
        }
        assert_eq!(slot, 1);
    }
}
