use std::collections::HashMap;
use std::f32::consts::{FRAC_PI_2, FRAC_PI_4, PI, TAU};

use bevy::asset::RenderAssetUsages;
use bevy::camera::visibility::RenderLayers;
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::prelude::*;

use crate::entities::models::humanoid::armor as armor_mesh;
use crate::entities::render::humanoid::armor as armor_tex;
use crate::entities::{geckolib, geom};
use crate::entities::{refresh_params, refresh_texture};
use crate::items::mesh::Transform as ItemTransform;
use crate::items::model::DisplayContext;
use crate::scene::anim::{AnimSample, ArmPose, Armor, HeldItem};
use crate::scene::entity_material::{EntityMaterial, LightMode, Lit, diffuse_lights};
use crate::scene::item_assets::ItemAssets;

use crate::util::mth::ease::{in_out_expo, in_out_sine, in_quad, out_quart};
use crate::util::mth::{DEG_TO_RAD, RAD_TO_DEG, lerp, progress, rot_lerp_rad};

const DUCK_WALK_ROTATION: f32 = 0.005;

const FLIP_DEGREES: f32 = 90.0;

const AVATAR_SCALE: f32 = 0.937_5;

const MODEL_Y_OFFSET: f32 = -1.501;

const SPYGLASS_ARM_ROT_Y: f32 = 0.261_799_4;

const SPYGLASS_ARM_ROT_X: f32 = 1.919_862_2;

const SPYGLASS_ARM_CROUCH_ROT_X: f32 = 0.261_799_4;

const HIGHEST_SHIELD_BLOCKING_ANGLE: f32 = -1.396_263_4;
const LOWEST_SHIELD_BLOCKING_ANGLE: f32 = 0.436_332_32;

const HORIZONTAL_SHIELD_MOVEMENT_LIMIT: f32 = 0.523_598_8;

const TOOT_HORN_XROT_BASE: f32 = 1.483_529_8;
const TOOT_HORN_YROT_BASE: f32 = 0.523_598_8;

const MAX_CROSSBOW_CHARGE_DURATION: f32 = 25.0;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PosedPart {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub x_rot: f32,
    pub y_rot: f32,
    pub z_rot: f32,
}

impl PosedPart {
    fn at(pivot: [f32; 3]) -> Self {
        Self {
            x: pivot[0],
            y: pivot[1],
            z: pivot[2],
            x_rot: 0.0,
            y_rot: 0.0,
            z_rot: 0.0,
        }
    }

