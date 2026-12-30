use azalea::prelude::*;
use azalea::{SprintDirection, WalkDirection};
use azalea_core::{direction::Direction, position::BlockPos as AzBlockPos};
use azalea_inventory::ItemStack;
use azalea_protocol::packets::game::{
    s_chat_command::ServerboundChatCommand,
    s_client_command::{Action as ClientCommand, ServerboundClientCommand},
    s_command_suggestion::ServerboundCommandSuggestion,
    s_edit_book::ServerboundEditBook,
    s_player_action::{Action, ServerboundPlayerAction},
    s_player_command::{Action as PlayerCommand, ServerboundPlayerCommand},
    s_seen_advancements::{Action as SeenAction, ServerboundSeenAdvancements},
    s_set_command_block::ServerboundSetCommandBlock,
    s_sign_update::ServerboundSignUpdate,
    s_teleport_to_entity::ServerboundTeleportToEntity,
};
use std::collections::HashSet;
use std::sync::Arc;

use crate::blockentities;
use crate::client::tracking::{
    GAME_TIME, LOCAL_ANIM_ID, anim_states, equipment, head_yaws, set_current_world,
};
use crate::client::{chat_sign, chat_text, viewwindow, worldsync};
use crate::play::entity_feed::{bed_orientation_at, collect_entities};
use crate::play::interaction;
use crate::play::inventory_bridge::{
    apply_inv_actions, container_kind, potion_contents, slot_stack,
};
use crate::scene::{AnimInput, HumanoidAnim};
use crate::session::{
    ContainerKind, DropRequest, Gamemode, InvAction, OtherPlayerInfo, SharedMutex, SlotStack,
};

struct TickSnapshot {
    pos: azalea::Vec3,
    other_positions: Vec<OtherPlayerInfo>,
    local_anim: HumanoidAnim,
    #[cfg(feature = "skins")]
    local_skin: crate::client::skins::SkinState,
    entity_anims: std::sync::Arc<Vec<crate::entities::feed::EntityAnim>>,
    menu_slots: Arc<[SlotStack]>,
    hotbar: Arc<[SlotStack]>,
    armor: crate::scene::Armor,
    carried: SlotStack,
    container_id: i32,
    container_kind: ContainerKind,
    container_title: std::sync::Arc<[crate::text::Span]>,
    hotbar_sel: u8,
    health: f32,
    dead: bool,
    death_score: i32,
    food: u32,
    saturation: f32,
    air_supply: i32,
    health_display: crate::session::HealthDisplay,
    jumpable_mount: bool,
    active_effects: Vec<crate::play::mob_effects::MobEffectInstance>,
    gamemode: Gamemode,
    crouching: bool,
    crawling: bool,
    fall_flying: bool,
    swimming: bool,
    sleeping: bool,
    bed_orientation: Option<crate::direction::Direction>,
    attack_strength: f32,
    attack_delay: f32,
    fov_modifier: f32,
    xp_progress: f32,
    xp_level: u32,
}

