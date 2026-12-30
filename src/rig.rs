//! One fighter's pose on another's bones, whatever game each is from: a throw's authored partner is turned onto the
//! foreign rig, whose limb lengths and mesh scale stay its own.
use glam::{Mat3, Mat4, Quat, Vec3};

/// What a bone is, in every game's rig. A is the side of `ArmL`, as Tekken names them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Joint {
    Hips,
    Waist,
    Chest,
    Head,
    CollarL,
    ArmL,
    ElbowL,
    HandL,
    CollarR,
    ArmR,
    ElbowR,
    HandR,
    ThighL,
    KneeL,
    FootL,
    ToeL,
    ThighR,
    KneeR,
    FootR,
    ToeR,
}

impl Joint {
    fn distal(self) -> Option<Self> {
        use Joint::*;
        Some(match self {
            ArmL => ElbowL,
            ElbowL => HandL,
            ArmR => ElbowR,
            ElbowR => HandR,
            ThighL => KneeL,
            KneeL => FootL,
            ThighR => KneeR,
            KneeR => FootR,
            _ => return None,
        })
    }
}

#[derive(Clone)]
pub struct Rig {
    slots: std::sync::OnceLock<[Option<usize>; Joint::ToeR as usize + 1]>,
    /// Each bone in the bind pose, in metres.
    pub bind: Vec<Mat4>,
    parent: Vec<Option<usize>>,
    kind: Vec<Option<Joint>>,
    order: Vec<usize>,
    units: f32,
    torso_driver: Option<usize>,
}

fn order(parents: &[Option<usize>]) -> Vec<usize> {
    fn visit(i: usize, parents: &[Option<usize>], seen: &mut [bool], out: &mut Vec<usize>) {
        if seen[i] {
            return;
        }
        seen[i] = true;
        if let Some(p) = parents[i] {
            visit(p, parents, seen, out);
        }
        out.push(i);
    }
    let mut out = Vec::new();
    let mut seen = vec![false; parents.len()];
    for i in 0..parents.len() {
        visit(i, parents, &mut seen, &mut out);
    }
    out
}