    pub fn transform(&self) -> Transform {
        Transform {
            translation: Vec3::new(self.x, self.y, self.z),
            rotation: Quat::from_rotation_z(self.z_rot)
                * Quat::from_rotation_y(self.y_rot)
                * Quat::from_rotation_x(self.x_rot),
            scale: Vec3::ONE,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pose {
    pub head: PosedPart,
    pub body: PosedPart,
    pub right_arm: PosedPart,
    pub left_arm: PosedPart,
    pub right_leg: PosedPart,
    pub left_leg: PosedPart,
    #[cfg(feature = "skins")]
    pub cape: Quat,
    pub wings: [PosedPart; 2],
}

impl Pose {
    pub fn parts(&self) -> [PosedPart; 6] {
        [
            self.head,
            self.body,
            self.right_arm,
            self.left_arm,
            self.right_leg,
            self.left_leg,
        ]
    }
}

fn quadratic_arm_update(x: f32) -> f32 {
    -65.0 * x + x * x
}

fn pose_blocking_arm(arm: &mut PosedPart, head: &PosedPart, right: bool) {
    arm.x_rot = arm.x_rot * 0.5 - 0.942_477_9
        + head
            .x_rot
            .clamp(HIGHEST_SHIELD_BLOCKING_ANGLE, LOWEST_SHIELD_BLOCKING_ANGLE);
    arm.y_rot = (if right { -30.0 } else { 30.0 }) * DEG_TO_RAD
        + head.y_rot.clamp(
            -HORIZONTAL_SHIELD_MOVEMENT_LIMIT,
            HORIZONTAL_SHIELD_MOVEMENT_LIMIT,
        );
}

fn animate_crossbow_charge(
    holding: &mut PosedPart,
    pulling: &mut PosedPart,
    ticks_using_item: f32,
    holding_in_right_arm: bool,
) {
    let sign = if holding_in_right_arm { 1.0 } else { -1.0 };
    holding.y_rot = -0.8 * sign;
    holding.x_rot = -0.970_796_35;
    pulling.x_rot = holding.x_rot;
    let use_ticks = ticks_using_item.clamp(0.0, MAX_CROSSBOW_CHARGE_DURATION);
    let alpha = use_ticks / MAX_CROSSBOW_CHARGE_DURATION;
    pulling.y_rot = lerp(alpha, 0.4, 0.85) * sign;
    pulling.x_rot = lerp(alpha, pulling.x_rot, -FRAC_PI_2);
}

fn animate_crossbow_hold(
    holding: &mut PosedPart,
    shooting: &mut PosedPart,
    head: &PosedPart,
    holding_in_right_arm: bool,
) {
    let sign = if holding_in_right_arm { 1.0 } else { -1.0 };
    holding.y_rot = -0.3 * sign + head.y_rot;
    shooting.y_rot = 0.6 * sign + head.y_rot;
    holding.x_rot = -FRAC_PI_2 + head.x_rot + 0.1;
    shooting.x_rot = -1.5 + head.x_rot;
}

fn spear_third_person_hand_use(
    arm: &mut PosedPart,
    head: &PosedPart,
    s: &AnimSample,
    holding_in_right_arm: bool,
) {
    let invert = if holding_in_right_arm { 1.0 } else { -1.0 };
    arm.y_rot = -0.1 * invert + head.y_rot;
    arm.x_rot = -FRAC_PI_2 + head.x_rot + 0.8;
    if s.fall_flying || s.swim_amount > 0.0 {
        arm.x_rot -= 0.959_931_1;
    }
    arm.y_rot = DEG_TO_RAD * (RAD_TO_DEG * arm.y_rot).clamp(-60.0, 60.0);
    arm.x_rot = DEG_TO_RAD * (RAD_TO_DEG * arm.x_rot).clamp(-120.0, 30.0);
}

fn pose_arm(
    arm: &mut PosedPart,
    other: &mut PosedPart,
    head: &PosedPart,
    s: &AnimSample,
    right: bool,
) {
    let invert = if right { 1.0 } else { -1.0 };
    match if right {
        s.right_arm_pose
    } else {
        s.left_arm_pose
    } {
        ArmPose::Empty => {
            arm.y_rot = 0.0;
        }
        ArmPose::Item => {
            arm.x_rot = arm.x_rot * 0.5 - 0.314_159_27;
            arm.y_rot = 0.0;
        }
        ArmPose::Block => {
            pose_blocking_arm(arm, head, right);
        }
        ArmPose::BowAndArrow => {
            arm.y_rot = -0.1 * invert + head.y_rot;
            other.y_rot = 0.1 * invert + head.y_rot + 0.4 * invert;
            arm.x_rot = -FRAC_PI_2 + head.x_rot;
            other.x_rot = -FRAC_PI_2 + head.x_rot;
        }
        ArmPose::ThrowTrident => {
            arm.x_rot = arm.x_rot * 0.5 - PI;
            arm.y_rot = 0.0;
        }
        ArmPose::CrossbowCharge => {
            animate_crossbow_charge(arm, other, s.ticks_using_item, right);
        }
        ArmPose::CrossbowHold => {
            animate_crossbow_hold(arm, other, head, right);
        }
        ArmPose::Spyglass => {
            arm.x_rot = (head.x_rot
                - SPYGLASS_ARM_ROT_X
                - if s.crouching {
                    SPYGLASS_ARM_CROUCH_ROT_X
                } else {
                    0.0
                })
            .clamp(-2.4, 3.3);
            arm.y_rot = head.y_rot - SPYGLASS_ARM_ROT_Y * invert;
        }
        ArmPose::TootHorn => {
            arm.x_rot = head.x_rot.clamp(-1.2, 1.2) - TOOT_HORN_XROT_BASE;
            arm.y_rot = head.y_rot - TOOT_HORN_YROT_BASE * invert;
        }
        ArmPose::Brush => {
            arm.x_rot = arm.x_rot * 0.5 - 0.628_318_55;
            arm.y_rot = 0.0;
        }
        ArmPose::Spear => {
            spear_third_person_hand_use(arm, head, s, right);
        }
    }
}

fn bob_model_part(part: &mut PosedPart, age_ticks: f32, scale: f32) {
    part.z_rot += scale * ((age_ticks * 0.09).cos() * 0.05 + 0.05);
    part.x_rot += scale * (age_ticks * 0.067).sin() * 0.05;
}

pub fn pose_humanoid(s: &AnimSample) -> Pose {
    let passenger = s.passenger;
    let mut head = PosedPart::at(PARTS[0].pivot);
    let mut body = PosedPart::at(PARTS[1].pivot);
    let mut right_arm = PosedPart::at(PARTS[2].pivot);
    let mut left_arm = PosedPart::at(PARTS[3].pivot);
    let mut right_leg = PosedPart::at(PARTS[4].pivot);
    let mut left_leg = PosedPart::at(PARTS[5].pivot);

    head.x_rot = s.pitch * DEG_TO_RAD;
    head.y_rot = s.head_yaw * DEG_TO_RAD;
    if s.fall_flying {
        head.x_rot = -FRAC_PI_4;
    } else if s.swim_amount > 0.0 {
        head.x_rot = rot_lerp_rad(s.swim_amount, head.x_rot, -FRAC_PI_4);
    }

    let pos = s.walk_pos;
    let speed = s.walk_speed;
    right_arm.x_rot = (pos * 0.6662 + PI).cos() * 2.0 * speed * 0.5;
    left_arm.x_rot = (pos * 0.6662).cos() * 2.0 * speed * 0.5;
    right_leg.x_rot = (pos * 0.6662).cos() * 1.4 * speed;
    left_leg.x_rot = (pos * 0.6662 + PI).cos() * 1.4 * speed;
    right_leg.y_rot = DUCK_WALK_ROTATION;
    left_leg.y_rot = -DUCK_WALK_ROTATION;
    right_leg.z_rot = DUCK_WALK_ROTATION;
    left_leg.z_rot = -DUCK_WALK_ROTATION;

    if passenger {
        right_arm.x_rot += -0.628_318_55;
        left_arm.x_rot += -0.628_318_55;
        right_leg.x_rot = -1.413_716_7;
        right_leg.y_rot = 0.314_159_27;
        right_leg.z_rot = 0.078_539_82;
        left_leg.x_rot = -1.413_716_7;
        left_leg.y_rot = -0.314_159_27;
        left_leg.z_rot = -0.078_539_82;
    }

    let right_handed = !s.main_arm_left;
    let right_first = if s.using_item {
        (!s.using_offhand) == right_handed
    } else {
        let two_handed = if right_handed {
            s.left_arm_pose.two_handed()
        } else {
            s.right_arm_pose.two_handed()
        };
        right_handed == two_handed
    };
    if right_first {
        pose_arm(&mut right_arm, &mut left_arm, &head, s, true);
        if !s.right_arm_pose.affects_offhand_pose() {
            pose_arm(&mut left_arm, &mut right_arm, &head, s, false);
        }
    } else {
        pose_arm(&mut left_arm, &mut right_arm, &head, s, false);
        if !s.left_arm_pose.affects_offhand_pose() {
            pose_arm(&mut right_arm, &mut left_arm, &head, s, true);
        }
    }

    if s.attack_time > 0.0 {
        body.y_rot = (s.attack_time.sqrt() * TAU).sin() * 0.2;
        if s.attack_left {
            body.y_rot *= -1.0;
        }
        right_arm.z = body.y_rot.sin() * 5.0;
        right_arm.x = -body.y_rot.cos() * 5.0;
        left_arm.z = -body.y_rot.sin() * 5.0;
        left_arm.x = body.y_rot.cos() * 5.0;
        right_arm.y_rot += body.y_rot;
        left_arm.y_rot += body.y_rot;
        left_arm.x_rot += body.y_rot;

        let stab = if s.attack_left {
            s.left_arm_pose
        } else {
            s.right_arm_pose
        } == ArmPose::Spear;
        let body_yaw = body.y_rot;
        if stab {
            right_arm.y_rot -= body_yaw;
            left_arm.y_rot -= body_yaw;
            left_arm.x_rot -= body_yaw;
            let prepare = in_out_sine(progress(s.attack_time, 0.0, 0.05));
            let attack = in_quad(progress(s.attack_time, 0.05, 0.2));
            let retract = in_out_expo(progress(s.attack_time, 0.4, 1.0));
            let arm = if s.attack_left {
                &mut left_arm
            } else {
                &mut right_arm
            };
            arm.x_rot += (90.0 * prepare - 120.0 * attack + 30.0 * retract) * DEG_TO_RAD;
        } else {
            let swing = out_quart(s.attack_time);
            let arc = (swing * PI).sin();
            let aim = (s.attack_time * PI).sin() * -(head.x_rot - 0.7) * 0.75;
            let arm = if s.attack_left {
                &mut left_arm
            } else {
                &mut right_arm
            };
            arm.x_rot -= arc * 1.2 + aim;
            arm.y_rot += body_yaw * 2.0;
            arm.z_rot += (s.attack_time * PI).sin() * -0.4;
        }
    }

    if s.crouching {
        body.x_rot = 0.5;
        right_arm.x_rot += 0.4;
        left_arm.x_rot += 0.4;
        right_leg.z += 4.0;
        left_leg.z += 4.0;
        head.y += 4.2;
        body.y += 3.2;
        left_arm.y += 3.2;
        right_arm.y += 3.2;
    }

    if s.right_arm_pose != ArmPose::Spyglass {
        bob_model_part(&mut right_arm, s.age_ticks, 1.0);
    }
    if s.left_arm_pose != ArmPose::Spyglass {
        bob_model_part(&mut left_arm, s.age_ticks, -1.0);
    }

    if s.swim_amount > 0.0 {
        let swim_pos = pos % 26.0;
        let right_swim =
            if s.right_arm_pose != ArmPose::Spear && (s.attack_left || s.attack_time <= 0.0) {
                s.swim_amount
            } else {
                0.0
            };
        let left_swim =
            if s.left_arm_pose != ArmPose::Spear && (!s.attack_left || s.attack_time <= 0.0) {
                s.swim_amount
            } else {
                0.0
            };
        if !s.using_item {
            let reach = quadratic_arm_update(swim_pos) / quadratic_arm_update(14.0);
            if swim_pos < 14.0 {
                left_arm.x_rot = rot_lerp_rad(left_swim, left_arm.x_rot, 0.0);
                right_arm.x_rot = lerp(right_swim, right_arm.x_rot, 0.0);
                left_arm.y_rot = rot_lerp_rad(left_swim, left_arm.y_rot, PI);
                right_arm.y_rot = lerp(right_swim, right_arm.y_rot, PI);
                left_arm.z_rot = rot_lerp_rad(left_swim, left_arm.z_rot, PI + 1.870_796_4 * reach);
                right_arm.z_rot = lerp(right_swim, right_arm.z_rot, PI - 1.870_796_4 * reach);
            } else if swim_pos < 22.0 {
                let t = (swim_pos - 14.0) / 8.0;
                left_arm.x_rot = rot_lerp_rad(left_swim, left_arm.x_rot, FRAC_PI_2 * t);
                right_arm.x_rot = lerp(right_swim, right_arm.x_rot, FRAC_PI_2 * t);
                left_arm.y_rot = rot_lerp_rad(left_swim, left_arm.y_rot, PI);
                right_arm.y_rot = lerp(right_swim, right_arm.y_rot, PI);
                left_arm.z_rot =
                    rot_lerp_rad(left_swim, left_arm.z_rot, 5.012_389 - 1.870_796_4 * t);
                right_arm.z_rot = lerp(right_swim, right_arm.z_rot, 1.270_796_3 + 1.870_796_4 * t);
            } else if swim_pos < 26.0 {
                let t = (swim_pos - 22.0) / 4.0;
                left_arm.x_rot = rot_lerp_rad(left_swim, left_arm.x_rot, FRAC_PI_2 - FRAC_PI_2 * t);
                right_arm.x_rot = lerp(right_swim, right_arm.x_rot, FRAC_PI_2 - FRAC_PI_2 * t);
                left_arm.y_rot = rot_lerp_rad(left_swim, left_arm.y_rot, PI);
                right_arm.y_rot = lerp(right_swim, right_arm.y_rot, PI);
                left_arm.z_rot = rot_lerp_rad(left_swim, left_arm.z_rot, PI);
                right_arm.z_rot = lerp(right_swim, right_arm.z_rot, PI);
            }
        }
        left_leg.x_rot = lerp(
            s.swim_amount,
            left_leg.x_rot,
            0.3 * (pos * 0.333_333_34 + PI).cos(),
        );
        right_leg.x_rot = lerp(
            s.swim_amount,
            right_leg.x_rot,
            0.3 * (pos * 0.333_333_34).cos(),
        );
    }

    Pose {
        head,
        body,
        right_arm,
        left_arm,
        right_leg,
        left_leg,
        #[cfg(feature = "skins")]
        cape: cape_rotation(s.cape),
        wings: wing_parts(s),
    }
}

fn wing_parts(s: &AnimSample) -> [PosedPart; 2] {
    use crate::entities::models::humanoid::elytra;

    let (left, right) = elytra::wing_angles(s.elytra, s.crouching);
    let part = |x: f32, [y, x_rot, y_rot, z_rot]: [f32; 4]| PosedPart {
        x,
        y,
        z: 2.0,
        x_rot,
        y_rot,
        z_rot,
    };
    [part(5.0, left), part(-5.0, right)]
}

#[cfg(feature = "skins")]
fn cape_rotation(cape: [f32; 3]) -> Quat {
    let [flap, lean, lean2] = cape;
    Quat::from_rotation_y(PI)
        * Quat::from_rotation_y(-PI)
        * Quat::from_rotation_x((6.0 + lean / 2.0 + flap) * DEG_TO_RAD)
        * Quat::from_rotation_z(lean2 / 2.0 * DEG_TO_RAD)
        * Quat::from_rotation_y((180.0 - lean2 / 2.0) * DEG_TO_RAD)
}

pub struct AvatarRoot {
    pub rotation: Quat,
    pub model_offset: Vec3,
    pub world_offset: Vec3,
}

pub fn root_pose(s: &AnimSample) -> AvatarRoot {
    let mut rot = if s.sleeping {
        Quat::IDENTITY
    } else {
        Quat::from_rotation_y((180.0 - s.body_yaw).to_radians())
    };
    let mut offset = Vec3::ZERO;

    if s.sleeping {
        let angle = match s.bed_orientation {
            Some(crate::direction::Direction::South) => 90.0,
            Some(crate::direction::Direction::West) => 0.0,
            Some(crate::direction::Direction::North) => 270.0,
            Some(crate::direction::Direction::East) => 180.0,
            _ => s.body_yaw,
        };
        rot *= Quat::from_rotation_y(angle.to_radians())
            * Quat::from_rotation_z(FLIP_DEGREES.to_radians())
            * Quat::from_rotation_y(270.0_f32.to_radians());
        let mut world_offset = Vec3::ZERO;
        if let Some(dir) = s.bed_orientation {
            let head_offset = crate::app::systems::eye_height(false) - 0.1;
            world_offset = Vec3::new(
                -dir.step_x() * head_offset,
                0.0,
                -dir.step_z() * head_offset,
            );
        }
        return AvatarRoot {
            rotation: rot,
            model_offset: Vec3::ZERO,
            world_offset,
        };
    }

    if s.death_time > 0.0 {
        let fall = (((s.death_time - 1.0) / 20.0 * 1.6).max(0.0))
            .sqrt()
            .min(1.0);
        rot *= Quat::from_rotation_z((fall * FLIP_DEGREES).to_radians());
    } else if s.spin_attack {
        rot *= Quat::from_rotation_x((-90.0 - s.pitch).to_radians());
        rot *= Quat::from_rotation_y((s.age_ticks * -75.0).to_radians());
    }

    if s.fall_flying {
        if !s.spin_attack {
            rot *= Quat::from_rotation_x((-90.0 - s.pitch).to_radians());
        }
    } else if s.swim_amount > 0.0 {
        rot *= Quat::from_rotation_x(lerp(s.swim_amount, 0.0, -90.0 - s.pitch).to_radians());
        if s.visually_swimming {
            offset = Vec3::new(0.0, -1.0, 0.3);
        }
    }

    AvatarRoot {
        rotation: rot,
        model_offset: offset,
        world_offset: Vec3::ZERO,
    }
}

const MODEL_UNITS_PER_BLOCK: f32 = 16.0;

fn held_item_transform(t: &ItemTransform, left_hand: bool) -> Transform {
    let hand_rot = Quat::from_rotation_x(-FRAC_PI_2) * Quat::from_rotation_y(PI);
    let hand_off = Vec3::new(if left_hand { -1.0 } else { 1.0 }, 2.0, -10.0);

    let (tx, ry, rz) = if left_hand {
        (-t.translation[0], -t.rotation[1], -t.rotation[2])
    } else {
        (t.translation[0], t.rotation[1], t.rotation[2])
    };
    let disp_rot = Quat::from_rotation_x(t.rotation[0] * DEG_TO_RAD)
        * Quat::from_rotation_y(ry * DEG_TO_RAD)
        * Quat::from_rotation_z(rz * DEG_TO_RAD);
    let disp_off = Vec3::new(tx, t.translation[1], t.translation[2]) * MODEL_UNITS_PER_BLOCK;
    let scale = Vec3::from(t.scale);
    let centre = disp_rot * (scale * -0.5) * MODEL_UNITS_PER_BLOCK;

    Transform {
        translation: hand_rot * (hand_off + disp_off + centre),
        rotation: hand_rot * disp_rot,
        scale: scale * MODEL_UNITS_PER_BLOCK,
    }
}

fn held_context(left_hand: bool) -> DisplayContext {
    if left_hand {
        DisplayContext::ThirdPersonLeftHand
    } else {
        DisplayContext::ThirdPersonRightHand
    }
}

fn display_transform(gpu: &crate::scene::item_assets::ItemGpu, left_hand: bool) -> ItemTransform {
    gpu.for_context(held_context(left_hand))
}

#[derive(Clone, Copy)]
struct PartDef {
    name: &'static str,
    tex: [f32; 2],
    origin: [f32; 3],
    size: [f32; 3],
    grow: f32,
    pivot: [f32; 3],
    parent: Option<usize>,
}

const PARTS: [PartDef; 12] = [
    PartDef {
        name: "head",
        tex: [0.0, 0.0],
        origin: [-4.0, -8.0, -4.0],
        size: [8.0, 8.0, 8.0],
        grow: 0.0,
        pivot: [0.0, 0.0, 0.0],
        parent: None,
    },
    PartDef {
        name: "body",
        tex: [16.0, 16.0],
        origin: [-4.0, 0.0, -2.0],
        size: [8.0, 12.0, 4.0],
        grow: 0.0,
        pivot: [0.0, 0.0, 0.0],
        parent: None,
    },
    PartDef {
        name: "right_arm",
        tex: [40.0, 16.0],
        origin: [-3.0, -2.0, -2.0],
        size: [4.0, 12.0, 4.0],
        grow: 0.0,
        pivot: [-5.0, 2.0, 0.0],
        parent: None,
    },
    PartDef {
        name: "left_arm",
        tex: [32.0, 48.0],
        origin: [-1.0, -2.0, -2.0],
        size: [4.0, 12.0, 4.0],
        grow: 0.0,
        pivot: [5.0, 2.0, 0.0],
        parent: None,
    },
    PartDef {
        name: "right_leg",
        tex: [0.0, 16.0],
        origin: [-2.0, 0.0, -2.0],
        size: [4.0, 12.0, 4.0],
        grow: 0.0,
        pivot: [-1.9, 12.0, 0.0],
        parent: None,
    },
    PartDef {
        name: "left_leg",
        tex: [16.0, 48.0],
        origin: [-2.0, 0.0, -2.0],
        size: [4.0, 12.0, 4.0],
        grow: 0.0,
        pivot: [1.9, 12.0, 0.0],
        parent: None,
    },
    PartDef {
        name: "hat",
        tex: [32.0, 0.0],
        origin: [-4.0, -8.0, -4.0],
        size: [8.0, 8.0, 8.0],
        grow: 0.5,
        pivot: [0.0, 0.0, 0.0],
        parent: Some(0),
    },
    PartDef {
        name: "jacket",
        tex: [16.0, 32.0],
        origin: [-4.0, 0.0, -2.0],
        size: [8.0, 12.0, 4.0],
        grow: 0.25,
        pivot: [0.0, 0.0, 0.0],
        parent: Some(1),
    },
    PartDef {
        name: "right_sleeve",
        tex: [40.0, 32.0],
        origin: [-3.0, -2.0, -2.0],
        size: [4.0, 12.0, 4.0],
        grow: 0.25,
        pivot: [0.0, 0.0, 0.0],
        parent: Some(2),
    },
    PartDef {
        name: "left_sleeve",
        tex: [48.0, 48.0],
        origin: [-1.0, -2.0, -2.0],
        size: [4.0, 12.0, 4.0],
        grow: 0.25,
        pivot: [0.0, 0.0, 0.0],
        parent: Some(3),
    },
    PartDef {
        name: "right_pants",
        tex: [0.0, 32.0],
        origin: [-2.0, 0.0, -2.0],
        size: [4.0, 12.0, 4.0],
        grow: 0.25,
        pivot: [0.0, 0.0, 0.0],
        parent: Some(4),
    },
    PartDef {
        name: "left_pants",
        tex: [0.0, 48.0],
        origin: [-2.0, 0.0, -2.0],
        size: [4.0, 12.0, 4.0],
        grow: 0.25,
        pivot: [0.0, 0.0, 0.0],
        parent: Some(5),
    },
];

#[cfg(feature = "skins")]
const SLIM_ARMS: [(usize, [f32; 3], [f32; 3]); 4] = [
    (2, [-2.0, -2.0, -2.0], [3.0, 12.0, 4.0]),
    (3, [-1.0, -2.0, -2.0], [3.0, 12.0, 4.0]),
    (8, [-2.0, -2.0, -2.0], [3.0, 12.0, 4.0]),
    (9, [-1.0, -2.0, -2.0], [3.0, 12.0, 4.0]),
];

#[cfg(feature = "skins")]
const CAPE: PartDef = PartDef {
    name: "cape",
    tex: [0.0, 0.0],
    origin: [-5.0, 0.0, -1.0],
    size: [10.0, 16.0, 1.0],
    grow: 0.0,
    pivot: [0.0, 0.0, 2.0],
    parent: Some(1),
};

fn box_mesh(def: &PartDef) -> Mesh {
    box_mesh_on(crate::scene::skin::SKIN_SHEET, def)
}

fn box_mesh_on(sheet: [f32; 2], def: &PartDef) -> Mesh {
    crate::scene::skin::box_mesh(
        sheet,
        def.tex,
        def.origin,
        def.size,
        def.grow,
        1.0,
        Some([1.0; 4]),
    )
}

#[cfg(feature = "skins")]
fn slim_meshes(wide: &[Handle<Mesh>], meshes: &mut Assets<Mesh>) -> Vec<Handle<Mesh>> {
    let mut slim = wide.to_vec();
    for (index, origin, size) in SLIM_ARMS {
        let def = PartDef {
            origin,
            size,
            ..PARTS[index]
        };
        slim[index] = meshes.add(box_mesh(&def));
    }
    slim
}

const ARMOR_LAYERS: [fn() -> geom::LayerDef; 4] = [
    armor_mesh::humanoid_helmet,
    armor_mesh::humanoid_chestplate,
    armor_mesh::humanoid_leggings,
    armor_mesh::humanoid_boots,
];

const ARMOR_PARTS: [(&str, usize); 7] = [
    ("head", 0),
    ("hat", 0),
    ("body", 1),
    ("right_arm", 2),
    ("left_arm", 3),
    ("right_leg", 4),
    ("left_leg", 5),
];

/// How many arrows, and how many stingers, a player shows stuck in them at
/// most.
const STUCK_POOL: usize = 12;

const STUCK_TEXTURES: [&str; 2] = ["entity/projectiles/arrow", "entity/bee/bee_stinger"];

/// `BeeStingerModel`: two crossed planes.
fn stinger_layer() -> geom::LayerDef {
    use crate::entities::geom::{CubeList, LayerDef, MeshDef, PartPose};
    let mut mesh = MeshDef::new();
    {
        let root = mesh.root();
        let cross = CubeList::new()
            .tex_offs(0, 0)
            .add_box(-1.0, -0.5, 0.0, 2.0, 1.0, 0.0);
        root.child(
            "cross_1",
            cross.clone(),
            PartPose::rotation(FRAC_PI_4, 0.0, 0.0),
        );
        root.child(
            "cross_2",
            cross,
            PartPose::rotation(PI * 3.0 / 4.0, 0.0, 0.0),
        );
    }
    LayerDef::create(mesh, 16, 16)
}

/// A whole model at rest as one mesh, in model units (sixteenths), to hang
/// on a rig part.
fn bake_whole(layer: geom::LayerDef, meshes: &mut Assets<Mesh>) -> Handle<Mesh> {
    let baked = geom::bake(&layer);
    let mut posed = Vec::new();
    baked.pose_parts(&baked.rest_pose(), Mat4::IDENTITY, &mut posed);
    let (mut positions, mut normals, mut uvs, mut indices) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for (part, pose) in baked.parts.iter().zip(&posed) {
        let Some(arrays) = part.arrays() else {
            continue;
        };
        let base = positions.len() as u32;
        for (p, n) in arrays.positions.iter().zip(arrays.normals) {
            positions.push((pose.mat.transform_point3(Vec3::from(*p)) * 16.0).to_array());
            normals.push(
                pose.mat
                    .transform_vector3(Vec3::from(*n))
                    .normalize_or_zero()
                    .to_array(),
            );
        }
        uvs.extend_from_slice(arrays.uvs);
        indices.extend(arrays.indices.iter().map(|i| i + base));
    }
    let colors = vec![[1.0f32; 4]; positions.len()];
    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    );
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
    mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, colors);
    mesh.insert_indices(Indices::U32(indices));
    meshes.add(mesh)
}

/// `PlayerModel.bodyParts` (head, body, left arm, right arm, left leg, right
/// leg) as this rig's part indices.
const STUCK_BODY_PARTS: [usize; 6] = [0, 1, 3, 2, 5, 4];

/// `StuckInBodyLayer.submit`: where each of `count` arrows (or, `on_surface`,
/// stingers) sits, seeded by the player's id: a body part, a point in its
/// box (stingers snap to a face), and a turn pointing out from the middle.
fn stuck_placements(seed: i32, count: usize, on_surface: bool) -> Vec<(usize, Transform)> {
    let mut random = crate::util::javarandom::JavaRandom::new(seed as i64);
    let snap = |v: f32| if v > 0.5 { 1.0 } else { 0.5 };
    (0..count)
        .map(|_| {
            let part = STUCK_BODY_PARTS[random.next_int(6) as usize];
            // `getRandomCube`: a player's parts have the one cube each.
            random.next_int(1);
            let (mut mx, mut my, mut mz) =
                (random.next_f32(), random.next_f32(), random.next_f32());
            if on_surface {
                match random.next_int(3) {
                    0 => mx = snap(mx),
                    1 => my = snap(my),
                    _ => mz = snap(mz),
                }
            }
            let def = &PARTS[part];
            let at = Vec3::new(
                def.origin[0] + mx * def.size[0],
                def.origin[1] + my * def.size[1],
                def.origin[2] + mz * def.size[2],
            );
            let (dx, dy, dz) = (-(mx * 2.0 - 1.0), -(my * 2.0 - 1.0), -(mz * 2.0 - 1.0));
            let y_rot = dx.atan2(dz).to_degrees();
            let x_rot = dy.atan2((dx * dx + dz * dz).sqrt()).to_degrees();
            let rotation = Quat::from_rotation_y((y_rot - 90.0).to_radians())
                * Quat::from_rotation_z(x_rot.to_radians());
            (
                part,
                Transform::from_translation(at).with_rotation(rotation),
            )
        })
        .collect()
}

fn bake_wings(meshes: &mut Assets<Mesh>) -> [Handle<Mesh>; 2] {
    let baked = geom::bake(&crate::entities::models::humanoid::elytra::layer());
    ["left_wing", "right_wing"].map(|name| {
        let mesh = baked
            .find(name)
            .and_then(|id| baked.parts[id].mesh.as_ref())
            .cloned();
        let Some(mut mesh) = mesh else {
            return meshes.add(Mesh::new(
                PrimitiveTopology::TriangleList,
                RenderAssetUsages::default(),
            ));
        };
        mesh.asset_usage = RenderAssetUsages::default();
        if let Some(bevy::mesh::VertexAttributeValues::Float32x3(positions)) =
            mesh.attribute_mut(Mesh::ATTRIBUTE_POSITION)
        {
            for p in positions.iter_mut() {
                *p = [p[0] * 16.0, p[1] * 16.0, p[2] * 16.0];
            }
        }
        meshes.add(mesh)
    })
}

const CHEST_SLOT: usize = 1;

const ARMOR_SLOT_NAMES: [&str; 4] = ["helmet", "chestplate", "leggings", "boots"];

/// The rig parts (`ARMOR_PARTS` indices) each slot's GeckoLib bones follow.
const GEO_PARTS: [&[usize]; 4] = [&[0], &[1, 2, 3], &[4, 5], &[4, 5]];

struct ArmorMesh {
    part: usize,
    mesh: Handle<Mesh>,
}

fn bake_armor(layer: geom::LayerDef, meshes: &mut Assets<Mesh>) -> Vec<ArmorMesh> {
    let baked = geom::bake(&layer);
    let mut out = Vec::new();
    for (name, part) in ARMOR_PARTS {
        let Some(mesh) = baked
            .find(name)
            .and_then(|id| baked.parts[id].mesh.as_ref())
        else {
            continue;
        };
        let mut mesh = mesh.clone();
        mesh.asset_usage = RenderAssetUsages::default();
        if let Some(bevy::mesh::VertexAttributeValues::Float32x3(positions)) =
            mesh.attribute_mut(Mesh::ATTRIBUTE_POSITION)
        {
            for p in positions.iter_mut() {
                *p = [p[0] * 16.0, p[1] * 16.0, p[2] * 16.0];
            }
        }
        out.push(ArmorMesh {
            part,
            mesh: meshes.add(mesh),
        });
    }
    out
}

fn armor_texture(
    slot: usize,
    item: &str,
    trim: Option<armor_tex::Trim>,
    dye: Option<u32>,
) -> String {
    armor_tex::armor_slot_texture(slot, Some(item), trim, dye)
}

/// GeckoLib armour meshes by (package generation, slot, item): its
/// texture and `(rig part, mesh)`s; `None` when it can't be drawn.
type GeoArmor = HashMap<(u32, usize, &'static str), Option<(String, Vec<(usize, Handle<Mesh>)>)>>;

#[derive(Resource, Default)]
struct ArmorTextures(crate::entities::TextureCache, GeoArmor);

impl ArmorTextures {
    /// Each slot's material holds its own handle, so nothing else to drop.
    fn get(&mut self, path: &str, images: &mut Assets<Image>) -> Option<Handle<Image>> {
        self.0.get(path, images, |_| {})
    }
}

#[derive(Resource)]
struct PlayerModelAssets {
    meshes: Vec<Handle<Mesh>>,
    #[cfg(feature = "skins")]
    slim: Vec<Handle<Mesh>>,
    #[cfg(feature = "skins")]
    cape: Handle<Mesh>,
    wings: [Handle<Mesh>; 2],
    /// An arrow and a bee stinger, for those stuck in players.
    stuck_meshes: [Handle<Mesh>; 2],
    skin: Handle<Image>,
    no_item: Handle<Mesh>,
    armor: [Vec<ArmorMesh>; 4],
}

#[derive(Component)]
struct RigRoot;

#[derive(Component)]
struct RigFlip;

#[derive(Component)]
struct RigPart;

#[derive(Component)]
struct RigArmor;

#[derive(Component)]
struct HeldItemNode {
    shown: HeldItem,
    blocking: bool,
}

#[cfg(feature = "skins")]
const PART_BODY: usize = 1;
const PART_RIGHT_ARM: usize = 2;
const PART_LEFT_ARM: usize = 3;
#[cfg(feature = "skins")]
const PART_RIGHT_SLEEVE: usize = 8;
#[cfg(feature = "skins")]
const PART_LEFT_SLEEVE: usize = 9;
#[cfg(feature = "skins")]
const FIRST_OVERLAY: usize = 6;

struct ArmorSlotRig {
    boxes: Vec<Entity>,
    /// GeckoLib pieces' nodes, `(rig part, node)`, meshed when worn.
    geo: Vec<(usize, Entity)>,
    /// The GeckoLib package generation its pieces were meshed for.
    generation: u32,
    material: Handle<EntityMaterial>,
    worn: Option<&'static str>,
    trim: Option<armor_tex::Trim>,
    dye: Option<u32>,
    glint: bool,
}

struct HeldRig {
    node: Entity,
    material: Handle<EntityMaterial>,
    /// Whether its material draws the glint, as the held item's own.
    glint: bool,
}

#[cfg(feature = "skins")]
struct CapeRig {
    node: Entity,
    material: Handle<EntityMaterial>,
    ready: bool,
    offset: Vec3,
}

struct WingsRig {
    nodes: [Entity; 2],
    material: Handle<EntityMaterial>,
    worn: Option<(Option<&'static str>, u32)>,
}

struct Rig {
    id: Option<i32>,
    root: Entity,
    flip: Entity,
    parts: [Entity; 6],
    #[cfg(feature = "skins")]
    overlays: [Entity; 6],
    held: [HeldRig; 2],
    base: Handle<EntityMaterial>,
    overlay: Handle<EntityMaterial>,
    armor: [ArmorSlotRig; 4],
    lit: Lit,
    #[cfg(feature = "skins")]
    cape: CapeRig,
    wings: WingsRig,
    /// Arrow nodes then stinger nodes, `STUCK_POOL` each, and their two
    /// materials.
    stuck: Vec<Entity>,
    stuck_materials: [Handle<EntityMaterial>; 2],
    #[cfg(feature = "skins")]
    worn: crate::client::skins::SkinState,
    #[cfg(feature = "skins")]
    seen_textures: u32,
}

#[derive(Resource, Default)]
pub(crate) struct PlayerRigs {
    entries: Vec<Rig>,
    local: Option<Rig>,
    /// The local player again, for the inventory to show.
    figure: Option<Rig>,
    scratch: SlotScratch,
}

#[derive(Default)]
struct SlotScratch {
    slot_of: HashMap<i32, usize>,
    taken: Vec<bool>,
    assign: Vec<Option<usize>>,
    unmatched: Vec<usize>,
    free: Vec<usize>,
}

const POOL_SLACK: usize = 4;

pub struct PlayerModelPlugin;

impl Plugin for PlayerModelPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<PlayerRigs>()
            .init_resource::<ArmorTextures>()
            .add_systems(
                Update,
                setup_player_model.run_if(resource_added::<crate::app::systems::AssetsReady>),
            )
            .add_systems(
                Update,
                sync_player_models
                    .after(crate::app::frame_view::FrameViewSystems)
                    .run_if(in_state(crate::app::AppState::InGame)),
            );

        #[cfg(feature = "skins")]
        app.init_resource::<crate::scene::skin::SkinTextures>()
            .add_systems(Update, crate::scene::skin::upload_skins);
    }
}

fn setup_player_model(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut images: ResMut<Assets<Image>>,
    mut materials: ResMut<Assets<EntityMaterial>>,
    mut rigs: ResMut<PlayerRigs>,
) {
    let Some(skin) = crate::scene::skin::load_default_skin(&mut images, "player model") else {
        return;
    };

    let mut empty = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    );
    empty.insert_attribute(Mesh::ATTRIBUTE_POSITION, Vec::<[f32; 3]>::new());
    empty.insert_attribute(Mesh::ATTRIBUTE_NORMAL, Vec::<[f32; 3]>::new());
    empty.insert_attribute(Mesh::ATTRIBUTE_UV_0, Vec::<[f32; 2]>::new());
    empty.insert_attribute(Mesh::ATTRIBUTE_COLOR, Vec::<[f32; 4]>::new());
    empty.insert_indices(Indices::U32(Vec::new()));