fn read_tick_snapshot(bot: &Client, shared: &Arc<SharedMutex>) -> Option<TickSnapshot> {
    if let Ok(world) = bot.world() {
        set_current_world(&world);
    }

    let pos = bot.position().ok()?;
    let local_sleeping_pos = bot
        .component::<azalea::entity::metadata::SleepingPos>()
        .ok()
        .and_then(|c| c.0);
    let pos = match local_sleeping_pos {
        Some(bed) => azalea::Vec3 {
            x: bed.x as f64 + 0.5,
            y: bed.y as f64 + 0.6875,
            z: bed.z as f64 + 0.5,
        },
        None => pos,
    };
    if let Ok(partial) = bot.partial_world() {
        viewwindow::keep_view_center_on_the_player(&partial, pos);
    }

    let (other_positions, seen_players) = collect_other_players(bot);

    let (local_anim, reads) = tick_local_anim(bot, shared, pos);
    #[cfg(feature = "skins")]
    let local_skin = local_skin(bot, reads.skin_parts);
    let entity_anims = collect_entities(bot, &seen_players);

    GAME_TIME.fetch_add(1, std::sync::atomic::Ordering::Relaxed);

    crate::client::cooldowns::tick();

    let world = bot.world().ok();

    #[cfg(voice)]
    {
        use azalea::entity::{EntityUuid, Pose, Position};
        let eye = |pose: Option<Pose>| crate::app::systems::pose_eye_height(pose) as f64;
        let mut eyes = std::collections::HashMap::new();
        for player in bot.nearby_players().unwrap_or_default() {
            let (Some(id), Some(at)) = (
                player.get_component::<EntityUuid>(),
                player.get_component::<Position>(),
            ) else {
                continue;
            };
            let y = at.y + eye(player.get_component::<Pose>().map(|p| *p));
            eyes.insert(**id, [at.x as f32, y as f32, at.z as f32]);
        }
        let me = bot.component::<EntityUuid>().ok().map(|id| **id);
        let own = eye(bot.component::<Pose>().ok().map(|p| *p));
        crate::voice::tick(me, [pos.x as f32, (pos.y + own) as f32, pos.z as f32], eyes);
    }

    crate::play::screen_warp::tick(bot);
    crate::play::event_particles::tick(shared);

    #[cfg(audio)]
    world_sounds(bot, pos, &entity_anims);

    #[cfg(audio)]
    {
        let ecs = bot.ecs.read();
        let index = ecs.get::<azalea::entity::indexing::EntityIdIndex>(bot.entity);
        crate::audio::tick_entities(|id| {
            let entity =
                index?.get_by_minecraft_entity(azalea_core::entity_id::MinecraftEntityId(id))?;
            let at = ecs.get::<azalea::entity::Position>(entity)?;
            let orb = ecs
                .get::<azalea::entity::EntityKindComponent>(entity)
                .is_some_and(|k| **k == azalea_registry::builtin::EntityKind::ExperienceOrb);
            Some(crate::audio::EntityAt {
                at: [at.x as f32, at.y as f32, at.z as f32],
                orb,
            })
        });
    }

    #[cfg(audio)]
    {
        // After the pickups: they look up last tick's items.
        use azalea_registry::builtin::EntityKind;
        crate::audio::remember_items(entity_anims.iter().filter_map(|e| {
            let orb = match e.kind {
                EntityKind::ExperienceOrb => true,
                EntityKind::Item => false,
                _ => return None,
            };
            let at = e.pos.map(|v| v as f32);
            Some((e.id, crate::audio::EntityAt { at, orb }))
        }));
    }

    #[cfg(audio)]
    {
        let (on_ground, fall_distance) = bot
            .component::<azalea::entity::Physics>()
            .map_or((false, 0.0), |p| (p.on_ground(), p.fall_distance));
        let fell = std::mem::replace(&mut *LAST_FALL.lock().unwrap(), fall_distance);
        if on_ground
            && fell > 0.0
            && let Some(on) = world.as_ref().and_then(|w| {
                w.read().get_block_state(AzBlockPos::new(
                    pos.x.floor() as i32,
                    (pos.y - 0.2).floor() as i32,
                    pos.z.floor() as i32,
                ))
            })
        {
            crate::play::landing::landed(&crate::play::landing::Landing {
                at: [pos.x as f32, pos.y as f32, pos.z as f32],
                fall_distance: fell,
                on,
                may_fly: bot
                    .component::<azalea::entity::PlayerAbilities>()
                    .is_ok_and(|a| a.can_fly),
                jump_boost: bot
                    .component::<azalea::entity::ActiveEffects>()
                    .ok()
                    .and_then(|e| e.get_level(azalea_registry::builtin::MobEffect::JumpBoost)),
                sneaking: bot
                    .component::<azalea::entity::Pose>()
                    .is_ok_and(|p| *p == azalea::entity::Pose::Crouching),
            });
        }
        let physics = bot.component::<azalea::entity::Physics>().ok();
        let pose = bot.component::<azalea::entity::Pose>().ok().map(|p| *p);
        let abilities = bot.component::<azalea::entity::PlayerAbilities>().ok();
        let mut last = LAST_POS.lock().unwrap();
        let from = last.unwrap_or([pos.x, pos.y, pos.z]);
        *last = Some([pos.x, pos.y, pos.z]);
        drop(last);
        let world_read = world.as_ref().map(|w| w.read());
        let block_at = |p: AzBlockPos| world_read.as_ref().and_then(|w| w.get_block_state(p));
        STEPS
            .lock()
            .unwrap()
            .tick(&crate::play::movement_sounds::Moved {
                pos: [pos.x, pos.y, pos.z],
                from,
                velocity: physics
                    .as_ref()
                    .map_or([0.0; 3], |p| [p.velocity.x, p.velocity.y, p.velocity.z]),
                on_ground,
                in_water: physics.as_ref().is_some_and(|p| p.was_touching_water),
                swimming: pose == Some(azalea::entity::Pose::Swimming),
                crouching: pose == Some(azalea::entity::Pose::Crouching),
                flying: abilities.is_some_and(|a| a.flying),
                passenger: crate::client::tracking::local_vehicle_id().is_some(),
                climbing: bot
                    .component::<azalea::entity::OnClimbable>()
                    .is_ok_and(|c| **c),
                spectator: bot
                    .component::<azalea_core::game_type::GameMode>()
                    .is_ok_and(|gm| *gm == azalea_core::game_type::GameMode::Spectator),
                block_at: &block_at,
            });
        let vehicle = crate::client::tracking::local_vehicle_id().and_then(|id| {
            crate::client::tracking::entity_anims()
                .lock()
                .unwrap()
                .get(&id)
                .map(|a| (id, a.kind, a.pos))
        });
        let under_water = crate::util::block_model::eye_fluid_at(
            pos.x,
            pos.y + f64::from(crate::app::systems::pose_eye_height(pose)),
            pos.z,
        ) == Some(crate::util::block_model::EyeFluid::Water);
        RIDING.lock().unwrap().tick(vehicle, under_water, false);
        // A mod's block entity carrying the player (a belt).
        if let Some(world) = world_read.as_ref() {
            use azalea::entity::Pose;
            let height = match pose {
                Some(Pose::Crouching) => 1.5,
                Some(Pose::Swimming | Pose::FallFlying | Pose::SpinAttack) => 0.6,
                _ => 1.8,
            };
            crate::modapi::store::push_local(
                world,
                torch_mod_api::MovingEntity {
                    pos: [pos.x, pos.y, pos.z],
                    velocity: physics
                        .as_ref()
                        .map_or([0.0; 3], |p| [p.velocity.x, p.velocity.y, p.velocity.z]),
                    width: 0.6,
                    height,
                    on_ground: physics.as_ref().is_some_and(|p| p.on_ground()),
                    sneaking: pose == Some(Pose::Crouching),
                    // `Input.getMoveVector`: x is left (`xxa`), y forward (`zza`).
                    input: bot
                        .component::<azalea_physics::client_movement::ClientMovementState>()
                        .ok()
                        .map_or([0.0; 2], |m| [m.move_vector.y, m.move_vector.x]),
                },
            );
        }
    }
    let advanced_tooltips = reads.advanced_tooltips;
    let (
        menu_slots,
        hotbar,
        armor,
        armor_value,
        carried,
        container_id,
        container_kind,
        container_title,
    ) = {
        let world_guard = world.as_ref().map(|w| w.read());
        let registries = world_guard.as_ref().map(|g| &g.registries);
        let _slots_timer = crate::diag::timed(crate::diag::Phase::Slots);
        let mut caches_guard = SLOT_CACHES.lock().unwrap();
        let caches = caches_guard.get_or_insert_with(|| SlotCaches {
            menu: SlotCache::default(),
            hotbar: SlotCache::default(),
            carried: SlotCache::default(),
        });
        let menu_slots: Arc<[SlotStack]> = bot
            .menu()
            .map(|menu| {
                let slots = menu.slots();
                let out = caches.menu.convert(&slots, registries, advanced_tooltips);
                // Mod screens and keys read the stacks' components.
                crate::modapi::screens::set_menu(slots);
                out
            })
            .unwrap_or_default();
        let inventory = bot.component::<azalea::entity::inventory::Inventory>();
        let player_slots = inventory
            .as_ref()
            .map(|inv| inv.inventory_menu.slots())
            .unwrap_or_default();
        let hotbar: Arc<[SlotStack]> = player_slots
            .get(36..46)
            .map(|slots| caches.hotbar.convert(slots, registries, advanced_tooltips))
            .unwrap_or_default();
        let armor = crate::scene::Armor {
            worn: std::array::from_fn(|i| player_slots.get(5 + i).and_then(item_id)),
            glint: (0..4)
                .filter(|&i| {
                    matches!(player_slots.get(5 + i), Some(ItemStack::Present(d))
                        if crate::play::inventory_bridge::has_glint(d))
                })
                .fold(0, |bits, i| bits | 1 << i),
            trims: std::array::from_fn(|i| match (player_slots.get(5 + i), registries) {
                (Some(ItemStack::Present(d)), Some(r)) => {
                    crate::play::inventory_bridge::armor_trim(d, r)
                }
                _ => None,
            }),
            dyes: std::array::from_fn(|i| {
                player_slots
                    .get(5 + i)
                    .and_then(crate::play::inventory_bridge::dye_of)
            }),
        };
        let carried = inventory
            .as_ref()
            .ok()
            .and_then(|inv| {
                caches
                    .carried
                    .convert(
                        std::slice::from_ref(&inv.carried),
                        registries,
                        advanced_tooltips,
                    )
                    .first()
                    .cloned()
            })
            .unwrap_or_default();
        drop(caches_guard);
        drop(_slots_timer);
        let (container_id, kind, container_title) = inventory
            .as_ref()
            .map(|inv| {
                let kind = if inv.container_menu.is_some() {
                    container_kind(inv.menu())
                } else {
                    ContainerKind::None
                };
                let title = inv
                    .container_menu_title
                    .as_ref()
                    .map_or_else(crate::session::empty_spans, |t| {
                        chat_text::to_spans(t).into()
                    });
                (inv.id, kind, title)
            })
            .unwrap_or_else(|_| (0, ContainerKind::None, crate::session::empty_spans()));
        let armor_value = armor_value(&player_slots, bot.selected_hotbar_slot().unwrap_or(0));
        (
            menu_slots,
            hotbar,
            armor,
            armor_value,
            carried,
            container_id,
            kind,
            container_title,
        )
    };

    if let Some(world) = &world {
        let (game_time, day_time, players, own) = {
            let s = shared.lock().unwrap();
            let own = s.session.player_pos.map(f64::from);
            let others = s
                .session
                .other_players
                .iter()
                .map(|p| p.anim.position(1.0).map(f64::from));
            (
                s.session.world.game_time,
                s.session.world.day_clock.ticks.floor() as i64,
                std::iter::once(own).chain(others).collect::<Vec<_>>(),
                own,
            )
        };
        let snapshot = {
            let world = world.read();
            crate::entities::cull::run(&world);
            crate::modapi::store::tick(&world, game_time, day_time, Some(own));
            blockentities::feed::publish(&world, game_time, &players)
        };
        if let Some(snapshot) = snapshot {
            let mut s = shared.lock().unwrap();
            s.session.world.block_entities = snapshot;
            s.session.world.block_entities_version =
                s.session.world.block_entities_version.wrapping_add(1);
        }
    }

    let hotbar_sel = bot.selected_hotbar_slot().unwrap_or(0);
    let health = bot.health().unwrap_or(20.0);
    let dead = bot.component::<azalea::entity::Dead>().is_ok();
    let death_score = if dead {
        bot.component::<azalea::entity::metadata::Score>()
            .map(|s| s.0)
            .unwrap_or(0)
    } else {
        0
    };
    let (food, saturation) = bot
        .hunger()
        .map(|h| (h.food, h.saturation))
        .unwrap_or((20, 5.0));
    let air_supply = {
        use azalea::entity::metadata;
        bot.component::<metadata::AirSupply>()
            .map(|c| c.0)
            .unwrap_or(crate::session::MAX_AIR_SUPPLY)
    };
    let active_effects = bot
        .component::<azalea::entity::ActiveEffects>()
        .map(|e| crate::play::mob_effects::tick_active_effects(&e))
        .unwrap_or_default();
    let gamemode = bot
        .component::<azalea_core::game_type::GameMode>()
        .ok()
        .map(|gm| Gamemode::from_azalea(*gm))
        .unwrap_or(Gamemode::Survival);
    let (health_display, jumpable_mount) = health_display(bot, &active_effects, armor_value);
    let pose = bot.component::<azalea::entity::Pose>().ok().map(|p| *p);
    let crouching = pose == Some(azalea::entity::Pose::Crouching);
    // Crawling, swimming, gliding and the riptide spin share the 0.6 tall
    // box and its 0.4 eye.
    let crawling = matches!(
        pose,
        Some(
            azalea::entity::Pose::Swimming
                | azalea::entity::Pose::FallFlying
                | azalea::entity::Pose::SpinAttack
        )
    );
    let (fall_flying, swimming) = {
        use azalea::entity::metadata;
        (
            bot.component::<metadata::FallFlying>()
                .map(|c| c.0)
                .unwrap_or(false),
            bot.component::<metadata::Swimming>()
                .map(|c| c.0)
                .unwrap_or(false),
        )
    };
    let sleeping = local_sleeping_pos.is_some();
    let bed_orientation = local_sleeping_pos.and_then(|pos| bed_orientation_at(bot, pos));

    let attack_delay = {
        use azalea::attack::get_attack_strength_delay;
        bot.component::<azalea::entity::Attributes>()
            .map(|a| get_attack_strength_delay(&a))
            .unwrap_or(DEFAULT_ATTACK_DELAY)
    };
    let attack_ticks = attack_strength_ticker(bot, &hotbar, hotbar_sel);
    let attack_strength = if attack_delay > 0.0 {
        (attack_ticks as f32 / attack_delay).clamp(0.0, 1.0)
    } else {
        1.0
    };

    let experience = bot.experience().unwrap_or_default();

    let fov_modifier = tick_fov(
        bot,
        &reads,
        hotbar
            .get(hotbar_sel as usize)
            .map_or("", |stack| stack.item),
        local_anim.use_ticks(),
    );

    Some(TickSnapshot {
        pos,
        other_positions,
        local_anim,
        #[cfg(feature = "skins")]
        local_skin,
        entity_anims,
        menu_slots,
        hotbar,
        armor,
        carried,
        container_id,
        container_kind,
        container_title,
        hotbar_sel,
        health,
        dead,
        death_score,
        food,
        saturation,
        air_supply,
        health_display,
        jumpable_mount,
        active_effects,
        gamemode,
        crouching,
        crawling,
        fall_flying,
        swimming,
        sleeping,
        bed_orientation,
        attack_strength,
        attack_delay,
        fov_modifier,
        xp_progress: experience.progress,
        xp_level: experience.level,
    })
}

const FLYING_FOV_MODIFIER: f32 = 1.1;

const BOW_DRAW_TICKS: f32 = 20.0;
const BOW_FOV_PULL: f32 = 0.15;

const SCOPING_FOV_MODIFIER: f32 = 0.1;

/// Looking through a spyglass in first person (`isScoping`), for the scope
/// overlay.
static SCOPING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn scoping() -> bool {
    SCOPING.load(std::sync::atomic::Ordering::Relaxed)
}

const FOV_SMOOTHING: f32 = 0.5;
const FOV_MODIFIER_MIN: f32 = 0.1;
const FOV_MODIFIER_MAX: f32 = 1.5;

fn fov_target(
    bot: &Client,
    main_hand: &str,
    use_ticks: u32,
    first_person: bool,
    effect_scale: f32,
) -> f32 {
    use crate::scene::anim::{UseAnimation, use_animation};

    let mut modifier = 1.0;

    let abilities = bot.component::<azalea::entity::PlayerAbilities>();
    if abilities.as_ref().is_ok_and(|a| a.flying) {
        modifier *= FLYING_FOV_MODIFIER;
    }

    let walking_speed = abilities.map_or(0.0, |a| a.walking_speed);
    if walking_speed != 0.0
        && let Ok(attributes) = bot.component::<azalea::entity::Attributes>()
    {
        let speed = attributes.movement_speed.calculate() as f32;
        modifier *= (speed / walking_speed + 1.0) / 2.0;
    }

    if interaction::is_using_item() {
        match use_animation(main_hand) {
            UseAnimation::Bow => {
                let draw = (use_ticks as f32 / BOW_DRAW_TICKS).min(1.0);
                modifier *= 1.0 - draw * draw * BOW_FOV_PULL;
            }
            UseAnimation::Spyglass if first_person => return SCOPING_FOV_MODIFIER,
            _ => {}
        }
    }

    1.0 + (modifier - 1.0) * effect_scale
}