fn rotation(m: Mat4) -> Quat {
    m.to_scale_rotation_translation().1.normalize()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Transfer {
    Bind,
    Limbs,
    Arms,
}

impl Rig {
    /// `bind`: each bone in the bind pose, in metres. `kind`: what it is, for those another rig has too. `units`: the
    /// model's vertices in metres. `torso_driver`: a bone that takes the chest's turn before the chest itself.
    pub fn new(bind: Vec<Mat4>, parent: Vec<Option<usize>>, kind: Vec<Option<Joint>>, units: f32, torso_driver: Option<usize>) -> Self {
        Self { slots: Default::default(), order: order(&parent), bind, parent, kind, units, torso_driver }
    }
    /// The same from each bone's own transform (metres) in its parent's.
    pub fn from_local(local: &[Mat4], parent: Vec<Option<usize>>, kind: Vec<Option<Joint>>, units: f32) -> Self {
        let mut bind = vec![Mat4::IDENTITY; parent.len()];
        for i in order(&parent) {
            bind[i] = parent[i].map_or(local[i], |p| bind[p] * local[i]);
        }
        Self::new(bind, parent, kind, units, None)
    }
    /// Joint indices of both legs and their attached costume parts. Some
    /// exports list separate skin roots, so include the named chain itself.
    pub fn legs(&self) -> Option<[[usize; 3]; 2]> {
        use Joint::*;
        Some([[self.slot(ThighL)?, self.slot(KneeL)?, self.slot(FootL)?], [self.slot(ThighR)?, self.slot(KneeR)?, self.slot(FootR)?]])
    }

    pub fn descendants(&self, roots: &[usize]) -> Vec<usize> {
        let mut follow = vec![false; self.parent.len()];
        for &i in &self.order {
            follow[i] = roots.contains(&i) || self.parent[i].is_some_and(|p| follow[p]);
        }
        (0..follow.len()).filter(|&i| follow[i]).collect()
    }

    pub fn slot(&self, j: Joint) -> Option<usize> {
        self.slots.get_or_init(|| {
            let mut result = [None; Joint::ToeR as usize + 1];
            for (i, j) in self.kind.iter().enumerate() {
                if let Some(j) = j {
                    result[*j as usize].get_or_insert(i);
                }
            }
            result
        })[j as usize]
    }
    fn basis(&self) -> Quat {
        let point = |j| self.slot(j).map_or(Vec3::ZERO, |i| self.bind[i].w_axis.truncate());
        let up = (point(Joint::Head) - point(Joint::Hips)).normalize_or(Vec3::Y);
        let right = (point(Joint::ThighR) - point(Joint::ThighL)).normalize_or(Vec3::X);
        let forward = right.cross(up).normalize_or(Vec3::Z);
        Quat::from_mat3(&Mat3::from_cols(up.cross(forward), up, forward)).normalize()
    }
    fn thigh_center(&self, pose: &[Mat4]) -> Option<Vec3> {
        let point = |j| Some(pose.get(self.slot(j)?)?.w_axis.truncate());
        Some(point(Joint::ThighL)?.midpoint(point(Joint::ThighR)?))
    }

    /// BR3 pivots between the legs, while Tag's pelvis is at the waist.
    /// Keep the grip at the authored hip sockets as the partner turns over.
    pub fn map_drive(&self, source: &Self, pose: &[Mat4]) -> Vec<Mat4> {
        let mut world = self.map_limbs(source, pose);
        if let (Some(from), Some(to)) = (source.thigh_center(pose), self.thigh_center(&world)) {
            let shift = (from - to).extend(0.);
            for joint in &mut world {
                joint.w_axis += shift;
            }
        }
        world
    }

    pub fn map(&self, source: &Self, pose: &[Mat4]) -> Vec<Mat4> {
        self.retarget(source, pose, Transfer::Bind)
    }

    pub fn map_limbs(&self, source: &Self, pose: &[Mat4]) -> Vec<Mat4> {
        self.retarget(source, pose, Transfer::Limbs)
    }

    /// For two rigs whose arm joints share local axes even though their torsos do not (Tekken 3 and VF4).
    pub fn map_arms(&self, source: &Self, pose: &[Mat4]) -> Vec<Mat4> {
        self.retarget(source, pose, Transfer::Arms)
    }

    /// Rest poses differ (arms down in BR2, extended in VF4): what brings a limb of this one to where `source` rests
    /// it, before any motion, so that neither its roll nor the hand's angle to the forearm changes.
    fn rest_swing(&self, source: &Self, align: Quat, joint: Option<Joint>) -> Quat {
        let joint = match joint {
            Some(Joint::HandL) => Some(Joint::ElbowL),
            Some(Joint::HandR) => Some(Joint::ElbowR),
            j => j,
        };
        let along = |rig: &Self| {
            let at = |j| Some(rig.bind[rig.slot(j)?].w_axis.truncate());
            (at(joint?.distal()?)? - at(joint?)?).try_normalize()
        };
        along(self).zip(along(source)).map_or(Quat::IDENTITY, |(own, theirs)| Quat::from_rotation_arc(align * own, theirs))
    }

    fn retarget(&self, source: &Self, pose: &[Mat4], transfer: Transfer) -> Vec<Mat4> {
        let Some(hip) = source.slot(Joint::Hips).filter(|i| *i < pose.len()) else { return Vec::new() };
        let Some(target_hip) = self.slot(Joint::Hips) else { return Vec::new() };
        let align = source.basis() * self.basis().inverse();
        let turn = rotation(pose[hip]) * rotation(source.bind[hip]).inverse() * align;
        let anchor = pose[hip].w_axis.truncate();
        let target_origin = self.bind[target_hip].w_axis.truncate();
        let mut world = vec![Mat4::IDENTITY; self.bind.len()];
        for &i in &self.order {
            let local = self.parent[i].map_or(self.bind[i], |p| self.bind[p].inverse() * self.bind[i]);
            let (mut rot, mut at) = if let Some(p) = self.parent[i] {
                (rotation(world[p]) * rotation(local), world[p].transform_point3(local.w_axis.truncate()))
            } else {
                (turn * rotation(self.bind[i]), anchor + turn * (self.bind[i].w_axis.truncate() - target_origin))
            };
            let joint = if self.torso_driver == Some(i) { Some(Joint::Chest) } else { self.kind[i] };
            if let Some(k) = joint.and_then(|j| source.slot(j)).filter(|k| *k < pose.len()) {
                // (both extend along +X with palms facing -Z on A/right and +Z on B/left: torso alignment here
                // would roll each wrist a quarter turn)
                use Joint::*;
                rot = if transfer == Transfer::Arms && matches!(joint, Some(ArmL | ArmR | ElbowL | ElbowR | HandL | HandR)) {
                    rotation(pose[k])
                } else {
                    let rest = if transfer == Transfer::Limbs { self.rest_swing(source, align, joint) } else { Quat::IDENTITY };
                    rotation(pose[k]) * rotation(source.bind[k]).inverse() * rest * align * rotation(self.bind[i])
                };
                // Swing the receiving bone the rest of the way to the
                // authored endpoint without stretching it.
                if transfer != Transfer::Bind
                    && let Some(end) = joint.and_then(Joint::distal)
                    && let Some(tip) = self.slot(end)
                    && let Some(src) = source.slot(end).and_then(|n| pose.get(n))
                {
                    let rest = self.bind[tip].w_axis.truncate() - self.bind[i].w_axis.truncate();
                    let directed = rot * rotation(self.bind[i]).inverse() * rest;
                    let authored = src.w_axis.truncate() - pose[k].w_axis.truncate();
                    if let (Some(a), Some(b)) = (directed.try_normalize(), authored.try_normalize()) {
                        rot = Quat::from_rotation_arc(a, b) * rot;
                    }
                }
            }
            if i == target_hip {
                at = anchor;
            }
            world[i] = Mat4::from_rotation_translation(rot.normalize(), at);
        }
        // The model's inverse binds and vertices remain in their own units.
        world.into_iter().map(|m| m * Mat4::from_scale(Vec3::splat(self.units))).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drive_keeps_the_hip_sockets_together_through_a_flip() {
        use Joint::*;
        let rig = |drop: f32| Rig {
            slots: Default::default(),
            bind: [Vec3::ZERO, Vec3::Y, Vec3::new(-0.1, -drop, 0.), Vec3::new(0.1, -drop, 0.)].map(Mat4::from_translation).to_vec(),
            parent: vec![None, Some(0), Some(0), Some(0)],
            kind: vec![Some(Hips), Some(Head), Some(ThighL), Some(ThighR)],
            order: vec![0, 1, 2, 3],
            units: 1.,
            torso_driver: None,
        };
        let source = rig(0.014);
        let tag = rig(0.156);
        for angle in [0., 1.3, std::f32::consts::PI] {
            let turn = Mat4::from_rotation_translation(Quat::from_rotation_x(angle), Vec3::new(2., 1., -3.));
            let pose = source.bind.iter().map(|&joint| turn * joint).collect::<Vec<_>>();
            let mapped = tag.map_drive(&source, &pose);
            for leg in [2, 3] {
                assert!(mapped[leg].abs_diff_eq(pose[leg], 1e-5));
            }
            assert!((mapped[0].w_axis.distance(mapped[1].w_axis) - 1.).abs() < 1e-5);
        }
    }

    #[test]
    fn arms_keep_the_finger_axis_and_palm_normal_through_a_half_turn() {
        use Joint::*;
        let rig = |twist| Rig {
            slots: Default::default(),
            order: vec![0, 1, 2, 3],
            bind: vec![Mat4::IDENTITY, Mat4::from_translation(Vec3::Y), Mat4::from_rotation_x(twist), Mat4::from_rotation_translation(Quat::from_rotation_x(twist), Vec3::X * 0.25)],
            parent: vec![None, Some(0), Some(0), Some(2)],
            kind: vec![Some(Hips), Some(Head), Some(ElbowL), Some(HandL)],
            units: 1.,
            torso_driver: None,
        };
        let source = rig(0.);
        let target = rig(std::f32::consts::FRAC_PI_2);
        for degrees in [0.0_f32, 90., 179.9, 180., 180.1, 270.] {
            let mut pose = source.bind.clone();
            pose[2] = Mat4::from_rotation_y(0.6);
            pose[3] = pose[2] * Mat4::from_translation(Vec3::X * 0.25) * Mat4::from_rotation_x(degrees.to_radians());
            let mapped = target.map_arms(&source, &pose);
            assert!(mapped[3].abs_diff_eq(pose[3], 0.00001));
        }
    }

    #[test]
    fn a_hanging_arm_takes_an_extended_ones_roll_and_keeps_its_hand_straight() {
        use Joint::*;
        let rig = |arm: Quat| Rig {
            slots: Default::default(),
            order: vec![0, 1, 2, 3, 4],
            bind: [Vec3::ZERO, Vec3::Y, Vec3::X * 0.2, Vec3::X * 0.2 + arm * Vec3::X * 0.3, Vec3::X * 0.2 + arm * Vec3::X * 0.6]
                .into_iter()
                .enumerate()
                .map(|(i, at)| Mat4::from_rotation_translation(if i > 1 { arm } else { Quat::IDENTITY }, at))
                .collect(),
            parent: vec![None, Some(0), Some(0), Some(2), Some(3)],
            kind: vec![Some(Hips), Some(Head), Some(ArmL), Some(ElbowL), Some(HandL)],
            units: 1.,
            torso_driver: None,
        };
        let (source, target) = (rig(Quat::IDENTITY), rig(Quat::from_rotation_z(-std::f32::consts::FRAC_PI_2)));
        for turn in [Quat::from_rotation_y(-1.5), Quat::from_rotation_z(1.2), Quat::from_rotation_x(0.8)] {
            let about = Mat4::from_translation(Vec3::X * 0.2) * Mat4::from_quat(turn) * Mat4::from_translation(Vec3::X * -0.2);
            let pose: Vec<_> = source.bind.iter().enumerate().map(|(i, m)| if i > 1 { about * *m } else { *m }).collect();
            let mapped = target.map_limbs(&source, &pose);
            for i in 2..5 {
                assert!(mapped[i].abs_diff_eq(pose[i], 1e-4), "bone {i}: {:?} {:?}", mapped[i], pose[i]);
            }
        }
    }
}