    let wide: Vec<Handle<Mesh>> = PARTS.iter().map(|def| meshes.add(box_mesh(def))).collect();
    let assets = PlayerModelAssets {
        #[cfg(feature = "skins")]
        slim: slim_meshes(&wide, &mut meshes),
        #[cfg(feature = "skins")]
        cape: meshes.add(box_mesh_on(crate::scene::skin::CAPE_SHEET, &CAPE)),
        wings: bake_wings(&mut meshes),
        stuck_meshes: [
            bake_whole(
                crate::entities::models::objects::projectile::arrow_layer(),
                &mut meshes,
            ),
            bake_whole(stinger_layer(), &mut meshes),
        ],
        meshes: wide,
        skin,
        no_item: meshes.add(empty),
        armor: ARMOR_LAYERS.map(|layer| bake_armor(layer(), &mut meshes)),
    };

    let local = spawn_rig(
        &mut commands,
        &assets,
        &mut materials,
        RenderLayers::default(),
    );
    commands.entity(local.root).insert(LocalRigRoot);
    rigs.local = Some(local);
    rigs.figure = Some(spawn_rig(
        &mut commands,
        &assets,
        &mut materials,
        RenderLayers::layer(crate::client::view::FIGURE_LAYER),
    ));
    commands.insert_resource(assets);
}

