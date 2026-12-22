//! Experimental crossover-v1 contract. World coordinates are metres, damage is in
//! basis points of full health. The match resolves both attacks from one snapshot.
//! Native command/motion drivers retain ownership of their fighter's animation.
use glam::Vec3;

/// Where a match of two games' fighters stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Intro,
    Ready,
    Fight,
    Ko,
    Replay,
    Result,
    Over,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    High,
    Mid,
    Low,
    SpecialLow,
    Ground,
}

#[derive(Clone, Copy, Debug)]
pub struct Sweep {
    pub from: Vec3,
    pub to: Vec3,
    pub radius: f32,
}

impl Sweep {
    /// Follow the same material points along a moving limb on both frames.
    /// Space samples by at most one radius, including the ends.
    pub fn along(self, end: Self) -> impl Iterator<Item = Self> {
        let length = self.from.distance(end.from).max(self.to.distance(end.to));
        let radius = self.radius.min(end.radius).max(0.001);
        let n = ((length / radius).ceil() as u32).clamp(1, 32);
        (0..=n).map(move |k| {
            let t = k as f32 / n as f32;
            Self { from: self.from.lerp(end.from, t), to: self.to.lerp(end.to, t), radius: self.radius + (end.radius - self.radius) * t }
        })
    }
}

/// Horizontal force transferred across engines; vertical launch physics stay native.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Impulse {
    pub speed: f32,
    pub travel: f32,
}
/// A foreign hit's remaining displacement, in the receiving engine's millimetres.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Impact {
    speed: f32,
    left: f32,
}
impl Impact {
    pub fn from_hit(hit: &Contact) -> Option<Self> {
        let impulse = hit.attack.impulses?.get(if hit.blocked { 2 } else { usize::from(hit.counter) }).copied()?;
        (impulse.speed.is_finite() && impulse.travel.is_finite()).then_some(Self { speed: impulse.speed.max(0.0) * 1000.0, left: impulse.travel.max(0.0) * 1000.0 })
    }
    pub fn step(&mut self, distance: f32) -> f32 {
        let take = distance.abs().min(self.speed).min(self.left);
        self.left -= take;
        distance.signum() * take
    }
}

#[derive(Clone, Debug)]
pub struct Attack {
    pub name: String,
    pub level: Level,
    pub damage: i32,
    /// Source-game points, for the original impact effects and audio.
    pub native_damage: i32,
    /// Source horizontal impulse limits, in metres: hit, counter hit, guard.
    pub impulses: Option<[Impulse; 3]>,
    /// The source game's push off straight away from the attacker, a turn about +Y (radians): hit, counter hit, guard;
    /// `None` when that game does not say (the victim's own reaction then decides).
    pub turn: Option<[f32; 3]>,
    pub limb: u32,
    /// Whether a hold should match a kick or a hand strike, when the source knows.
    pub kick: Option<bool>,
    pub stun: u32,
    pub knockdown: bool,
    pub counter_knockdown: bool,
    /// A knockdown's own reaction in its game: how far the hips rise over their first height, as a share of it (a
    /// launch high, a blow down to the floor or a crumple near 0); `None` when that game does not say.
    pub rise: Option<f32>,
    pub counter_stun: u32,
    pub guard_stun: u32,
    /// Counter damage in basis points, after rounding in the source game.
    pub counter_damage: i32,
    pub unblockable: bool,
    pub volumes: Vec<Sweep>,
}

#[derive(Clone, Debug, Default)]
pub struct View {
    pub position: Vec3,
    /// Facing vector, independent of the source game's yaw convention.
    pub forward: Vec3,
    pub health: i32,
    pub crouch: bool,
    pub guard: bool,
    pub down: bool,
    pub air: bool,
    pub attacking: bool,
    pub invulnerable: bool,
    pub hurt: Vec<Sweep>,
    pub attack: Option<Attack>,
    /// The head bone's place, where the other fighter's head looks (None: not given by this game's adapter).
    pub head: Option<Vec3>,
    /// A blow begun but not live yet: its attack (no volumes) and the frames until its first live frame (None: none, or
    /// not given by this game's adapter).
    pub windup: Option<(Attack, u32)>,
}

#[derive(Clone, Debug)]
pub struct Contact {
    pub attacker: usize,
    pub blocked: bool,
    pub counter: bool,
    pub point: Vec3,
    pub attack: Attack,
}

/// A native grab window. The source game's paired controller owns the throw
/// after contact. Guard alone does not prevent a grab.
#[derive(Clone, Debug)]
pub struct Grab {
    pub name: String,
    /// Low grabs require a crouched opponent.
    pub low: bool,
    pub volumes: Vec<Sweep>,
}