fn tick_fov(bot: &Client, reads: &TickReads, main_hand: &str, use_ticks: u32) -> f32 {
    let (previous, effect_scale, first_person) =
        (reads.fov_previous, reads.fov_effects, reads.first_person);
    let target = fov_target(bot, main_hand, use_ticks, first_person, effect_scale);
    SCOPING.store(
        first_person
            && interaction::is_using_item()
            && crate::scene::anim::use_animation(main_hand)
                == crate::scene::anim::UseAnimation::Spyglass,
        std::sync::atomic::Ordering::Relaxed,
    );
    (previous + (target - previous) * FOV_SMOOTHING).clamp(FOV_MODIFIER_MIN, FOV_MODIFIER_MAX)
}

const DEFAULT_ATTACK_DELAY: f32 = 5.0;

fn attack_strength_ticker(bot: &Client, hotbar: &[SlotStack], hotbar_sel: u8) -> u32 {
    use azalea::attack::TicksSinceLastAttack;

    let held = hotbar
        .get(hotbar_sel as usize)
        .map(|s| s.item)
        .unwrap_or("");
    let since_attack = bot
        .component::<TicksSinceLastAttack>()
        .map(|t| t.0)
        .unwrap_or(u32::MAX);

    let mut ticker = TICKER
        .get_or_init(|| std::sync::Mutex::new(Ticker::default()))
        .lock()
        .unwrap();
    ticker.ticks = ticker.ticks.saturating_add(1).min(since_attack);
    if ticker.main_hand != held {
        ticker.main_hand = held;
        ticker.ticks = 0;
    }
    if ATTACK_TICKER_RESET.swap(false, std::sync::atomic::Ordering::Relaxed) {
        ticker.ticks = 0;
    }
    ticker.ticks
}

static ATTACK_TICKER_RESET: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub(crate) fn request_attack_ticker_reset() {
    ATTACK_TICKER_RESET.store(true, std::sync::atomic::Ordering::Relaxed);
}

static MOVEMENT_WRITE_REPORTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub(crate) fn reset_movement_warning() {
    MOVEMENT_WRITE_REPORTED.store(false, std::sync::atomic::Ordering::Relaxed);
}

#[derive(Default)]
struct Ticker {
    ticks: u32,
    main_hand: &'static str,
}
static TICKER: std::sync::OnceLock<std::sync::Mutex<Ticker>> = std::sync::OnceLock::new();

/// The local player's fall distance last tick: on landing it's already reset.
#[cfg(audio)]
static LAST_FALL: std::sync::Mutex<f64> = std::sync::Mutex::new(0.0);

/// Footstep, swim and splash state (`play::movement_sounds`).
#[cfg(audio)]
static STEPS: std::sync::LazyLock<std::sync::Mutex<crate::play::movement_sounds::Steps>> =
    std::sync::LazyLock::new(Default::default);

/// The End flash's delayed thunder (`play::entity_sounds::EndFlashes`).
#[cfg(audio)]
static END_FLASHES: std::sync::Mutex<crate::play::entity_sounds::EndFlashes> =
    std::sync::Mutex::new(crate::play::entity_sounds::EndFlashes {
        pending: Vec::new(),
    });

/// The riding loops (`play::entity_sounds::Riding`).
#[cfg(audio)]
static RIDING: std::sync::LazyLock<std::sync::Mutex<crate::play::entity_sounds::Riding>> =
    std::sync::LazyLock::new(Default::default);

/// Where the player was last tick, for the distance moved.
#[cfg(audio)]
static LAST_POS: std::sync::Mutex<Option<[f64; 3]>> = std::sync::Mutex::new(None);

pub(crate) fn reset_session_locals(blocking: bool) {
    let ticker = TICKER.get_or_init(Default::default);
    let ticker = if blocking {
        ticker.lock().ok()
    } else {
        ticker.try_lock().ok()
    };
    if let Some(mut ticker) = ticker {
        *ticker = Ticker::default();
    }
    #[cfg(audio)]
    {
        let (last, steps) = if blocking {
            (LAST_POS.lock().ok(), STEPS.lock().ok())
        } else {
            (LAST_POS.try_lock().ok(), STEPS.try_lock().ok())
        };
        if let Some(mut last) = last {
            *last = None;
        }
        if let Some(mut steps) = steps {
            *steps = Default::default();
        }
    }
}

fn note_movement_write(what: &str, e: impl std::fmt::Display) {
    if MOVEMENT_WRITE_REPORTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    crate::log_warn!(
        "net",
        "{what} could not be applied to the local player: {e}. Movement input is no longer \
         reaching the world; this is reported once per connection."
    );
}

/// Converted slots, kept between ticks: `slot_stack` reads names, lore,
/// enchantments and components, so a slot is converted again only when its
/// stack changes (or what the conversion depends on does). Unchanged slots
/// keep their `SlotStack`, and an unchanged menu keeps its whole `Arc`.
#[derive(Default)]
struct SlotCache {
    raw: Vec<ItemStack>,
    cooked: Arc<[SlotStack]>,
    /// What the conversion read: advanced tooltips, and whether the
    /// registries (enchantment and trim names) were there.
    inputs: Option<(bool, bool)>,
}

impl SlotCache {
    fn convert(
        &mut self,
        slots: &[ItemStack],
        registries: Option<&azalea_core::registry_holder::RegistryHolder>,
        advanced: bool,
    ) -> Arc<[SlotStack]> {
        let inputs = (advanced, registries.is_some());
        if self.inputs != Some(inputs) || self.raw.len() != slots.len() {
            self.inputs = Some(inputs);
            self.raw = slots.to_vec();
            self.cooked = slots
                .iter()
                .map(|s| slot_stack(s, registries, advanced))
                .collect();
            return self.cooked.clone();
        }
        let mut changed: Option<Vec<SlotStack>> = None;
        for (i, (stack, raw)) in slots.iter().zip(&mut self.raw).enumerate() {
            let fresh = if stack != raw {
                *raw = stack.clone();
                Some(slot_stack(stack, registries, advanced))
            } else {
                let cooldown = crate::play::inventory_bridge::slot_cooldown(stack);
                (cooldown != self.cooked[i].cooldown).then(|| SlotStack {
                    cooldown,
                    ..self.cooked[i].clone()
                })
            };
            if let Some(fresh) = fresh {
                changed.get_or_insert_with(|| self.cooked.to_vec())[i] = fresh;
            }
        }
        if let Some(changed) = changed {
            self.cooked = changed.into();
        }
        self.cooked.clone()
    }
}

struct SlotCaches {
    menu: SlotCache,
    hotbar: SlotCache,
    carried: SlotCache,
}

static SLOT_CACHES: std::sync::Mutex<Option<SlotCaches>> = std::sync::Mutex::new(None);

fn trace_menu_change(
    old: &[SlotStack],
    new: &[SlotStack],
    old_carried: &SlotStack,
    new_carried: &SlotStack,
    applied_clicks: usize,
) {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ON.get_or_init(|| crate::platform::env::var_os("MC_INV_TRACE").is_some()) {
        return;
    }
    let describe = |s: &SlotStack| {
        if s.is_empty() {
            "empty".to_string()
        } else {
            format!("{}x{}", s.item, s.count)
        }
    };
    if old_carried.item != new_carried.item || old_carried.count != new_carried.count {
        azalea::inventory::trace(format_args!(
            "[inv/pub] cursor: {} -> {} (applied {applied_clicks} click(s) this tick)",
            describe(old_carried),
            describe(new_carried)
        ));
    }
    for (i, (a, b)) in old.iter().zip(new).enumerate() {
        if a.item != b.item || a.count != b.count {
            azalea::inventory::trace(format_args!(
                "[inv/pub] slot {i}: {} -> {} (applied {applied_clicks} click(s) this tick)",
                describe(a),
                describe(b)
            ));
        }
    }
}

fn apply_local_trades(session: &mut crate::session::SessionState, actions: &[InvAction]) {
    if actions.is_empty() {
        return;
    }
    if session.container.container_kind != ContainerKind::Merchant {
        trace_trade("actions queued, but no merchant menu is open");
        return;
    }
    for action in actions {
        let InvAction::Click(op) = action else {
            continue;
        };
        if !crate::gui::slots::takes_slot(op, 2) {
            trace_trade("click did not take the result slot");
            continue;
        }
        let index = {
            let Some([buy_a, buy_b, result]) = session.inventory.menu_slots.get(..3) else {
                trace_trade("no payment slots published yet");
                return;
            };
            if result.is_empty() {
                trace_trade("result slot empty at click time");
                return;
            }
            let Some(offers) = crate::session::MerchantOffers::for_window(
                &session.container.merchant,
                session.container.container_id,
            ) else {
                trace_trade("no offers for this window");
                return;
            };
            let found = offers.active_offer(buy_a, buy_b, session.container.merchant_hint);
            match found {
                Some(_) => trace_trade("took a trade"),
                None => trace_trade("payment slots match no offer"),
            }
            found
        };
        if let Some(i) = index
            && let Some(offers) = session.container.merchant.as_mut()
        {
            let offers = Arc::make_mut(offers);
            if matches!(
                op,
                azalea_inventory::operations::ClickOperation::QuickMove(_)
            ) {
                let n = offers.quick_move_trades(
                    &session.inventory.menu_slots,
                    session.container.merchant_hint,
                );
                trace_trade(&format!("shift-click took {n} trades"));
            } else {
                offers.notify_trade(i);
            }
        }
    }
}

fn trace_trade(what: &str) {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ON.get_or_init(|| crate::platform::env::var_os("MC_INV_TRACE").is_some()) {
        return;
    }
    eprintln!("[trade] {what}");
}