/// Spawns a player rig whose meshes draw on `layers`: the world's for the
/// players in it, the inventory figure's for the copy the inventory shows.
fn spawn_rig(
    commands: &mut Commands,
    assets: &PlayerModelAssets,
    materials: &mut Assets<EntityMaterial>,
    layers: RenderLayers,
) -> Rig {
    let lit = Lit::full_bright();
    let skin_material = |materials: &mut Assets<EntityMaterial>| {
        materials.add(EntityMaterial::new(
            Some(assets.skin.clone()),
            LightMode::Cardinal,
            crate::draw::Alpha::Mask(0.1),
            0.1,
            lit,
            0,
        ))
    };
    let base = skin_material(materials);
    let overlay = skin_material(materials);
    let held_materials = [(); 2].map(|_| {
        materials.add(EntityMaterial::new(
            None,
            LightMode::Flat,
            crate::draw::Alpha::Mask(0.1),
            0.1,
            lit,
            0,
        ))
    });

    let root = commands
        .spawn((
            Transform::default(),
            Visibility::Hidden,
            RigRoot,
            Name::new("player_model"),
        ))
        .id();

    let s = AVATAR_SCALE / 16.0;
    let flip = commands
        .spawn((
            Transform {
                translation: Vec3::new(0.0, -AVATAR_SCALE * MODEL_Y_OFFSET, 0.0),
                rotation: Quat::IDENTITY,
                scale: Vec3::new(-s, -s, s),
            },
            Visibility::Inherited,
            RigFlip,
            Name::new("model_root"),
        ))
        .id();
    commands.entity(root).add_child(flip);

    let mut entities = Vec::with_capacity(PARTS.len());
    for (i, def) in PARTS.iter().enumerate() {
        let entity = commands
            .spawn((
                Mesh3d(assets.meshes[i].clone()),
                crate::draw::Material3d(if def.parent.is_some() {
                    overlay.clone()
                } else {
                    base.clone()
                }),
                Transform::from_translation(Vec3::from(def.pivot)),
                Visibility::Inherited,
                RigPart,
                layers.clone(),
                Name::new(def.name),
            ))
            .id();
        let parent = match def.parent {
            Some(p) => entities[p],
            None => flip,
        };
        commands.entity(parent).add_child(entity);
        entities.push(entity);
    }

    let held = [(PART_RIGHT_ARM, 0usize), (PART_LEFT_ARM, 1)].map(|(arm, hand)| {
        let material = held_materials[hand].clone();
        let entity = commands
            .spawn((
                Mesh3d(assets.no_item.clone()),
                crate::draw::Material3d(material.clone()),
                Transform::default(),
                Visibility::Hidden,
                HeldItemNode {
                    shown: HeldItem::default(),
                    blocking: false,
                },
                layers.clone(),
                Name::new(if arm == PART_RIGHT_ARM {
                    "right_hand_item"
                } else {
                    "left_hand_item"
                }),
            ))
            .id();
        commands.entity(entities[arm]).add_child(entity);
        HeldRig {
            node: entity,
            material,
            glint: false,
        }
    });

    #[cfg(feature = "skins")]
    let cape_material = materials.add(EntityMaterial::new(
        None,
        LightMode::Cardinal,
        crate::draw::Alpha::Mask(0.1),
        0.1,
        lit,
        0,
    ));
    #[cfg(feature = "skins")]
    let cape = {
        let entity = commands
            .spawn((
                Mesh3d(assets.cape.clone()),
                crate::draw::Material3d(cape_material.clone()),
                Transform::from_translation(Vec3::from(CAPE.pivot)),
                Visibility::Hidden,
                RigPart,
                layers.clone(),
                Name::new(CAPE.name),
            ))
            .id();
        commands.entity(entities[PART_BODY]).add_child(entity);
        CapeRig {
            node: entity,
            material: cape_material,
            ready: false,
            offset: Vec3::ZERO,
        }
    };

    let wings_material = materials.add(EntityMaterial::new(
        None,
        LightMode::Cardinal,
        crate::draw::Alpha::Mask(0.1),
        0.1,
        lit,
        0,
    ));
    let wings = [0usize, 1].map(|i| {
        let entity = commands
            .spawn((
                Mesh3d(assets.wings[i].clone()),
                crate::draw::Material3d(wings_material.clone()),
                Transform::default(),
                Visibility::Hidden,
                RigPart,
                layers.clone(),
                Name::new(if i == 0 { "left_wing" } else { "right_wing" }),
            ))
            .id();
        commands.entity(flip).add_child(entity);
        entity
    });

    let armor_materials = [(); 4].map(|_| {
        materials.add(EntityMaterial::new(
            None,
            LightMode::Cardinal,
            crate::draw::Alpha::Mask(0.1),
            0.1,
            lit,
            0,
        ))
    });
    let armor = std::array::from_fn(|slot| ArmorSlotRig {
        boxes: assets.armor[slot]
            .iter()
            .map(|piece| {
                let entity = commands
                    .spawn((
                        Mesh3d(piece.mesh.clone()),
                        crate::draw::Material3d(armor_materials[slot].clone()),
                        Transform::default(),
                        Visibility::Hidden,
                        RigArmor,
                        layers.clone(),
                        Name::new(ARMOR_SLOT_NAMES[slot]),
                    ))
                    .id();
                commands.entity(entities[piece.part]).add_child(entity);
                entity
            })
            .collect(),
        geo: GEO_PARTS[slot]
            .iter()
            .map(|&part| {
                let entity = commands
                    .spawn((
                        Mesh3d(assets.no_item.clone()),
                        crate::draw::Material3d(armor_materials[slot].clone()),
                        Transform::default(),
                        Visibility::Hidden,
                        RigArmor,
                        layers.clone(),
                        Name::new(ARMOR_SLOT_NAMES[slot]),
                    ))
                    .id();
                commands.entity(entities[part]).add_child(entity);
                (part, entity)
            })
            .collect(),
        material: armor_materials[slot].clone(),
        generation: 0,
        worn: None,
        trim: None,
        dye: None,
        glint: false,
    });

    let stuck_materials = [(); 2].map(|_| {
        materials.add(EntityMaterial::new(
            None,
            LightMode::Cardinal,
            crate::draw::Alpha::Mask(0.1),
            0.1,
            lit,
            0,
        ))
    });
    let stuck = (0..STUCK_POOL * 2)
        .map(|i| {
            let kind = i / STUCK_POOL;
            let entity = commands
                .spawn((
                    Mesh3d(assets.stuck_meshes[kind].clone()),
                    crate::draw::Material3d(stuck_materials[kind].clone()),
                    Transform::default(),
                    Visibility::Hidden,
                    RigPart,
                    layers.clone(),
                    Name::new(if kind == 0 {
                        "stuck_arrow"
                    } else {
                        "stuck_stinger"
                    }),
                ))
                .id();
            commands.entity(flip).add_child(entity);
            entity
        })
        .collect();

    Rig {
        id: None,
        root,
        flip,
        parts: [
            entities[0],
            entities[1],
            entities[2],
            entities[3],
            entities[4],
            entities[5],
        ],
        #[cfg(feature = "skins")]
        overlays: [
            entities[6],
            entities[7],
            entities[8],
            entities[9],
            entities[10],
            entities[11],
        ],
        held,
        base,
        overlay,
        armor,
        lit,
        #[cfg(feature = "skins")]
        cape,
        wings: WingsRig {
            nodes: wings,
            material: wings_material,
            worn: None,
        },
        stuck,
        stuck_materials,
        #[cfg(feature = "skins")]
        worn: crate::client::skins::SkinState {
            parts: u8::MAX,
            default_index: (crate::gui::tablist::DEFAULT_SKINS.len() / 2) as u8,
            ..Default::default()
        },
        #[cfg(feature = "skins")]
        seen_textures: 0,
    }
}