impl Grab {
    pub fn touches(&self, victim: &View) -> bool {
        victim.health > 0 && !victim.invulnerable && !victim.down && !victim.air && victim.crouch == self.low && self.volumes.iter().any(|s| victim.hurt.iter().any(|h| impact(*s, *h).is_some()))
    }
}

impl View {
    /// The Tekken adapters supply one snapshot per step. Advance matching
    /// hurt spheres from the previous displayed pose, after stage corrections.
    pub fn sweep_from(&mut self, previous: &[Sweep]) {
        if self.hurt.len() == previous.len() {
            for (sphere, old) in self.hurt.iter_mut().zip(previous) {
                sphere.from = old.to;
            }
        }
    }
}

/// First contact of two spheres on the same frame interval. Return the
/// shared surface point, even for a point strike against a large sphere.
fn impact(a: Sweep, b: Sweep) -> Option<(f32, Vec3)> {
    let p = a.from - b.from;
    let d = (a.to - b.to) - p;
    let radius = a.radius + b.radius;
    let c = p.length_squared() - radius * radius;
    let t = if c <= 0. {
        0.
    } else {
        let approach = -p.dot(d);
        if approach <= 0. {
            return None;
        }
        let discriminant = approach * approach - d.length_squared() * c;
        if discriminant < 0. {
            return None;
        }
        // Smaller quadratic root, avoiding cancellation near the surface.
        c / (approach + discriminant.sqrt())
    };
    if !(0.0..=1.0).contains(&t) {
        return None;
    }
    let a_center = a.from.lerp(a.to, t);
    let b_center = b.from.lerp(b.to, t);
    let point = if radius > 0. { a_center.lerp(b_center, a.radius / radius) } else { a_center };
    Some((t, point))
}

fn first_impact(strikes: &[Sweep], hurt: &[Sweep]) -> Option<Vec3> {
    strikes.iter().flat_map(|s| hurt.iter().filter_map(move |h| impact(*s, *h))).min_by(|a, b| a.0.total_cmp(&b.0)).map(|(_, point)| point)
}

/// Separation along the fighters' horizontal axis for overlapping native body
/// spheres. Limb poses matter even when the two animation roots are far apart.
pub fn body_overlap(a: &[Sweep], b: &[Sweep], axis: Vec3) -> f32 {
    let mut depth = 0.0f32;
    for a in a {
        for b in b {
            let d = b.to - a.to;
            let r = a.radius + b.radius;
            if d.length_squared() >= r * r {
                continue;
            }
            let along = d.dot(axis);
            let perpendicular = (d.length_squared() - along * along).max(0.0);
            depth = depth.max((r * r - perpendicular).max(0.0).sqrt() - along);
        }
    }
    depth
}

