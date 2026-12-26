//! A mod's particle types: the client has none of their classes, so each
//! draws as one generic particle through its `particles/<name>.json` sprites.

use super::*;

/// One 1.21.1 `level_particles` of a mod's type, spread as vanilla's
/// `ClientPacketListener.handleParticleEvent` spreads any.
pub(super) fn spawn(
    emit: &crate::session::ModdedParticle,
    atlas: &Atlas,
    world: Option<&azalea_world::World>,
    eye: Vec3,
    status: ParticleStatus,
    live: &mut Vec<Particle>,
    rng: &mut JavaRandom,
) {
    // A type with no sprites (`{}`: the mod draws it itself) shows nothing.
    let Some(sheet) = atlas.sheet_index(&emit.name) else {
        return;
    };
    let gate = SpawnGate {
        override_limiter: emit.override_limiter,
        always_show: false,
    };
    let base = Vec3::new(emit.pos[0] as f32, emit.pos[1] as f32, emit.pos[2] as f32);
    let dist = Vec3::from_array(emit.dist);
    let gaussian = |rng: &mut JavaRandom| {
        Vec3::new(
            rng.next_gaussian() as f32,
            rng.next_gaussian() as f32,
            rng.next_gaussian() as f32,
        )
    };
    for _ in 0..emit.count.clamp(1, MAX_EMIT_COUNT) {
        if live.len() >= MAX_LIVE_PARTICLES {
            return;
        }
        // Count 0 gives the spread times speed as one particle's velocity.
        let (pos, arg) = if emit.count == 0 {
            (base, dist * emit.speed)
        } else {
            (base + gaussian(rng) * dist, gaussian(rng) * emit.speed)
        };
        if !passes(gate, status, pos, eye, rng) {
            continue;
        }
        push_recipe(live, world, recipe(sheet, arg, rng), pos, rng);
    }
}

/// Vanilla-like defaults: a little drift on top of the packet's velocity,
/// light gravity, 20-40 ticks, fading, playing its sprites over its life.
fn recipe(sheet: u16, arg: Vec3, rng: &mut JavaRandom) -> Recipe {
    let mut r = base_recipe(Sprite::Animated(sheet), rng);
    let drift = |rng: &mut JavaRandom| (rng.next_f32() * 2.0 - 1.0) * 0.02;
    r.velocity = arg + Vec3::new(drift(rng), drift(rng), drift(rng));
    r.gravity = 0.1;
    r.friction = 0.96;
    r.lifetime = 20 + rng.next_int(21);
    r.size = 0.1 + rng.next_f32() * 0.1;
    r.flags = PHYSICS | TRANSLUCENT | FADE_OUT;
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_generic_recipe_stays_in_its_ranges() {
        let mut rng = JavaRandom::new(7);
        for _ in 0..200 {
            let r = recipe(3, Vec3::new(0.0, 0.5, 0.0), &mut rng);
            assert!((20..=40).contains(&r.lifetime));
            assert!((0.1..=0.2).contains(&r.size));
            assert!((r.velocity.y - 0.5).abs() <= 0.02);
            assert!(matches!(r.sprite, Sprite::Animated(3)));
        }
    }
}