type RootQuery<'w, 's> = Query<
    'w,
    's,
    (&'static mut Transform, &'static mut Visibility),
    (With<RigRoot>, Without<HeldItemNode>),
>;

type FlipQuery<'w, 's> =
    Query<'w, 's, &'static mut Transform, (With<RigFlip>, Without<RigRoot>, Without<HeldItemNode>)>;

type PartQuery<'w, 's> = Query<
    'w,
    's,
    &'static mut Transform,
    (
        With<RigPart>,
        Without<RigRoot>,
        Without<RigFlip>,
        Without<HeldItemNode>,
    ),
>;

type HeldQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static mut Transform,
        &'static mut Visibility,
        &'static mut Mesh3d,
        &'static mut HeldItemNode,
    ),
    (Without<RigRoot>, Without<RigFlip>, Without<RigPart>),
>;

type ArmorQuery<'w, 's> = Query<
    'w,
    's,
    (&'static mut Visibility, &'static mut Mesh3d),
    (With<RigArmor>, Without<RigRoot>, Without<HeldItemNode>),
>;

type RigQueries<'w, 's> = (
    RootQuery<'w, 's>,
    FlipQuery<'w, 's>,
    PartQuery<'w, 's>,
    HeldQuery<'w, 's>,
    ArmorQuery<'w, 's>,
    LayerQuery<'w, 's>,
);

type LayerQuery<'w, 's> = Query<
    'w,
    's,
    (&'static mut Visibility, &'static mut Mesh3d),
    (
        With<RigPart>,
        Without<RigArmor>,
        Without<RigRoot>,
        Without<HeldItemNode>,
    ),
>;

struct ItemCtx<'a> {
    assets: &'a mut ItemAssets,
    meshes: &'a mut Assets<Mesh>,
    images: &'a mut Assets<Image>,
    materials: &'a mut Assets<crate::draw::SimpleMaterial>,
    entity_materials: &'a mut Assets<EntityMaterial>,
    no_item: Handle<Mesh>,
    armor_textures: &'a mut ArmorTextures,
    /// Players with a fishing bobber out, whose rods show cast; the local
    /// player's rigs have no id and go by `local_id`.
    casters: Vec<i32>,
    local_id: i32,
    #[cfg(feature = "skins")]
    skins: &'a mut crate::scene::skin::SkinTextures,
    #[cfg(feature = "skins")]
    model: &'a PlayerModelAssets,
}

#[derive(Clone, Default)]
struct WornSkin {
    #[cfg(feature = "skins")]
    state: crate::client::skins::SkinState,
}