fn block_distance_sqr(pos: AzBlockPos, point: [f64; 3]) -> f64 {
    let axis = |min: i32, p: f64| {
        let min = min as f64;
        (min - p).max(p - (min + 1.0)).max(0.0)
    };
    let (dx, dy, dz) = (
        axis(pos.x, point[0]),
        axis(pos.y, point[1]),
        axis(pos.z, point[2]),
    );
    dx * dx + dy * dy + dz * dz
}

/// Where rain fell near the camera this tick, as `tickRainParticles` picks
/// it: a random column within ten blocks whose top is within ten blocks of
/// the camera and where it rains rather than snows. Also whether that spot
/// is above the camera with a roof over the camera (`weather.rain.above`).
#[cfg(audio)]
fn rain_spot(eye: [f64; 3]) -> Option<([f32; 3], bool)> {
    use azalea_core::position::BlockPos;
    const RADIUS: i32 = 10;
    let rain = crate::scene::environment::rain_level();
    if rain <= 0.0 {
        return None;
    }
    let biome = crate::client::envprobe::camera_biome()?;
    let env = crate::util::biome_color::env(biome);
    if !env.has_precipitation || env.frozen {
        return None;
    }
    let world = crate::client::tracking::current_world()
        .lock()
        .unwrap()
        .clone()?;
    let world = world.read();
    let camera = eye.map(|v| v.floor() as i32);
    let top = |x: i32, z: i32, from: i32, to: i32| -> Option<i32> {
        (to..=from).rev().find(|y| {
            world
                .get_block_state(BlockPos::new(x, *y, z))
                .is_some_and(|s| !s.is_air())
        })
    };
    // The share of columns that get a drop, as the particle count scales.
    let tries = ((0.225 * 441.0 * rain * rain) as u32).clamp(1, 8);
    let mut spot = None;
    for _ in 0..tries {
        let x = camera[0] + crate::audio::random_below((2 * RADIUS + 1) as u32) as i32 - RADIUS;
        let z = camera[2] + crate::audio::random_below((2 * RADIUS + 1) as u32) as i32 - RADIUS;
        let Some(y) = top(x, z, camera[1] + 10, camera[1] - 10) else {
            continue;
        };
        // `coldEnoughToSnow`: biome temperature less 0.00125 a block above 80.
        let temperature = env.temperature - (y - 80).max(0) as f32 * 0.00125;
        if temperature < 0.15 {
            continue;
        }
        spot = Some([x, y, z]);
    }
    let [x, y, z] = spot?;
    let roofed = top(camera[0], camera[2], camera[1] + 64, camera[1] + 1).is_some();
    Some((
        [x as f32 + 0.5, y as f32 + 1.0, z as f32 + 0.5],
        y > camera[1] + 1 && roofed,
    ))
}

/// The game tick's ambience and where the music should follow.
#[cfg(audio)]
fn world_sounds(
    bot: &Client,
    pos: azalea_core::position::Vec3,
    entity_anims: &[crate::entities::feed::EntityAnim],
) {
    use crate::util::block_model::{EyeFluid, eye_fluid_at};
    use azalea::entity::{Physics, PlayerAbilities, Pose};
    use azalea_registry::builtin::EntityKind;
    let pose = bot.component::<Pose>().ok().map(|p| *p);
    let eye_y = pos.y + crate::app::systems::pose_eye_height(pose) as f64;
    let feet = [pos.x, pos.y, pos.z];
    let eye = [pos.x, eye_y, pos.z];
    let underwater = eye_fluid_at(eye[0], eye[1], eye[2]) == Some(EyeFluid::Water);
    let velocity = bot
        .component::<Physics>()
        .map_or([0.0; 3], |p| [p.velocity.x, p.velocity.y, p.velocity.z]);
    let dimension = crate::client::dimension::current().registry_id();
    let biome =
        crate::client::envprobe::camera_biome().and_then(crate::util::biome_color::biome_name);
    let minecarts: Vec<(i32, [f64; 3])> = entity_anims
        .iter()
        .filter(|e| {
            matches!(
                e.kind,
                EntityKind::Minecart
                    | EntityKind::ChestMinecart
                    | EntityKind::FurnaceMinecart
                    | EntityKind::HopperMinecart
                    | EntityKind::TntMinecart
                    | EntityKind::SpawnerMinecart
                    | EntityKind::CommandBlockMinecart
            )
        })
        .map(|e| (e.id, e.pos))
        .collect();
    let light = |p: [i32; 3]| crate::lighting::lightmap::levels_at(p.map(|v| v as f32));
    let surroundings = crate::audio::ambience::Surroundings {
        dimension,
        biome,
        feet,
        eye,
        underwater,
        fall_flying: pose == Some(Pose::FallFlying),
        velocity,
        light: &light,
        rain: rain_spot(eye),
        minecarts: &minecarts,
    };
    let creative = bot
        .component::<PlayerAbilities>()
        .is_ok_and(|a| a.instant_break && a.can_fly);
    let situation = crate::audio::music::Situation::InGame {
        dimension: dimension.to_owned(),
        biome: biome.map(str::to_owned),
        creative,
        underwater,
        end_boss: crate::client::bossbar::plays_music(),
    };
    crate::audio::tick_world(&surroundings, situation);
}