pub fn contacts(pair: [&View; 2]) -> Vec<Contact> {
    let mut hits = Vec::new();
    for a in 0..2 {
        let (me, victim) = (pair[a], pair[1 - a]);
        let Some(attack) = &me.attack else { continue };
        if me.health <= 0 {
            continue;
        }
        if victim.health <= 0 || victim.invulnerable || (attack.level == Level::High && victim.crouch) || (attack.level == Level::Low && victim.air) || (victim.down != (attack.level == Level::Ground))
        {
            continue;
        }
        let point = first_impact(&attack.volumes, &victim.hurt);
        let Some(point) = point else { continue };
        let front = victim.forward.dot(me.position - victim.position) > 0.0;
        let level_guard = match attack.level {
            Level::High | Level::Mid => !victim.crouch,
            Level::Low => victim.crouch,
            Level::SpecialLow => true,
            Level::Ground => false,
        };
        let blocked = victim.guard && front && !victim.air && level_guard && !attack.unblockable;
        let counter = !blocked && victim.attacking;
        let mut attack = attack.clone();
        if counter {
            attack.damage = attack.counter_damage;
            attack.knockdown = attack.counter_knockdown;
            attack.stun = attack.counter_stun;
        }
        hits.push(Contact { attacker: a, blocked, counter, point, attack });
    }
    hits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_surface_contact_is_independent_of_volume_order() {
        let jab = Sweep { from: Vec3::NEG_X, to: Vec3::X, radius: 0.05 };
        let arm = Sweep { from: Vec3::NEG_X * 0.35, to: Vec3::NEG_X * 0.35, radius: 0.1 };
        let chest = Sweep { from: Vec3::ZERO, to: Vec3::ZERO, radius: 0.2 };
        let slow = Sweep { to: Vec3::ZERO, ..jab };
        for (strikes, body) in [([jab, slow], [arm, chest]), ([slow, jab], [chest, arm])] {
            let p = first_impact(&strikes, &body);
            assert!(p.is_some_and(|p| p.distance(Vec3::NEG_X * 0.45) < 0.00001));
        }
        let point = Sweep { radius: 0., ..jab };
        assert!(impact(point, chest).is_some_and(|(t, p)| (t - 0.4).abs() < 0.00001 && (p.x + 0.2).abs() < 0.00001));
    }

    #[test]
    fn two_moving_spheres_must_cross_at_the_same_time() {
        let jab = Sweep { from: Vec3::NEG_X, to: Vec3::X, radius: 0.05 };
        let step = Sweep { from: Vec3::NEG_Z, to: Vec3::Z, radius: 0.1 };
        assert!(impact(jab, step).is_some());
        assert!(impact(jab, Sweep { to: Vec3::Z * 3., ..step }).is_none());
        assert!(impact(jab, Sweep { from: Vec3::Y * 0.151, to: Vec3::Y * 0.151, ..step }).is_none());
        assert!(impact(jab, jab).is_some_and(|(time, point)| time == 0. && point == jab.from));
        let mut body = View { hurt: vec![Sweep { from: step.to, ..step }], ..Default::default() };
        body.sweep_from(&[Sweep { to: step.from, ..step }]);
        assert!(impact(jab, body.hurt[0]).is_some());
    }

    #[test]
    fn body_push_uses_limb_positions_and_vertical_clearance() {
        let body = |p| Sweep { from: p, to: p, radius: 0.2 };
        let a = [body(Vec3::new(0.5, 0.7, 0.0))];
        let b = [body(Vec3::new(0.6, 0.7, 0.0))];
        assert!((body_overlap(&a, &b, Vec3::X) - 0.3).abs() < 1e-6);
        let airborne = [body(Vec3::new(0.6, 1.2, 0.0))];
        assert_eq!(body_overlap(&a, &airborne, Vec3::X), 0.0);
    }

    #[test]
    fn standing_grabs_bypass_guard_but_miss_crouch_air_and_invulnerability() {
        let grab = Grab { low: false, name: "grab".into(), volumes: vec![Sweep { from: Vec3::new(-1.0, 1.0, 0.0), to: Vec3::new(1.0, 1.0, 0.0), radius: 0.0 }] };
        let standing = View { health: 10000, guard: true, hurt: vec![Sweep { from: Vec3::Y, to: Vec3::Y, radius: 0.2 }], ..Default::default() };
        assert!(grab.touches(&standing));
        let low = Grab { low: true, ..grab.clone() };
        assert!(!low.touches(&standing));
        assert!(low.touches(&View { crouch: true, ..standing.clone() }));
        assert!(!low.touches(&View { crouch: true, air: true, ..standing.clone() }));
        for victim in [
            View { crouch: true, ..standing.clone() },
            View { air: true, ..standing.clone() },
            View { down: true, ..standing.clone() },
            View { invulnerable: true, ..standing.clone() },
            View { health: 0, ..standing.clone() },
        ] {
            assert!(!grab.touches(&victim));
        }
    }

    #[test]
    fn swept_contacts_trade_and_respect_guard_height() {
        let attack = Attack {
            name: "jab".into(),
            level: Level::High,
            damage: 500,
            native_damage: 10,
            impulses: None,
            turn: None,
            limb: 0,
            stun: 12,
            knockdown: false,
            counter_knockdown: false,
            rise: None,
            counter_stun: 12,
            guard_stun: 12,
            kick: None,
            counter_damage: 600,
            unblockable: false,
            volumes: vec![Sweep { from: Vec3::new(-1.0, 1.0, 0.0), to: Vec3::new(1.0, 1.0, 0.0), radius: 0.05 }],
        };
        let a = View { position: Vec3::NEG_X, forward: Vec3::X, health: 10000, hurt: vec![Sweep { from: Vec3::Y, to: Vec3::Y, radius: 0.2 }], attack: Some(attack), ..Default::default() };
        let mut b = View { position: Vec3::X, forward: Vec3::NEG_X, ..a.clone() };
        let trade = contacts([&a, &b]);
        assert_eq!(trade.len(), 2);
        assert!(trade[0].point.distance(Vec3::new(-0.2, 1., 0.)) < 1e-5);
        b.guard = true;
        assert!(contacts([&a, &b])[0].blocked);
        b.crouch = true;
        assert!(!contacts([&a, &b]).iter().any(|c| c.attacker == 0));
        b.crouch = false;
        b.forward = Vec3::X;
        assert!(!contacts([&a, &b])[0].blocked);
    }
}