fn sync_player_models(
    view: Res<crate::app::frame_view::FrameView>,
    freecam: Res<crate::app::input::FreecamState>,
    third_person: Res<crate::app::input::ThirdPersonState>,
    assets: Option<Res<PlayerModelAssets>>,
    mut rigs: ResMut<PlayerRigs>,
    mut commands: Commands,
    mut queries: RigQueries,
    mut item_assets: ResMut<ItemAssets>,
    mut item_meshes: ResMut<Assets<Mesh>>,
    mut item_images: ResMut<Assets<Image>>,
    mut item_materials: ResMut<Assets<crate::draw::SimpleMaterial>>,
    mut entity_materials: ResMut<Assets<EntityMaterial>>,
    mut armor_textures: ResMut<ArmorTextures>,
    #[cfg(feature = "skins")] mut skin_textures: ResMut<crate::scene::skin::SkinTextures>,
    (lightmap, occlusion, figure): (
        Res<crate::app::systems::LightmapState>,
        Res<crate::scene::occlusion::OcclusionState>,
        Res<crate::scene::inventory_figure::InventoryFigure>,
    ),
) {
    crate::prof_span!("render:sync_player_models");
    let Some(assets) = assets else { return };
    let mut items = ItemCtx {
        assets: &mut item_assets,
        meshes: &mut item_meshes,
        images: &mut item_images,
        materials: &mut item_materials,
        entity_materials: &mut entity_materials,
        no_item: assets.no_item.clone(),
        armor_textures: &mut armor_textures,
        casters: view
            .entities
            .iter()
            .filter(|e| e.kind == azalea_registry::builtin::EntityKind::FishingBobber)
            .map(|e| e.shared().pet.owner_id)
            .collect(),
        local_id: crate::client::tracking::local_entity_id(),
        #[cfg(feature = "skins")]
        skins: &mut skin_textures,
        #[cfg(feature = "skins")]
        model: &assets,
    };
    let dirs = diffuse_lights(crate::client::dimension::current());

    let partial = view.partial;
    // The players of the tick being drawn, which `partial` is measured
    // against; the session's own may already be a tick ahead.
    let players: Vec<(i32, [f32; 3], AnimSample, WornSkin)> = {
        view.players
            .iter()
            .map(|p| {
                (
                    p.id,
                    p.anim.position(partial),
                    p.anim.sample(partial),
                    WornSkin {
                        #[cfg(feature = "skins")]
                        state: p.skin.clone(),
                    },
                )
            })
            .collect()
    };
    let mut local_pose = view.local.clone();
    let live_head = crate::scene::anim::wrap_degrees(-view.camera_yaw - 180.0);
    local_pose.head_yaw = crate::scene::anim::wrap_degrees(live_head - local_pose.body_yaw);
    local_pose.pitch = -view.camera_pitch;
    let local_pos = view.player_lerp;
    let local_skin = WornSkin {
        #[cfg(feature = "skins")]
        state: view.local_skin.clone(),
    };

    let mut scratch = std::mem::take(&mut rigs.scratch);
    let SlotScratch {
        slot_of,
        taken,
        assign,
        unmatched,
        free,
    } = &mut scratch;
    slot_of.clear();
    for (i, rig) in rigs.entries.iter().enumerate() {
        if let Some(id) = rig.id {
            slot_of.insert(id, i);
        }
    }
    taken.clear();
    taken.resize(rigs.entries.len(), false);
    assign.clear();
    unmatched.clear();
    for (k, (id, _, _, _)) in players.iter().enumerate() {
        match slot_of.get(id) {
            Some(&i) if !taken[i] => {
                taken[i] = true;
                assign.push(Some(i));
            }
            _ => {
                unmatched.push(k);
                assign.push(None);
            }
        }
    }

    free.clear();
    free.extend((0..taken.len()).filter(|i| !taken[*i]));
    for &k in unmatched.iter() {
        let slot = match free.pop() {
            Some(i) => i,
            None => {
                rigs.entries.push(spawn_rig(
                    &mut commands,
                    &assets,
                    items.entity_materials,
                    RenderLayers::default(),
                ));
                taken.push(false);
                rigs.entries.len() - 1
            }
        };
        taken[slot] = true;
        assign[k] = Some(slot);
    }

    #[cfg(feature = "shader_support")]
    let pose_hidden = crate::shaderpack::packvertex::player_shadow();
    #[cfg(not(feature = "shader_support"))]
    let pose_hidden = false;
    for ((id, feet, sample, worn), slot) in players.iter().zip(assign.iter()) {
        let Some(slot) = *slot else { continue };
        rigs.entries[slot].id = Some(*id);
        let lit = player_lit(&lightmap.current, *feet, sample, dirs);
        let f = Vec3::from_array(*feet);
        let shown =
            if occlusion.reaches_box(f - Vec3::new(0.5, 0.5, 0.5), f + Vec3::new(0.5, 2.3, 0.5)) {
                RigVisibility::Shown
            } else if pose_hidden {
                RigVisibility::HiddenPosed
            } else {
                RigVisibility::Hidden
            };
        apply_rig(
            &mut rigs.entries[slot],
            *feet,
            sample,
            worn,
            shown,
            lit,
            &mut queries,
            &mut items,
        );
    }

    for i in 0..rigs.entries.len() {
        if taken[i] {
            continue;
        }
        rigs.entries[i].id = None;
        if let Ok((_, mut vis)) = queries.0.get_mut(rigs.entries[i].root) {
            *vis = Visibility::Hidden;
        }
    }
    rigs.scratch = scratch;

    // The inventory figure: vanilla's world light at the player, under the
    // inventory's own light directions.
    if let Some(rig) = &mut rigs.figure {
        match figure.0 {
            Some(figure) => {
                let pose = figure.pose(&local_pose);
                let lit = Lit {
                    dirs: crate::scene::inventory_figure::inventory_lights(),
                    ..player_lit(&lightmap.current, local_pos, &local_pose, dirs)
                };
                let origin = crate::scene::inventory_figure::FIGURE_ORIGIN.to_array();
                apply_rig(
                    rig,
                    origin,
                    &pose,
                    &local_skin,
                    RigVisibility::Shown,
                    lit,
                    &mut queries,
                    &mut items,
                );
                if let Ok((mut transform, _)) = queries.0.get_mut(rig.root) {
                    transform.rotation = figure.lean() * transform.rotation;
                }
            }
            None => {
                if let Ok((_, mut vis)) = queries.0.get_mut(rig.root)
                    && *vis != Visibility::Hidden
                {
                    *vis = Visibility::Hidden;
                }
            }
        }
    }

    if let Some(local) = &mut rigs.local {
        let lit = player_lit(&lightmap.current, local_pos, &local_pose, dirs);
        let shown = if freecam.active || third_person.active {
            RigVisibility::Shown
        } else if pose_hidden {
            RigVisibility::HiddenPosed
        } else {
            RigVisibility::Hidden
        };
        apply_rig(
            local,
            local_pos,
            &local_pose,
            &local_skin,
            shown,
            lit,
            &mut queries,
            &mut items,
        );
    }

    let mut surplus = rigs
        .entries
        .len()
        .saturating_sub(players.len() + POOL_SLACK);
    if surplus > 0 {
        let mut doomed: Vec<Entity> = Vec::new();
        rigs.entries.retain(|rig| {
            if rig.id.is_none() && surplus > 0 {
                surplus -= 1;
                doomed.push(rig.root);
                false
            } else {
                true
            }
        });
        for root in doomed {
            commands.entity(root).despawn();
        }
    }
}

fn update_held_item(
    entity: Entity,
    item: &HeldItem,
    left_hand: bool,
    blocking: bool,
    material: &Handle<EntityMaterial>,
    items: &mut ItemCtx,
    query: &mut Query<
        (
            &mut Transform,
            &mut Visibility,
            &mut Mesh3d,
            &mut HeldItemNode,
        ),
        (Without<RigRoot>, Without<RigFlip>, Without<RigPart>),
    >,
) {
    let Ok((mut transform, mut vis, mut mesh, mut node)) = query.get_mut(entity) else {
        return;
    };
    if node.blocking == blocking && node.shown.same_model(item) {
        return;
    }
    node.shown = item.clone();
    node.blocking = blocking;
    let key = item.model_key();

    let slot = held_context(left_hand).name();
    let gpu = items
        .assets
        .get(
            &key,
            slot,
            blocking,
            items.meshes,
            items.images,
            items.materials,
        )
        .cloned();
    match gpu {
        Some(gpu) => {
            *transform = held_item_transform(&display_transform(&gpu, left_hand), left_hand);
            mesh.0 = gpu.mesh;
            refresh_texture(&mut *items.entity_materials, material, Some(gpu.texture));
            *vis = Visibility::Inherited;
        }
        None => {
            mesh.0 = items.no_item.clone();
            *vis = Visibility::Hidden;
        }
    }
}

fn update_wings(
    rig: &mut Rig,
    armor: &Armor,
    items: &mut ItemCtx,
    layers: &mut LayerQuery<'_, '_>,
) {
    let chest = armor[CHEST_SLOT];
    #[cfg(feature = "skins")]
    let generation = items.skins.generation();
    #[cfg(not(feature = "skins"))]
    let generation = 0;
    if rig.wings.worn == Some((chest, generation)) {
        return;
    }
    rig.wings.worn = Some((chest, generation));

    let worn = crate::entities::render::humanoid::armor::has_layer(
        chest,
        crate::entities::render::humanoid::armor::LAYER_WINGS,
    );
    let texture = worn.then(|| {
        #[cfg(feature = "skins")]
        {
            let own = rig
                .worn
                .refs
                .elytra
                .as_ref()
                .or(if rig.worn.parts & (1 << CAPE_BIT) != 0 {
                    rig.worn.refs.cape.as_ref()
                } else {
                    None
                })
                .and_then(|url| items.skins.get(url).cloned());
            if own.is_some() {
                return own;
            }
        }
        let path = crate::entities::render::humanoid::armor::slot_texture(
            chest,
            crate::entities::render::humanoid::armor::LAYER_WINGS,
        );
        items.armor_textures.get(&path, items.images)
    });
    let texture = texture.flatten();

    refresh_texture(
        &mut *items.entity_materials,
        &rig.wings.material,
        texture.clone(),
    );
    let shown = if texture.is_some() {
        Visibility::Inherited
    } else {
        Visibility::Hidden
    };
    for entity in rig.wings.nodes {
        if let Ok((mut vis, _)) = layers.get_mut(entity) {
            *vis = shown;
        }
    }

    #[cfg(feature = "skins")]
    {
        use crate::entities::render::humanoid::armor;

        let over_chestplate = armor::has_layer(chest, armor::LAYER_HUMANOID);
        rig.cape.offset = if over_chestplate {
            Vec3::new(0.0, -0.053_125 * 16.0, 0.068_75 * 16.0)
        } else {
            Vec3::ZERO
        };
        if let Ok((mut vis, _)) = layers.get_mut(rig.cape.node) {
            *vis = if rig.cape.ready && !worn {
                Visibility::Inherited
            } else {
                Visibility::Hidden
            };
        }
    }
}

#[cfg(feature = "skins")]
const OVERLAY_BITS: [u8; 6] = [6, 1, 3, 2, 5, 4];

#[cfg(feature = "skins")]
const CAPE_BIT: u8 = 0;