pub(crate) fn handle_tick(bot: &Client, shared: &Arc<SharedMutex>) {
    let _ticking = crate::diag::TickGuard::new();

    crate::play::looking::tick(bot);

    #[cfg(voice)]
    for (channel, payload) in crate::voice::take_outgoing() {
        bot.write_packet(
            azalea_protocol::packets::game::s_custom_payload::ServerboundCustomPayload {
                identifier: channel.into(),
                data: payload.into(),
            },
        );
    }

    let (inv_actions, horse) = {
        let mut s = shared.lock().unwrap();
        let actions = std::mem::take(&mut s.session.inventory.inv_actions);
        if let Some(hint) = actions.iter().rev().find_map(|a| match a {
            InvAction::SelectTrade(item) => Some(*item as i32),
            _ => None,
        }) {
            s.session.container.merchant_hint = hint;
        }
        apply_local_trades(&mut s.session, &actions);
        let horse = if actions.is_empty() {
            None
        } else {
            s.session.inventory.horse.clone()
        };
        (actions, horse)
    };
    // A screen button's `menu_button` precedes what its `screen_input`
    // sent (MOD_API.md); the rest of the clicks follow plugins' packets.
    let (buttons, inv_actions): (Vec<_>, Vec<_>) = inv_actions
        .into_iter()
        .partition(|a| matches!(a, InvAction::ButtonClick(_)));
    if !buttons.is_empty() {
        apply_inv_actions(bot, buttons, None);
    }
    // Mod plugins' packets (`host::send_to_server`), before this tick's
    // clicks, as a key press precedes them.
    for (channel, payload) in crate::modapi::take_outgoing() {
        bot.write_packet(
            azalea_protocol::packets::game::s_custom_payload::ServerboundCustomPayload {
                identifier: channel.as_str().into(),
                data: payload.into(),
            },
        );
    }
    let applied_clicks = inv_actions.len();
    let closing = inv_actions.iter().any(|a| matches!(a, InvAction::Close));
    apply_inv_actions(bot, inv_actions, horse);
    crate::play::inventory_bridge::run_sort(bot);
    if closing {
        shared.lock().unwrap().session.inventory.horse = None;
    }

    let Some(snapshot) = read_tick_snapshot(bot, shared) else {
        return;
    };
    let TickSnapshot {
        pos,
        other_positions,
        local_anim,
        #[cfg(feature = "skins")]
        local_skin,
        entity_anims,
        menu_slots,
        hotbar,
        armor,
        carried,
        container_id,
        container_kind,
        container_title,
        hotbar_sel,
        health,
        dead,
        death_score,
        food,
        saturation,
        air_supply,
        health_display,
        jumpable_mount,
        active_effects,
        gamemode,
        crouching,
        crawling,
        fall_flying,
        swimming,
        sleeping,
        bed_orientation,
        attack_strength,
        attack_delay,
        fov_modifier,
        xp_progress,
        xp_level,
    } = snapshot;

    let env = crate::client::envprobe::sample(
        bot,
        [
            pos.x,
            pos.y + crate::app::systems::crawl_eye_height(crouching, crawling) as f64,
            pos.z,
        ],
    );

    let spectating = spectated_view(bot);

    let (bob_ground, bob_speed) =
        bot.component::<azalea::entity::Physics>()
            .map_or((false, 0.0), |p| {
                (
                    p.on_ground(),
                    (p.velocity.x.powi(2) + p.velocity.z.powi(2)).sqrt() as f32,
                )
            });
    let bob_riding = crate::client::tracking::local_vehicle_id().is_some();
    let (
        flags,
        auto_jump_enabled,
        yaw,
        pitch,
        hotbar_target,
        spectator_teleport_target,
        pending_drop,
        sign_update,
        command_block_update,
        command_block_pos,
        sign_edit_open_pos,
        edit_book,
        seen_advancements,
        outgoing_chat,
        signing_state,
        swap_hands,
    ) = {
        let mut s = shared.lock().unwrap();
        {
            let [px, _, pz] = s.session.player_pos;
            let moved = ((pos.x as f32 - px).powi(2) + (pos.z as f32 - pz).powi(2)).sqrt();
            let walking = bob_ground && !s.session.vitals.dead && !s.session.swimming;
            s.session
                .view_bob
                .tick(moved, bob_speed, walking, bob_riding);
        }
        s.session.player_pos_prev = s.session.player_pos;
        // Spectating: the view is the spectated entity's.
        let (view_pos, spectate) = match spectating {
            Some((at, eye, yaw, pitch)) => (at, Some((eye, yaw, pitch))),
            None => ([pos.x, pos.y, pos.z], None),
        };
        if spectate.is_some() != s.session.spectate.is_some() {
            // Jump rather than glide between the bodies.
            s.session.player_pos_prev =
                [view_pos[0] as f32, view_pos[1] as f32, view_pos[2] as f32];
            s.session.camera_eye = [0.0, 0.0];
        }
        s.session.spectate = spectate;
        s.session.player_pos = [view_pos[0] as f32, view_pos[1] as f32, view_pos[2] as f32];
        s.session.last_tick_time = Some(crate::platform::time::Instant::now());
        s.session.tick_seq = s.session.tick_seq.wrapping_add(1);
        s.session.world.game_time = s.session.world.game_time.wrapping_add(1);
        s.session.world.day_clock.advance();
        crate::util::particles::set_day_tick(s.session.world.day_clock.ticks);
        #[cfg(audio)]
        END_FLASHES.lock().unwrap().tick(
            crate::client::dimension::current().registry_id() == "minecraft:the_end",
            s.session.world.day_clock.ticks.floor() as i64,
            crate::audio::listener_position(),
        );
        if let Some(env) = env {
            s.session.world.env_prev = s.session.world.env.or(Some(env));
            s.session.world.env = Some(env);
        }
        s.session.other_players = Arc::new(other_positions);
        s.session.local_anim = local_anim;
        #[cfg(feature = "skins")]
        {
            s.session.local_skin = local_skin;
        }
        s.session.fov.prev = s.session.fov.cur;
        s.session.fov.cur = fov_modifier;
        s.session.entities = entity_anims;
        s.session.status = None;
        let click_in_flight = !s.session.inventory.inv_actions.is_empty();
        let horse_open = s
            .session
            .inventory
            .horse
            .as_ref()
            .is_some_and(|h| !h.slots.is_empty());
        if !menu_slots.is_empty() && !click_in_flight && !horse_open {
            trace_menu_change(
                &s.session.inventory.menu_slots,
                &menu_slots,
                &s.session.inventory.carried,
                &carried,
                applied_clicks,
            );
            s.session.inventory.menu_slots = menu_slots;
        }
        if !hotbar.is_empty() && !click_in_flight {
            s.session.inventory.hotbar = hotbar;
        }
        if !click_in_flight {
            s.session.inventory.armor = armor;
        }
        if let Some(drop) = s.session.inventory.pending_drop {
            let remove_from = |slot: &mut SlotStack| {
                if slot.count == 0 {
                    return;
                }
                let remove = match drop {
                    DropRequest::HeldItem => 1,
                    DropRequest::HeldStack => slot.count,
                };
                slot.count -= remove;
                if slot.count == 0 {
                    *slot = SlotStack::default();
                }
            };
            if let Some(slot) =
                Arc::make_mut(&mut s.session.inventory.menu_slots).get_mut(36 + hotbar_sel as usize)
            {
                remove_from(slot);
            }
            if s.session
                .inventory
                .hotbar
                .get(hotbar_sel as usize)
                .is_some_and(|st| st.count != 0)
                && let Some(slot) =
                    Arc::make_mut(&mut s.session.inventory.hotbar).get_mut(hotbar_sel as usize)
            {
                remove_from(slot);
            }
        }
        if !click_in_flight {
            s.session.inventory.carried = carried;
        }
        if container_id != s.session.container.container_id {
            s.session.container.container_data = Default::default();
            s.session.container.merchant_hint = -1;
        }
        s.session.container.container_id = container_id;
        s.session.container.container_kind = container_kind;
        if let Some(horse) = s.session.inventory.horse.take() {
            if !horse.slots.is_empty() {
                s.session.container.container_kind = ContainerKind::Horse(horse.columns);
                s.session.container.container_id = horse.container_id;
                let changed = horse.state_id != s.session.inventory.horse_published_state_id
                    || s.session.inventory.menu_slots.len() != horse.slots.len();
                if changed && !click_in_flight {
                    s.session.inventory.horse_published_state_id = horse.state_id;
                    s.session.inventory.menu_slots = horse.slots.clone().into();
                    let hotbar = Arc::make_mut(&mut s.session.inventory.hotbar);
                    for (i, slot) in horse.player_slots().iter().skip(27).take(9).enumerate() {
                        if let Some(dst) = hotbar.get_mut(i) {
                            dst.clone_from(slot);
                        }
                    }
                }
            }
            s.session.inventory.horse = Some(horse);
        }
        if container_id != 0 {
            s.session.container.container_title = container_title;
        }
        let future_xp = match (
            container_kind,
            crate::session::MerchantOffers::for_window(&s.session.container.merchant, container_id),
            s.session.inventory.menu_slots.get(..3),
        ) {
            (ContainerKind::Merchant, Some(offers), Some([a, b, result])) if !result.is_empty() => {
                offers.future_xp(a, b, s.session.container.merchant_hint)
            }
            _ => 0,
        };
        s.session.container.merchant_future_xp = future_xp;
        // The target is taken below and applied this tick, so publish it now;
        // the snapshot slot predates it and would bounce the HUD back a slot.
        s.session.inventory.hotbar_selected =
            s.session.inventory.hotbar_target.unwrap_or(hotbar_sel);
        s.session.vitals.health = health;
        if dead && !s.session.vitals.dead && !s.session.vitals.show_death_screen {
            crate::client::bus::request(crate::client::bus::ClientRequest::Respawn);
        }
        s.session.vitals.dead = dead;
        s.session.vitals.death_score = death_score;
        s.session.vitals.food = food;
        s.session.vitals.saturation = saturation;
        s.session.vitals.air_supply = air_supply;
        s.session.vitals.health_display = health_display;
        s.session.vitals.active_effects = active_effects;
        s.session.gamemode = gamemode;
        s.session.crouching = crouching;
        s.session.crawling = crawling;
        // Vanilla's `Camera.tick`: the camera's eye closes half the gap to
        // the pose's eye height each tick, so crouching and crawling glide.
        let target = crate::app::systems::session_eye_height(&s.session);
        s.session.camera_eye = match s.session.camera_eye {
            // Unset, as on joining: start at the pose.
            [_, 0.0] => [target, target],
            [_, eye] => [eye, eye + (target - eye) * 0.5],
        };
        s.session.fall_flying = fall_flying;
        s.session.swimming = swimming;
        s.session.sleeping = sleeping;
        s.session.bed_orientation = bed_orientation;
        s.session.sleep_timer = if sleeping {
            (s.session.sleep_timer + 1).min(100)
        } else if s.session.sleep_timer > 0 {
            let next = s.session.sleep_timer + 1;
            if next >= 110 { 0 } else { next }
        } else {
            0
        };
        s.session.targeting.attack_strength = attack_strength;
        s.session.targeting.attack_delay = attack_delay;
        if s.session.vitals.xp_seen {
            if xp_progress != s.session.vitals.xp_progress {
                s.session.vitals.xp_display_tick =
                    GAME_TIME.load(std::sync::atomic::Ordering::Relaxed);
            }
        } else {
            s.session.vitals.xp_seen = true;
        }
        if s.session.container.container_kind == ContainerKind::Anvil {
            s.session.vitals.xp_display_tick = GAME_TIME.load(std::sync::atomic::Ordering::Relaxed);
        }
        s.session.vitals.xp_progress = xp_progress;
        s.session.vitals.xp_level = xp_level;
        (
            s.move_flags,
            s.session.auto_jump,
            s.camera_yaw,
            s.camera_pitch,
            s.session.inventory.hotbar_target.take(),
            s.session.spectator_teleport_target.take(),
            s.session.inventory.pending_drop.take(),
            s.session.editors.sign_update.take(),
            s.session.editors.command_block_update.take(),
            s.session.editors.command_block_pos,
            s.session.editors.sign_edit_open_pos,
            s.session.editors.edit_book.take(),
            std::mem::take(&mut s.session.progress.seen_advancements),
            std::mem::take(&mut s.session.chat.outgoing_chat),
            (
                s.chat_signing_allowed || s.session.chat.chat_signing_session,
                s.session.chat.chat_signing_wait,
            ),
            std::mem::take(&mut s.session.inventory.swap_hands),
        )
    };

    let (jump_charge, jump_power) = crate::play::riding::tick_jump_charge(
        jumpable_mount,
        flags & crate::session::MOVE_JUMP != 0,
    );
    shared.lock().unwrap().session.vitals.jump_charge = jump_charge;

    if let Some(slot) = hotbar_target {
        bot.set_selected_hotbar_slot(slot);
    }

    if let Some(uuid) = spectator_teleport_target {
        bot.write_packet(ServerboundTeleportToEntity {
            uuid: uuid::Uuid::from_u128(uuid),
        });
    }

    if swap_hands {
        bot.write_packet(ServerboundPlayerAction {
            action: Action::SwapItemWithOffhand,
            pos: AzBlockPos::new(0, 0, 0),
            direction: Direction::Down,
            seq: 0,
        });
    }

    if let Some(drop) = pending_drop {
        bot.write_packet(ServerboundPlayerAction {
            action: match drop {
                DropRequest::HeldItem => Action::DropItem,
                DropRequest::HeldStack => Action::DropAllItems,
            },
            pos: AzBlockPos::new(0, 0, 0),
            direction: Direction::Down,
            seq: 0,
        });
        let idx = 36 + hotbar_sel as usize;
        let mut ecs = bot.ecs.write();
        if let Some(mut inv) = ecs.get_mut::<azalea::entity::inventory::Inventory>(bot.entity)
            && let Some(slot) = inv.inventory_menu.slot_mut(idx)
            && let ItemStack::Present(data) = slot
        {
            let remove = match drop {
                DropRequest::HeldItem => 1,
                DropRequest::HeldStack => data.count,
            };
            data.count -= remove.min(data.count);
            if data.count == 0 {
                *slot = ItemStack::Empty;
            }
        }
    }

    // A mod screen saying where its menu's player slots start: only where
    // azalea's match found none once the contents came. A plugin can't
    // count slots after the player's (Sophisticated's upgrades), and a wrong
    // start syncs the wrong slots into the inventory.
    if let Some((window, start)) = crate::modapi::screens::player_start() {
        let mut ecs = bot.ecs.write();
        if let Some(mut inv) = ecs.get_mut::<azalea::entity::inventory::Inventory>(bot.entity)
            && inv.id == window
            && let Some(azalea_inventory::Menu::Modded { slots, player, .. }) =
                inv.container_menu.as_mut()
            && player.is_none()
            && slots.iter().any(|s| s.is_present())
            && start.checked_add(36).is_some_and(|end| end <= slots.len())
        {
            *player = Some(start);
        }
    }
    // Where a mod menu's player slots sit (azalea's match), for its screen;
    // `None` while unknown (the last 36).
    let player_start = {
        let ecs = bot.ecs.read();
        ecs.get::<azalea::entity::inventory::Inventory>(bot.entity)
            .and_then(|inv| match &inv.container_menu {
                Some(azalea_inventory::Menu::Modded { player, .. }) => *player,
                _ => None,
            })
    };
    shared.lock().unwrap().session.container.player_start = player_start;

    if let Some(update) = sign_update {
        bot.write_packet(ServerboundSignUpdate {
            pos: update.pos,
            is_front_text: update.front,
            lines: update.lines,
        });
    }

    if let Some(pos) = command_block_pos
        && let Ok(world) = bot.world()
        && world
            .read()
            .get_block_state(pos)
            .and_then(crate::play::interaction::command_block_mode)
            .is_none()
    {
        shared.lock().unwrap().session.editors.command_block_pos = None;
    }

    if let Some(sign_pos) = sign_edit_open_pos {
        let still_sign = bot
            .world()
            .ok()
            .and_then(|world| world.read().get_block_state(sign_pos))
            .is_some_and(|state| {
                crate::session::SignEditKind::from_block(crate::util::block_model::block_id(state))
                    .is_some()
            });
        let range = bot
            .component::<azalea::entity::Attributes>()
            .map(|a| a.block_interaction_range.calculate())
            .unwrap_or(4.5)
            + 4.0;
        let eye = [
            pos.x,
            pos.y + crate::app::systems::crawl_eye_height(crouching, crawling) as f64,
            pos.z,
        ];
        if !still_sign || block_distance_sqr(sign_pos, eye) >= range * range {
            let mut s = shared.lock().unwrap();
            if s.session.editors.sign_edit_open_pos == Some(sign_pos) {
                s.session.editors.sign_edit_open_pos = None;
            }
        }
    }

    if let Some(update) = command_block_update {
        bot.write_packet(ServerboundSetCommandBlock {
            pos: update.pos,
            command: update.command,
            mode: update.mode,
            track_output: update.track_output,
            conditional: update.conditional,
            automatic: update.automatic,
        });
    }

    if let Some(book) = edit_book {
        bot.write_packet(ServerboundEditBook {
            slot: book.slot,
            pages: book.pages,
            title: book.title,
        });
    }

    for tab in seen_advancements {
        bot.write_packet(ServerboundSeenAdvancements {
            action: if tab.is_some() {
                SeenAction::OpenedTab
            } else {
                SeenAction::ClosedScreen
            },
            tab,
        });
    }

    let (outgoing_chat, signing) = hold_unsigned(bot, shared, outgoing_chat, signing_state);

    for line in outgoing_chat {
        let is_command = line.starts_with('/');
        let content: String = line
            .strip_prefix('/')
            .unwrap_or(&line)
            .chars()
            .filter(|c| *c != '§' && *c >= ' ' && *c != '\x7F')
            .take(256)
            .collect();
        if content.is_empty() {
            continue;
        }
        if is_command {
            let address = shared.lock().unwrap().session.current_address.clone();
            if address.is_some_and(|a| crate::protocol::switch::intercept(&a, &content)) {
                bot.disconnect();
                return;
            }
            bot.write_packet(ServerboundChatCommand { command: content });
        } else {
            bot.write_packet(chat_sign::chat_packet(bot, content, signing));
        }
    }

    let suggestion = {
        let mut s = shared.lock().unwrap();
        s.session.chat.suggestion_request.take()
    };
    if let Some((id, command)) = suggestion {
        bot.write_packet(ServerboundCommandSuggestion { id, command });
    }

    let (sent_yaw, sent_pitch, flags) =
        crate::modules::hooks::sent_look(bot, -yaw - 180.0, -pitch, flags);
    if let Err(e) = bot.set_direction(sent_yaw, sent_pitch) {
        note_movement_write("the look direction", e);
    }

    apply_movement(bot, flags, auto_jump_enabled);

    if let Some(power) = jump_power {
        let id = bot
            .component::<azalea_core::entity_id::MinecraftEntityId>()
            .ok()
            .map(|id| *id);
        if let Some(id) = id {
            bot.write_packet(ServerboundPlayerCommand {
                id,
                action: PlayerCommand::StartRidingJump,
                data: power,
            });
        }
    }
    interaction::handle_interaction(bot, shared);

    viewwindow::apply_client_information_requests(bot, shared);

    // The requests, in the order they were made.
    let mut reloaded = false;
    for request in crate::client::bus::take_requests() {
        use crate::client::bus::ClientRequest;
        match request {
            ClientRequest::Quit | ClientRequest::Disconnect => bot.disconnect(),
            ClientRequest::ReloadChunks if !reloaded => {
                reloaded = true;
                worldsync::reload_all_chunks(bot, shared);
            }
            ClientRequest::ReloadChunks => {}
            ClientRequest::LeaveBed => {
                let id = bot
                    .component::<azalea_core::entity_id::MinecraftEntityId>()
                    .ok()
                    .map(|id| *id);
                if let Some(id) = id {
                    bot.write_packet(ServerboundPlayerCommand {
                        id,
                        action: PlayerCommand::StopSleeping,
                        data: 0,
                    });
                }
            }
            ClientRequest::Respawn => bot.write_packet(ServerboundClientCommand {
                action: ClientCommand::PerformRespawn,
            }),
            ClientRequest::RequestStats => bot.write_packet(ServerboundClientCommand {
                action: ClientCommand::RequestStats,
            }),
            ClientRequest::Packet(packet) => bot.write_packet(*packet),
            ClientRequest::CustomPayload { channel, data } => match channel.parse() {
                Ok(identifier) => bot.write_packet(
                    azalea_protocol::packets::game::s_custom_payload::ServerboundCustomPayload {
                        identifier,
                        data: data.into(),
                    },
                ),
                Err(_) => crate::log_warn!("net", "not a channel name: {channel}"),
            },
        }
    }
}