#[cfg(feature = "skins")]
fn update_skin(
    rig: &mut Rig,
    skin: &crate::client::skins::SkinState,
    items: &mut ItemCtx,
    layers: &mut LayerQuery<'_, '_>,
) {
    let generation = items.skins.generation();
    if rig.worn == *skin && rig.seen_textures == generation {
        return;
    }
    // A rig spawned this frame (`commands`) has no parts yet; marking the
    // skin worn now would skip its arm swap for good.
    if layers.get(rig.parts[PART_RIGHT_ARM]).is_err() {
        return;
    }
    let slim_changed = rig.worn.slim() != skin.slim();
    rig.worn = skin.clone();
    rig.seen_textures = generation;

    let downloaded = skin
        .refs
        .body
        .as_ref()
        .and_then(|url| items.skins.get(url).cloned());
    let body = match downloaded {
        Some(handle) => Some(handle),
        None => items.skins.default_skin(skin.default_index, items.images),
    }
    .unwrap_or_else(|| items.model.skin.clone());
    for handle in [&rig.base, &rig.overlay] {
        refresh_texture(&mut *items.entity_materials, handle, Some(body.clone()));
    }

    let cape = skin
        .refs
        .cape
        .as_ref()
        .and_then(|url| items.skins.get(url).cloned());
    refresh_texture(
        &mut *items.entity_materials,
        &rig.cape.material,
        cape.clone(),
    );
    rig.cape.ready = cape.is_some() && skin.parts & (1 << CAPE_BIT) != 0;
    rig.wings.worn = None;

    for (entity, bit) in rig.overlays.iter().zip(OVERLAY_BITS) {
        if let Ok((mut vis, _)) = layers.get_mut(*entity) {
            *vis = if skin.parts & (1 << bit) != 0 {
                Visibility::Inherited
            } else {
                Visibility::Hidden
            };
        }
    }

    if !slim_changed {
        return;
    }
    let set = if skin.slim() {
        &items.model.slim
    } else {
        &items.model.meshes
    };
    for (entity, index) in [
        (rig.parts[PART_RIGHT_ARM], PART_RIGHT_ARM),
        (rig.parts[PART_LEFT_ARM], PART_LEFT_ARM),
        (
            rig.overlays[PART_RIGHT_SLEEVE - FIRST_OVERLAY],
            PART_RIGHT_SLEEVE,
        ),
        (
            rig.overlays[PART_LEFT_SLEEVE - FIRST_OVERLAY],
            PART_LEFT_SLEEVE,
        ),
    ] {
        if let Ok((_, mut mesh)) = layers.get_mut(entity) {
            mesh.0 = set[index].clone();
        }
    }
}

fn player_lit(
    lm: &crate::lighting::lightmap::State,
    feet: [f32; 3],
    sample: &AnimSample,
    dirs: [Vec3; 2],
) -> Lit {
    let eye_height = if sample.sleeping {
        crate::app::systems::SLEEPING_EYE_HEIGHT
    } else {
        crate::app::systems::eye_height(sample.crouching)
    };
    let eye = [feet[0], feet[1] + eye_height, feet[2]];
    Lit {
        tint: [1.0; 4],
        light: crate::lighting::lightmap::entity_light(lm, eye, false),
        dirs,
        overlay_alpha: if sample.has_red_overlay { 0.698 } else { 1.0 },
        overlay_white: false,
        glint: false,
    }
}

/// The local player's rig: hidden in first person, but still posed for a
/// pack's shadow (`vk::entity_dump` takes it as shadow-only).
#[derive(Component)]
pub struct LocalRigRoot;

#[derive(Clone, Copy, PartialEq, Eq)]
enum RigVisibility {
    Shown,
    Hidden,
    HiddenPosed,
}

#[cfg_attr(not(feature = "skins"), allow(unused_variables))]
fn apply_rig(
    rig: &mut Rig,
    feet: [f32; 3],
    sample: &AnimSample,
    worn: &WornSkin,
    shown: RigVisibility,
    lit: Lit,
    queries: &mut RigQueries,
    items: &mut ItemCtx,
) {
    let root = root_pose(sample);
    if let Ok((mut transform, mut vis)) = queries.0.get_mut(rig.root) {
        transform.translation = Vec3::from(feet) + root.world_offset;
        transform.rotation = root.rotation;
        *vis = if shown == RigVisibility::Shown {
            Visibility::Visible
        } else {
            Visibility::Hidden
        };
    }
    if shown == RigVisibility::Hidden {
        return;
    }
    if let Ok(mut transform) = queries.1.get_mut(rig.flip) {
        transform.translation =
            root.model_offset + Vec3::new(0.0, -AVATAR_SCALE * MODEL_Y_OFFSET, 0.0);
    }
    let pose = pose_humanoid(sample);
    for (entity, part) in rig.parts.iter().zip(pose.parts().iter()) {
        if let Ok(mut transform) = queries.2.get_mut(*entity) {
            *transform = part.transform();
        }
    }

    // Arrows and stingers stuck in the body, on their parts as posed.
    let parts = pose.parts();
    let seed = rig.id.unwrap_or(items.local_id);
    for (kind, count) in [sample.arrow_count, sample.stinger_count]
        .into_iter()
        .enumerate()
    {
        let count = (count as usize).min(STUCK_POOL);
        if count > 0
            && let Some(material) = items.entity_materials.get(&rig.stuck_materials[kind])
            && material.texture.is_none()
        {
            let texture = items.armor_textures.get(STUCK_TEXTURES[kind], items.images);
            refresh_texture(
                &mut *items.entity_materials,
                &rig.stuck_materials[kind],
                texture,
            );
        }
        let placed = stuck_placements(seed, count, kind == 1);
        for i in 0..STUCK_POOL {
            let entity = rig.stuck[kind * STUCK_POOL + i];
            let wanted = match placed.get(i) {
                Some((part, local)) => {
                    if let Ok(mut transform) = queries.2.get_mut(entity) {
                        *transform = parts[*part].transform().mul_transform(*local);
                    }
                    Visibility::Inherited
                }
                None => Visibility::Hidden,
            };
            if let Ok((mut vis, _)) = queries.5.get_mut(entity)
                && *vis != wanted
            {
                *vis = wanted;
            }
        }
    }

    for (entity, part) in rig.wings.nodes.iter().zip(pose.wings.iter()) {
        if let Ok(mut transform) = queries.2.get_mut(*entity) {
            *transform = part.transform();
        }
    }

    #[cfg(feature = "skins")]
    {
        update_skin(rig, &worn.state, items, &mut queries.5);
        if worn.state.refs.cape.is_some() {
            if let Ok(mut transform) = queries.2.get_mut(rig.cape.node) {
                transform.rotation = pose.cape;
                transform.translation = Vec3::from(CAPE.pivot) + rig.cape.offset;
            }
        }
    }

    let (right_item, left_item) = if sample.main_arm_left {
        (&sample.off_hand, &sample.main_hand)
    } else {
        (&sample.main_hand, &sample.off_hand)
    };
    let [right_held, left_held] = &rig.held;
    // A cast rod shows its cast model through the same switch as a raised
    // shield ("using").
    let casting = items.casters.contains(&rig.id.unwrap_or(items.local_id));
    let cast = |item: &HeldItem| casting && item.id == "fishing_rod";
    update_held_item(
        right_held.node,
        right_item,
        false,
        sample.right_arm_pose == ArmPose::Block || cast(right_item),
        &right_held.material,
        items,
        &mut queries.3,
    );
    update_held_item(
        left_held.node,
        left_item,
        true,
        sample.left_arm_pose == ArmPose::Block || cast(left_item),
        &left_held.material,
        items,
        &mut queries.3,
    );

    update_armor(rig, &sample.armor, items, &mut queries.4);
    update_wings(rig, &sample.armor, items, &mut queries.5);

    let held_glint = [right_item.glint, left_item.glint];
    let glint_changed = rig
        .armor
        .iter()
        .enumerate()
        .any(|(i, s)| s.glint != sample.armor.glints(i))
        || rig.held.iter().zip(held_glint).any(|(h, g)| h.glint != g);
    if lit != rig.lit || glint_changed {
        for handle in [
            &rig.base,
            &rig.overlay,
            &rig.wings.material,
            &rig.stuck_materials[0],
            &rig.stuck_materials[1],
        ] {
            refresh_params(&mut *items.entity_materials, handle, lit);
        }
        // Held items glint as their own stacks do (vanilla's item layer).
        for (held, glint) in rig.held.iter_mut().zip(held_glint) {
            held.glint = glint;
            refresh_params(
                &mut *items.entity_materials,
                &held.material,
                Lit { glint, ..lit },
            );
        }
        for (i, slot) in rig.armor.iter_mut().enumerate() {
            slot.glint = sample.armor.glints(i);
            refresh_params(
                &mut *items.entity_materials,
                &slot.material,
                Lit {
                    glint: slot.glint,
                    ..lit
                },
            );
        }
        rig.lit = lit;
    }
}