fn hold_unsigned(
    bot: &Client,
    shared: &Arc<SharedMutex>,
    outgoing: Vec<String>,
    (signing, waited): (bool, u32),
) -> (Vec<String>, bool) {
    const SIGNING_WAIT_TICKS: u32 = 60;
    const UNAVAILABLE: &str =
        "Signed chat is on, but this client has no signing certificate yet. Sent unsigned.";

    if outgoing.is_empty() || !signing {
        return (outgoing, signing);
    }
    if chat_sign::ready(bot) {
        if waited != 0 {
            shared.lock().unwrap().session.chat.chat_signing_wait = 0;
        }
        return (outgoing, true);
    }

    let mut s = shared.lock().unwrap();
    s.session.chat.chat_signing_wait = waited + 1;
    if s.session.chat.chat_signing_wait > SIGNING_WAIT_TICKS {
        s.session.chat.chat_signing_wait = 0;
        s.session.chat.chat_send_error = Some(UNAVAILABLE.to_string());
        return (outgoing, false);
    }
    let mut queue = outgoing;
    queue.append(&mut s.session.chat.outgoing_chat);
    s.session.chat.outgoing_chat = queue;
    (Vec::new(), signing)
}

/// The spectated entity's feet, eye height and look (Minecraft yaw, pitch).
fn spectated_view(bot: &Client) -> Option<([f64; 3], f32, f32, f32)> {
    static MISSING: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);
    let id = crate::client::tracking::spectated_id()?;
    let ecs = bot.ecs.read();
    let entity = ecs
        .get::<azalea::entity::indexing::EntityIdIndex>(bot.entity)
        .and_then(|index| {
            index.get_by_minecraft_entity(azalea_core::entity_id::MinecraftEntityId(id))
        });
    let Some(entity) = entity else {
        // Once per target: the camera can't follow what the client lacks.
        if MISSING.swap(id, std::sync::atomic::Ordering::Relaxed) != id {
            crate::log_warn!(
                "net",
                "spectated entity {id} isn't loaded; the camera stays put"
            );
        }
        return None;
    };
    let at = ecs.get::<azalea::entity::Position>(entity)?;
    let kind = **ecs.get::<azalea::entity::EntityKindComponent>(entity)?;
    let eye = if kind == azalea_registry::builtin::EntityKind::Player {
        crate::app::systems::pose_eye_height(ecs.get::<azalea::entity::Pose>(entity).copied())
    } else {
        azalea::entity::dimensions::EntityDimensions::from(kind).eye_height
    };
    let look = ecs.get::<azalea::entity::LookDirection>(entity)?;
    Some(([at.x, at.y, at.z], eye, look.y_rot(), look.x_rot()))
}

fn collect_other_players(bot: &Client) -> (Vec<OtherPlayerInfo>, HashSet<i32>) {
    use azalea::entity::Pose;
    use azalea::entity::metadata;

    let heads = head_yaws().lock().unwrap();
    let equip = equipment().lock().unwrap();
    let mut anims = anim_states().lock().unwrap();
    let max_healths = crate::client::tracking::max_healths().lock().unwrap();
    let viewer = crate::client::bot::username();
    let avatar_metadata_trusted = avatar_metadata_trusted();
    // `isPassenger`: riding anything (the pose stays standing).
    let riders: HashSet<i32> = crate::client::tracking::passengers()
        .lock()
        .unwrap()
        .values()
        .flatten()
        .copied()
        .collect();

    let players = bot.nearby_players().unwrap_or_default();
    let mut out = Vec::with_capacity(players.len());
    let mut seen: HashSet<i32> = HashSet::new();
    seen.insert(LOCAL_ANIM_ID);

    crate::client::tablist::with_lookup(|tab| {
        for eref in players.iter() {
            let Some(p) = eref.get_component::<azalea::entity::Position>() else {
                continue;
            };
            let Some(id) = eref.get_component::<azalea_core::entity_id::MinecraftEntityId>() else {
                continue;
            };
            let id = id.0;
            seen.insert(id);
            // The spectated player isn't drawn: the camera is in it.
            if Some(id) == crate::client::tracking::spectated_id() {
                continue;
            }

            let (y_rot, pitch) = eref
                .get_component::<azalea::entity::LookDirection>()
                .map(|l| (l.y_rot(), l.x_rot()))
                .unwrap_or((0.0, 0.0));
            let pose = eref.get_component::<Pose>().map(|p| *p).unwrap_or_default();

            let worn = equip.get(&id).cloned().unwrap_or_default();
            let health = eref.get_component::<metadata::Health>().map(|c| c.0);
            // A mounted player sits on its vehicle (`positionRider`).
            let pos = crate::play::entity_feed::player_seat(id).unwrap_or([p.x, p.y, p.z]);
            let input = AnimInput {
                pos,
                pitch,
                head_yaw: heads.get(&id).copied().unwrap_or(y_rot),
                y_rot,
                interpolated: true,
                main_hand: worn.main_hand,
                off_hand: worn.off_hand,
                armor: crate::scene::Armor {
                    worn: [worn.helmet, worn.chestplate, worn.leggings, worn.boots],
                    glint: worn.armor_glint & 0xF,
                    trims: worn.armor_trims,
                    dyes: worn.armor_dyes,
                },
                using_offhand: eref
                    .get_component::<metadata::AbstractLivingUsingOffhand>()
                    .map(|c| c.0)
                    .unwrap_or(false),
                #[cfg(feature = "skins")]
                on_ground: eref
                    .get_component::<azalea::entity::Physics>()
                    .is_some_and(|p| p.on_ground()),
                crouching: pose == Pose::Crouching
                    || eref
                        .get_component::<metadata::AbstractEntityShiftKeyDown>()
                        .map(|c| c.0)
                        .unwrap_or(false),
                sprinting: eref
                    .get_component::<metadata::Sprinting>()
                    .map(|c| c.0)
                    .unwrap_or(false),
                fall_flying: eref
                    .get_component::<metadata::FallFlying>()
                    .map(|c| c.0)
                    .unwrap_or(false),
                visually_swimming: pose == Pose::Swimming,
                spin_attack: pose == Pose::SpinAttack,
                sleeping: pose == Pose::Sleeping,
                bed_orientation: eref
                    .get_component::<metadata::SleepingPos>()
                    .and_then(|c| c.0)
                    .and_then(|pos| bed_orientation_at(bot, pos)),
                using_item: eref
                    .get_component::<metadata::AbstractLivingUsingItem>()
                    .map(|c| c.0)
                    .unwrap_or(false),
                // Other players' uses follow the server's using flag.
                use_generation: 0,
                on_fire: eref
                    .get_component::<metadata::OnFire>()
                    .is_some_and(|c| c.0),
                arrow_count: eref
                    .get_component::<metadata::ArrowCount>()
                    .map_or(0, |c| c.0.clamp(0, 255) as u8),
                stinger_count: eref
                    .get_component::<metadata::StingerCount>()
                    .map_or(0, |c| c.0.clamp(0, 255) as u8),
                passenger: riders.contains(&id),
                main_arm_left: avatar_metadata_trusted
                    && eref
                        .get_component::<metadata::PlayerMainHand>()
                        .is_some_and(|c| c.0 == azalea::entity::HumanoidArm::Left),
                health: health.unwrap_or(20.0),
            };

            let discrete = input.crouching;
            let anim = anims.entry(id).or_default();
            anim.tick(input);

            let profile = eref.get_component::<azalea::player::GameProfileComponent>();
            let username = profile
                .as_ref()
                .map(|g| g.0.name.clone())
                .unwrap_or_else(|| "Player".to_string());
            let tag = tab.name_tag(
                &username,
                crate::text::styled(&username, crate::text::Style::default()),
                &viewer,
            );
            out.push(OtherPlayerInfo {
                id,
                name_tag: tag.name,
                below_name: tag.below,
                hidden_by_team: tag.hidden_by_team,
                health,
                max_health: max_healths
                    .get(&id)
                    .copied()
                    .unwrap_or(crate::session::VANILLA_MAX_HEALTH),
                gamemode: profile
                    .as_ref()
                    .and_then(|g| tab.gamemode(g.0.uuid.as_u128())),
                #[cfg(feature = "skins")]
                skin: {
                    let (refs, default_index) = profile
                        .as_ref()
                        .map(|g| tab.skin(g.0.uuid.as_u128()))
                        .unwrap_or_default();
                    crate::client::skins::SkinState {
                        refs,
                        default_index,
                        parts: if avatar_metadata_trusted {
                            eref.get_component::<metadata::PlayerModeCustomisation>()
                                .map(|c| c.0)
                                .unwrap_or(crate::client::skins::ALL_PARTS)
                        } else {
                            crate::client::skins::ALL_PARTS
                        },
                    }
                },
                discrete,
                anim: anim.clone(),
            });
        }
    });

    anims.retain(|id, _| seen.contains(id));
    // For seating riders on players (`entity_feed::seat_riders`).
    let local = crate::client::tracking::local_entity_id();
    crate::play::entity_feed::publish_player_poses(
        anims
            .iter()
            .map(|(id, anim)| {
                (
                    if *id == LOCAL_ANIM_ID { local } else { *id },
                    anim.pose_pair(),
                )
            })
            .collect(),
    );

    (out, seen)
}

fn tick_local_anim(
    bot: &Client,
    shared: &Arc<SharedMutex>,
    pos: azalea::Vec3,
) -> (HumanoidAnim, TickReads) {
    use azalea::entity::Pose;
    use azalea::entity::metadata;

    let (yaw, camera_pitch, sprinting, attacking, main_hand, off_hand, armor, prefs, reads) = {
        let s = shared.lock().unwrap();
        let hand = |i: usize| {
            s.session
                .inventory
                .hotbar
                .get(i)
                .map(|st| crate::scene::HeldItem {
                    id: st.item,
                    charged: st.charged,
                    count: st.count,
                    tint: st.potion.as_ref().map(|c| c.color()),
                    map_id: st.map_id,
                    layers: st.banner_layers.clone(),
                    glint: st.glint,
                    variant: {
                        let key = st.model_key();
                        (key != st.item && key.contains('@')
                            || st.tints.is_some()
                            || st
                                .model_data
                                .as_ref()
                                .is_some_and(|d| d.item_model.is_some()))
                        .then(|| std::sync::Arc::from(key.as_ref()))
                    },
                })
                .unwrap_or_default()
        };
        (
            s.camera_yaw,
            s.camera_pitch,
            s.move_flags & crate::session::MOVE_SPRINT != 0,
            s.session.input.attack_held || s.session.input.attack_clicked,
            hand(s.session.inventory.hotbar_selected.min(8) as usize),
            hand(9),
            s.session.inventory.armor,
            s.skin_prefs,
            TickReads {
                #[cfg(feature = "skins")]
                skin_parts: s.skin_prefs.skin_parts,
                advanced_tooltips: s.session.advanced_tooltips,
                fov_previous: s.session.fov.cur,
                fov_effects: s.session.fov.effects,
                first_person: s.session.fov.first_person,
            },
        )
    };
    let pose = bot.component::<Pose>().ok().map(|p| *p).unwrap_or_default();
    let local_sleeping_pos = bot
        .component::<metadata::SleepingPos>()
        .ok()
        .and_then(|c| c.0);
    let head_yaw = -yaw - 180.0;
    let input = AnimInput {
        pos: [pos.x, pos.y, pos.z],
        pitch: -camera_pitch,
        head_yaw,
        y_rot: head_yaw,
        interpolated: false,
        main_hand,
        off_hand,
        armor,
        using_offhand: interaction::using_offhand(),
        main_arm_left: prefs.main_hand_left,
        crouching: pose == Pose::Crouching,
        sprinting,
        fall_flying: pose == Pose::FallFlying,
        visually_swimming: pose == Pose::Swimming,
        spin_attack: pose == Pose::SpinAttack,
        sleeping: local_sleeping_pos.is_some(),
        bed_orientation: local_sleeping_pos.and_then(|pos| bed_orientation_at(bot, pos)),
        using_item: interaction::is_using_item(),
        use_generation: interaction::use_generation(),
        on_fire: bot
            .component::<azalea::entity::metadata::OnFire>()
            .is_ok_and(|f| f.0),
        arrow_count: bot
            .component::<azalea::entity::metadata::ArrowCount>()
            .map_or(0, |c| c.0.clamp(0, 255) as u8),
        stinger_count: bot
            .component::<azalea::entity::metadata::StingerCount>()
            .map_or(0, |c| c.0.clamp(0, 255) as u8),
        passenger: crate::client::tracking::local_vehicle_id().is_some(),
        #[cfg(feature = "skins")]
        on_ground: bot
            .component::<azalea::entity::Physics>()
            .is_ok_and(|p| p.on_ground()),
        health: bot.health().unwrap_or(20.0),
    };
    let mut anims = anim_states().lock().unwrap();
    let anim = anims.entry(LOCAL_ANIM_ID).or_default();
    if attacking {
        anim.swing(prefs.main_hand_left);
    }
    anim.tick(input);
    (anim.clone(), reads)
}

struct TickReads {
    #[cfg(feature = "skins")]
    skin_parts: u8,
    advanced_tooltips: bool,
    fov_previous: f32,
    fov_effects: f32,
    first_person: bool,
}

fn avatar_metadata_trusted() -> bool {
    #[cfg(feature = "multiversion")]
    {
        crate::protocol::entity_metadata_is_native()
    }
    #[cfg(not(feature = "multiversion"))]
    {
        true
    }
}

#[cfg(feature = "skins")]
fn local_skin(bot: &Client, parts: u8) -> crate::client::skins::SkinState {
    let uuid = bot
        .component::<azalea::player::GameProfileComponent>()
        .map(|g| g.0.uuid.as_u128())
        .unwrap_or_default();

    let (refs, default_index) = crate::client::tablist::with_lookup(|tab| tab.skin(uuid));
    crate::client::skins::SkinState {
        refs,
        default_index,
        parts,
    }
}

pub(crate) fn swing_local_player(left_arm: bool, shared: &Arc<SharedMutex>) {
    let snapshot = {
        let mut anims = anim_states().lock().unwrap();
        let anim = anims.entry(LOCAL_ANIM_ID).or_default();
        anim.swing(left_arm);
        anim.clone()
    };
    shared.lock().unwrap().session.local_anim = snapshot;
}