fn update_armor(rig: &mut Rig, armor: &Armor, items: &mut ItemCtx, nodes: &mut ArmorQuery) {
    for (index, slot) in rig.armor.iter_mut().enumerate() {
        let generation = geckolib::generation();
        if slot.worn == armor[index]
            && slot.trim == armor.trims[index]
            && slot.dye == armor.dyes[index]
            && slot.generation == generation
        {
            continue;
        }
        slot.generation = generation;
        slot.worn = armor[index];
        slot.trim = armor.trims[index];
        slot.dye = armor.dyes[index];

        // GeckoLib pieces draw their own bones in place of the vanilla layer.
        let geo = armor[index]
            .filter(|item| geckolib::armor::worn(item))
            .and_then(|item| {
                let key = (generation, index, item);
                let meshes = &mut *items.meshes;
                items
                    .armor_textures
                    .1
                    .entry(key)
                    .or_insert_with(|| {
                        let (texture, parts) = geckolib::armor::player_meshes(item, index)?;
                        let parts = parts
                            .into_iter()
                            .filter_map(|(name, mesh)| {
                                let part = ARMOR_PARTS.iter().find(|p| p.0 == name)?.1;
                                Some((part, meshes.add(mesh)))
                            })
                            .collect();
                        Some((texture, parts))
                    })
                    .clone()
            });
        for &(part, entity) in &slot.geo {
            let mesh = geo.as_ref().and_then(|g| g.1.iter().find(|m| m.0 == part));
            if let Ok((mut vis, mut mesh3d)) = nodes.get_mut(entity) {
                match mesh {
                    Some((_, handle)) => {
                        mesh3d.0 = handle.clone();
                        *vis = Visibility::Inherited;
                    }
                    None => *vis = Visibility::Hidden,
                }
            }
        }
        let texture = match (&armor[index], &geo) {
            (_, Some((path, _))) => items.armor_textures.get(path, items.images),
            (Some(item), None) => {
                let path = armor_texture(index, item, slot.trim, slot.dye);
                items.armor_textures.get(&path, items.images)
            }
            (None, None) => None,
        };
        refresh_texture(
            &mut *items.entity_materials,
            &slot.material,
            texture.clone(),
        );
        let shown = if texture.is_some() && geo.is_none() {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
        for entity in &slot.boxes {
            if let Ok((mut vis, _)) = nodes.get_mut(*entity) {
                *vis = shown;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stuck_arrows_land_inside_body_parts_and_repeat_for_the_same_player() {
        let placed = stuck_placements(42, 8, false);
        assert_eq!(placed, stuck_placements(42, 8, false));
        for (part, local) in &placed {
            let def = &PARTS[*part];
            for axis in 0..3 {
                let v = local.translation[axis];
                assert!(
                    v >= def.origin[axis] - 1e-4 && v <= def.origin[axis] + def.size[axis] + 1e-4
                );
            }
        }
        // Stingers sit on a face: one axis at the box's middle or far side.
        for (part, local) in stuck_placements(7, 8, true) {
            let def = &PARTS[part];
            let on_face = (0..3).any(|axis| {
                let t = (local.translation[axis] - def.origin[axis]) / def.size[axis];
                (t - 0.5).abs() < 1e-4 || (t - 1.0).abs() < 1e-4
            });
            assert!(on_face);
        }
    }
    use crate::scene::skin::{SKIN_H, SKIN_W};

    #[test]
    fn body_front_face_lands_on_the_torso_texels() {
        let body = &PARTS[1];
        assert_eq!(body.name, "body");
        let mesh = box_mesh(body);
        let uvs = match mesh.attribute(Mesh::ATTRIBUTE_UV_0).unwrap() {
            bevy::mesh::VertexAttributeValues::Float32x2(v) => v.clone(),
            other => panic!("unexpected UV storage: {other:?}"),
        };
        let north = &uvs[12..16];
        let px = |uv: &[f32; 2]| (uv[0] * SKIN_W, uv[1] * SKIN_H);
        assert_eq!(px(&north[0]), (28.0, 20.0));
        assert_eq!(px(&north[1]), (20.0, 20.0));
        assert_eq!(px(&north[2]), (20.0, 32.0));
        assert_eq!(px(&north[3]), (28.0, 32.0));
    }

    #[test]
    fn head_uvs_cover_the_first_thirty_two_columns() {
        let mesh = box_mesh(&PARTS[0]);
        let uvs = match mesh.attribute(Mesh::ATTRIBUTE_UV_0).unwrap() {
            bevy::mesh::VertexAttributeValues::Float32x2(v) => v.clone(),
            other => panic!("unexpected UV storage: {other:?}"),
        };
        let (mut min_u, mut max_u, mut max_v) = (f32::MAX, 0.0f32, 0.0f32);
        for uv in &uvs {
            min_u = min_u.min(uv[0] * SKIN_W);
            max_u = max_u.max(uv[0] * SKIN_W);
            max_v = max_v.max(uv[1] * SKIN_H);
        }
        assert_eq!(min_u, 0.0);
        assert_eq!(max_u, 32.0);
        assert_eq!(max_v, 16.0);
    }

    #[test]
    fn resting_pose_keeps_the_createmesh_pivots() {
        let s = AnimSample {
            age_ticks: 40.0,
            ..Default::default()
        };
        let p = pose_humanoid(&s);
        assert_eq!((p.head.x, p.head.y, p.head.z), (0.0, 0.0, 0.0));
        assert_eq!((p.right_arm.x, p.right_arm.y), (-5.0, 2.0));
        assert_eq!((p.left_arm.x, p.left_arm.y), (5.0, 2.0));
        assert_eq!((p.right_leg.x, p.right_leg.y), (-1.9, 12.0));
        assert_eq!((p.left_leg.x, p.left_leg.y), (1.9, 12.0));
        assert_eq!(p.body, PosedPart::at([0.0, 0.0, 0.0]));
        assert!((p.right_arm.z_rot + p.left_arm.z_rot).abs() < 1e-6);
        assert!(p.right_arm.z_rot.abs() > 1e-3);
    }

    #[test]
    fn crouching_leans_the_body_and_shifts_the_head() {
        let s = AnimSample {
            crouching: true,
            ..Default::default()
        };
        let p = pose_humanoid(&s);
        assert_eq!(p.body.x_rot, 0.5);
        assert_eq!(p.head.y, 4.2);
        assert_eq!(p.body.y, 3.2);
        assert_eq!(p.right_arm.y, 2.0 + 3.2);
        assert_eq!(p.right_leg.z, 4.0);
        assert_eq!(p.left_leg.z, 4.0);
        assert!((p.left_arm.x_rot - 0.4).abs() < 0.1);
    }

    #[test]
    fn attack_swing_twists_the_body_and_moves_the_shoulder() {
        let s = AnimSample {
            attack_time: 0.5,
            ..Default::default()
        };
        let p = pose_humanoid(&s);
        assert!(p.body.y_rot.abs() > 1e-3, "{}", p.body.y_rot);
        assert!(
            p.right_arm.x > -5.0 && p.right_arm.x < -4.9,
            "{}",
            p.right_arm.x
        );
        assert!(p.right_arm.z.abs() > 1e-3);
        assert!(p.right_arm.x_rot < -0.5, "{}", p.right_arm.x_rot);
        assert!(p.left_arm.x_rot.abs() < 0.3);
    }

    #[test]
    fn walk_cycle_swings_limbs_in_antiphase() {
        let s = AnimSample {
            walk_pos: 3.0,
            walk_speed: 1.0,
            ..Default::default()
        };
        let p = pose_humanoid(&s);
        assert!(p.right_leg.x_rot * p.left_leg.x_rot < 0.0);
        assert!(p.right_leg.x_rot * p.right_arm.x_rot < 0.0);
        assert!(p.right_leg.x_rot.abs() > p.left_arm.x_rot.abs());
    }

    #[cfg(feature = "skins")]
    #[test]
    fn cape_hangs_six_degrees_off_the_back_at_rest() {
        let rest = cape_rotation([0.0, 0.0, 0.0]);
        let expect = Quat::from_rotation_x(6.0 * DEG_TO_RAD) * Quat::from_rotation_y(PI);
        assert!(
            rest.abs_diff_eq(expect, 1e-5),
            "cape at rest is {rest:?}, expected {expect:?}"
        );

        let moving = cape_rotation([32.0, 150.0, 20.0]);
        let expect = Quat::from_rotation_x((6.0 + 75.0 + 32.0) * DEG_TO_RAD)
            * Quat::from_rotation_z(10.0 * DEG_TO_RAD)
            * Quat::from_rotation_y(170.0 * DEG_TO_RAD);
        assert!(
            moving.abs_diff_eq(expect, 1e-5),
            "cape in motion is {moving:?}, expected {expect:?}"
        );
    }

    #[test]
    fn raised_shield_clamps_the_arm_at_the_blocking_window() {
        let s = AnimSample {
            pitch: 89.0,
            head_yaw: 80.0,
            using_item: true,
            right_arm_pose: ArmPose::Block,
            ..Default::default()
        };
        let p = pose_humanoid(&s);
        let expect_x = -0.942_477_9 + LOWEST_SHIELD_BLOCKING_ANGLE;
        assert!(
            (p.right_arm.x_rot - expect_x).abs() < 1e-6,
            "{}",
            p.right_arm.x_rot
        );
        let expect_y = -30.0 * DEG_TO_RAD + HORIZONTAL_SHIELD_MOVEMENT_LIMIT;
        assert!(
            (p.right_arm.y_rot - expect_y).abs() < 1e-6,
            "{}",
            p.right_arm.y_rot
        );
        assert_eq!(p.left_arm.y_rot, 0.0);
    }

    #[test]
    fn drawn_bow_poses_both_arms_and_keeps_the_offhand_yaw() {
        let s = AnimSample {
            using_item: true,
            right_arm_pose: ArmPose::BowAndArrow,
            ..Default::default()
        };
        let p = pose_humanoid(&s);
        assert!(
            (p.right_arm.x_rot + FRAC_PI_2).abs() < 1e-6,
            "{}",
            p.right_arm.x_rot
        );
        assert!(
            (p.left_arm.x_rot + FRAC_PI_2).abs() < 1e-6,
            "{}",
            p.left_arm.x_rot
        );
        assert!(
            (p.right_arm.y_rot + 0.1).abs() < 1e-6,
            "{}",
            p.right_arm.y_rot
        );
        assert!(
            (p.left_arm.y_rot - 0.5).abs() < 1e-6,
            "{}",
            p.left_arm.y_rot
        );
    }

    #[test]
    fn crossbow_hold_braces_the_far_arm_under_the_stock() {
        let s = AnimSample {
            pitch: 30.0,
            right_arm_pose: ArmPose::CrossbowHold,
            ..Default::default()
        };
        let p = pose_humanoid(&s);
        let head_x = 30.0 * DEG_TO_RAD;
        assert!((p.right_arm.x_rot - (-FRAC_PI_2 + head_x + 0.1)).abs() < 1e-6);
        assert!((p.left_arm.x_rot - (-1.5 + head_x)).abs() < 1e-6);
        assert!(
            (p.right_arm.y_rot + 0.3).abs() < 1e-6,
            "{}",
            p.right_arm.y_rot
        );
        assert!(
            (p.left_arm.y_rot - 0.6).abs() < 1e-6,
            "{}",
            p.left_arm.y_rot
        );
    }

    #[test]
    fn an_untransformed_item_centres_on_the_fist() {
        let right = held_item_transform(&ItemTransform::NONE, false);
        assert_eq!(right.scale, Vec3::splat(MODEL_UNITS_PER_BLOCK));
        let centre = right.transform_point(Vec3::splat(0.5));
        assert!(
            centre.abs_diff_eq(Vec3::new(-1.0, 10.0, -2.0), 1e-4),
            "{centre:?}"
        );
        let left =
            held_item_transform(&ItemTransform::NONE, true).transform_point(Vec3::splat(0.5));
        assert!(
            left.abs_diff_eq(Vec3::new(1.0, 10.0, -2.0), 1e-4),
            "{left:?}"
        );
    }

    #[test]
    fn death_tips_the_model_a_quarter_turn() {
        let alive = AnimSample::default();
        let root = root_pose(&alive);
        assert_eq!(root.model_offset, Vec3::ZERO);
        assert_eq!(root.world_offset, Vec3::ZERO);
        let rot = root.rotation;
        assert!(rot.abs_diff_eq(Quat::from_rotation_y(PI), 1e-6), "{rot:?}");

        let dead = AnimSample {
            death_time: 20.0,
            ..Default::default()
        };
        let rot = root_pose(&dead).rotation;
        let expect = Quat::from_rotation_y(PI) * Quat::from_rotation_z(FRAC_PI_2);
        assert!(rot.abs_diff_eq(expect, 1e-6), "{rot:?} != {expect:?}");
    }

    #[test]
    fn sleeping_shoves_the_body_along_the_bed_instead_of_turning_it() {
        let asleep = AnimSample {
            sleeping: true,
            bed_orientation: Some(crate::direction::Direction::South),
            body_yaw: 123.0,
            ..Default::default()
        };
        let root = root_pose(&asleep);
        assert!(
            root.world_offset
                .abs_diff_eq(Vec3::new(0.0, 0.0, -1.52), 1e-5),
            "{:?}",
            root.world_offset
        );
        assert_eq!(root.model_offset, Vec3::ZERO);
        let mut spun = asleep;
        spun.body_yaw = -47.0;
        assert!(root.rotation.abs_diff_eq(root_pose(&spun).rotation, 1e-6));

        let unknown_orientation = AnimSample {
            sleeping: true,
            bed_orientation: None,
            ..Default::default()
        };
        assert_eq!(root_pose(&unknown_orientation).world_offset, Vec3::ZERO);
    }
}