pub(crate) fn held_item(stack: &ItemStack) -> crate::scene::HeldItem {
    use azalea_inventory::components as comp;
    let ItemStack::Present(data) = stack else {
        return crate::scene::HeldItem::default();
    };
    let id = crate::items::stack_id(data);
    crate::scene::HeldItem {
        tint: potion_contents(data).map(|c| c.color()),
        id,
        charged: data
            .get_component::<comp::ChargedProjectiles>()
            .is_some_and(|c| !c.items.is_empty()),
        count: data.count.clamp(0, u8::MAX as i32) as u8,
        map_id: data.get_component::<comp::MapId>().map(|m| m.id),
        layers: None,
        glint: crate::play::inventory_bridge::has_glint(data),
        // A plugin's per-stack tints, else custom model data, trims, a
        // loaded crossbow: the stack's variant.
        variant: crate::modapi::stack_tints(stack)
            .map(|t| std::sync::Arc::from(crate::items::modded::tints_key(id, &t)))
            .or_else(|| crate::play::inventory_bridge::variant_key(data)),
    }
}

pub(crate) fn item_id(stack: &ItemStack) -> Option<&'static str> {
    let ItemStack::Present(data) = stack else {
        return None;
    };
    Some(crate::items::stack_id(data))
}

fn health_display(
    bot: &Client,
    active_effects: &[crate::play::mob_effects::MobEffectInstance],
    armor: u8,
) -> (crate::session::HealthDisplay, bool) {
    use crate::session::{HealthDisplay, HeartKind};
    use azalea::entity::metadata;
    use azalea_core::entity_id::MinecraftEntityId;

    let has = |id: &str| active_effects.iter().any(|e| e.id == id);
    let ticks_frozen = bot
        .component::<metadata::TicksFrozen>()
        .map(|t| t.0)
        .unwrap_or(0);
    let kind = if has("poison") {
        HeartKind::Poisoned
    } else if has("wither") {
        HeartKind::Withered
    } else if ticks_frozen >= crate::play::entity_feed::TICKS_REQUIRED_TO_FREEZE {
        HeartKind::Frozen
    } else {
        HeartKind::Normal
    };

    let local_id = bot.component::<MinecraftEntityId>().map(|id| id.0).ok();
    if let Some(id) = local_id {
        crate::client::tracking::LOCAL_ENTITY_ID.store(id, std::sync::atomic::Ordering::Relaxed);
    }

    let vehicle_id = crate::client::tracking::local_vehicle_id();

    let (max_health, vehicle_max) = {
        let map = crate::client::tracking::max_healths().lock().unwrap();
        (
            local_id
                .and_then(|id| map.get(&id).copied())
                .unwrap_or(crate::session::VANILLA_MAX_HEALTH),
            vehicle_id.and_then(|id| map.get(&id).copied()),
        )
    };
    let saddled = vehicle_id.is_some_and(|id| {
        equipment()
            .lock()
            .unwrap()
            .get(&id)
            .is_some_and(|worn| worn.saddle.is_some())
    });

    let (vehicle, jumpable) = match vehicle_id {
        Some(vehicle_id) => {
            let ecs = bot.ecs.read();
            let entity = ecs
                .get::<azalea::entity::indexing::EntityIdIndex>(bot.entity)
                .and_then(|index| index.get_by_minecraft_entity(MinecraftEntityId(vehicle_id)));
            let health = entity.and_then(|e| ecs.get::<metadata::Health>(e).map(|h| h.0));
            let jumpable = saddled
                && entity.is_some_and(|e| {
                    ecs.get::<azalea::entity::EntityKindComponent>(e)
                        .is_some_and(|k| is_rideable_jumping(**k))
                });
            let max = vehicle_max
                .or(health)
                .unwrap_or(crate::session::VANILLA_MAX_HEALTH);
            (health.map(|h| (h, max)), jumpable)
        }
        None => (None, false),
    };

    (
        HealthDisplay {
            max_health,
            absorption: bot
                .component::<metadata::PlayerAbsorption>()
                .map(|a| a.0)
                .unwrap_or(0.0),
            armor,
            kind,
            regenerating: has("regeneration"),
            hunger_effect: has("hunger"),
            ticks_frozen,
            on_fire: bot.component::<metadata::OnFire>().is_ok_and(|f| f.0),
            vehicle,
        },
        jumpable,
    )
}

fn is_rideable_jumping(kind: azalea_registry::builtin::EntityKind) -> bool {
    use azalea_registry::builtin::EntityKind as K;
    matches!(
        kind,
        K::Horse
            | K::Donkey
            | K::Mule
            | K::SkeletonHorse
            | K::ZombieHorse
            | K::Camel
            | K::Nautilus
            | K::ZombieNautilus
    )
}

fn armor_value(player_slots: &[ItemStack], selected: u8) -> u8 {
    use azalea_core::attribute_modifier_operation::AttributeModifierOperation as Op;
    use azalea_inventory::components as comp;
    use azalea_inventory::default_components::get_default_component;
    use azalea_registry::builtin::{Attribute, ItemKind};
    use comp::EquipmentSlotGroup as Group;

    const WORN: [(usize, Group); 4] = [
        (5, Group::Head),
        (6, Group::Chest),
        (7, Group::Legs),
        (8, Group::Feet),
    ];

    let held = [
        (36 + selected.min(8) as usize, Group::Mainhand),
        (45, Group::Offhand),
    ];
    let slots = WORN.iter().chain(held.iter());

    let mut key = [None; 6];
    let mut explicit = false;
    for (dst, (slot, _)) in key.iter_mut().zip(slots.clone()) {
        if let Some(ItemStack::Present(data)) = player_slots.get(*slot) {
            *dst = Some(data.kind);
            explicit |= data.get_component::<comp::AttributeModifiers>().is_some();
        }
    }

    static ARMOR_CACHE: std::sync::Mutex<([Option<ItemKind>; 6], u8)> =
        std::sync::Mutex::new(([None; 6], 0));
    let mut cache = ARMOR_CACHE.lock().unwrap();
    if !explicit && cache.0 == key {
        return cache.1;
    }

    let admits = |entry: Group, worn: Group| match entry {
        Group::Any => true,
        Group::Armor => matches!(worn, Group::Head | Group::Chest | Group::Legs | Group::Feet),
        Group::Hand => matches!(worn, Group::Mainhand | Group::Offhand),
        other => other == worn,
    };

    let mut total = 0.0f64;
    for (slot, group) in slots {
        let Some(stack @ ItemStack::Present(data)) = player_slots.get(*slot) else {
            continue;
        };
        let modifiers = match stack.get_component::<comp::AttributeModifiers>() {
            Some(own) => own.into_owned(),
            None => match get_default_component::<comp::AttributeModifiers>(data.kind) {
                Some(default) => default,
                None => continue,
            },
        };
        for entry in &modifiers.modifiers {
            if entry.kind == Attribute::Armor
                && entry.modifier.operation == Op::AddValue
                && admits(entry.slot, *group)
            {
                total += entry.modifier.amount;
            }
        }
    }

    let value = total.floor().clamp(0.0, u8::MAX as f64) as u8;
    *cache = (key, value);
    value
}

fn apply_movement(bot: &Client, flags: u8, auto_jump_enabled: bool) {
    let fwd = flags & 1 != 0;
    let back = flags & 2 != 0;
    let left = flags & 4 != 0;
    let right = flags & 8 != 0;
    let jump = flags & 16 != 0;
    let sprint = flags & 32 != 0;
    let sneak = flags & crate::session::MOVE_SNEAK != 0;

    let flying = bot
        .component::<azalea::entity::PlayerAbilities>()
        .is_ok_and(|a| a.flying);

    if let Err(e) = bot.set_crouching(sneak && !flying) {
        note_movement_write("the sneak flag", e);
    }

    let walk_dir = match (fwd, back, left, right) {
        (true, false, false, false) => WalkDirection::Forward,
        (false, true, false, false) => WalkDirection::Backward,
        (false, false, true, false) => WalkDirection::Left,
        (false, false, false, true) => WalkDirection::Right,
        (true, false, true, false) => WalkDirection::ForwardLeft,
        (true, false, false, true) => WalkDirection::ForwardRight,
        (false, true, true, false) => WalkDirection::BackwardLeft,
        (false, true, false, true) => WalkDirection::BackwardRight,
        _ => WalkDirection::None,
    };

    if sprint
        && matches!(
            walk_dir,
            WalkDirection::Forward | WalkDirection::ForwardLeft | WalkDirection::ForwardRight
        )
    {
        bot.sprint(match walk_dir {
            WalkDirection::ForwardLeft => SprintDirection::ForwardLeft,
            WalkDirection::ForwardRight => SprintDirection::ForwardRight,
            _ => SprintDirection::Forward,
        });
    } else {
        bot.walk(walk_dir);
    }

    let (on_ground, horizontal_collision) = {
        let physics = bot.component::<azalea::entity::Physics>();
        let (on_ground, horizontal_collision) = physics
            .as_ref()
            .map(|phys| (phys.on_ground(), phys.horizontal_collision))
            .unwrap_or((false, false));
        (on_ground, horizontal_collision)
    };

    let auto_jump = auto_jump_enabled
        && !jump
        && !flying
        && !sneak
        && walk_dir != WalkDirection::None
        && on_ground
        && horizontal_collision;

    if let Err(e) = bot.set_jumping(jump || auto_jump) {
        note_movement_write("the jump flag", e);
    }
}

#[cfg(test)]
mod slot_cache_tests {
    use super::*;
    use azalea_registry::builtin::ItemKind;

    #[test]
    fn unchanged_slots_keep_their_conversion() {
        let mut cache = SlotCache::default();
        let mut slots = vec![
            ItemStack::from(ItemKind::Stone),
            ItemStack::Empty,
            ItemStack::from(ItemKind::Apple),
        ];
        let first = cache.convert(&slots, None, false);
        assert_eq!(first[0].item, "stone");
        let again = cache.convert(&slots, None, false);
        assert!(
            Arc::ptr_eq(&first, &again),
            "an unchanged menu is the same Arc"
        );

        slots[1] = ItemStack::new(ItemKind::Bread, 3);
        let changed = cache.convert(&slots, None, false);
        assert!(!Arc::ptr_eq(&first, &changed));
        assert_eq!(changed[1].item, "bread");
        assert_eq!(changed[1].count, 3);
        assert_eq!(changed[2].item, "apple");

        // What the conversion reads changing converts everything again.
        let advanced = cache.convert(&slots, None, true);
        assert!(!Arc::ptr_eq(&changed, &advanced));
    }
}
