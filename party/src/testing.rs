//! A match over several computers in one process, with late and overtaking packets.
#![allow(clippy::unwrap_used, clippy::panic)] // tests: a failure stops them
use crate::Net;
use kumite_net::driver::{NetAddr, NetPlay, Request};
use ok_pak_common::input::Pad;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// The packets on their way: when each arrives (a tick), from whom, to whom.
type Wire = Rc<RefCell<Vec<(u32, u8, u8, ggrs::Message)>>>;

/// Each packet takes 2 to 7 ticks: they overtake each other.
struct Pipe {
    me: u8,
    wire: Wire,
    now: Rc<Cell<u32>>,
    rng: u32,
}

impl ggrs::NonBlockingSocket<NetAddr> for Pipe {
    fn send_to(&mut self, msg: &ggrs::Message, addr: &NetAddr) {
        if let NetAddr::Seat(to) = *addr {
            self.rng = self.rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            self.wire.borrow_mut().push((self.now.get() + 2 + (self.rng >> 24) % 6, self.me, to, msg.clone()));
        }
    }
    fn receive_all_messages(&mut self) -> Vec<(NetAddr, ggrs::Message)> {
        let mut wire = self.wire.borrow_mut();
        let (due, later): (Vec<_>, Vec<_>) = std::mem::take(&mut *wire).into_iter().partition(|m| m.2 == self.me && m.0 <= self.now.get());
        *wire = later;
        due.into_iter().map(|m| (NetAddr::Seat(m.1), m.3)).collect()
    }
}

/// Another pad every 7 ticks, walking at the others now and then: the guesses miss.
fn pad(player: u32, tick: u32) -> Pad {
    let mut x = (tick / 7).wrapping_mul(0x9E37_79B9) ^ (player + 1).wrapping_mul(0x85EB_CA6B);
    x = (x ^ x >> 15).wrapping_mul(0x2C1B_3C6D);
    x ^= x >> 13;
    let b = |k: u32| x >> k & 1 != 0;
    Pad { up: b(3) && b(4) && b(5), down: b(5) && b(6), left: b(7) && b(1), right: b(8) && !b(7), buttons: (x >> 9) as u8 & 7, start: x >> 20 == 0 }
}

/// `game` on `n` computers for `frames`: the same on all of them at every frame once the guesses are put right.
pub fn alike<G: Clone + 'static>(game: G, n: u8, frames: usize, hash: fn(&G) -> u64, step: &dyn Fn(&mut G, &[Pad])) -> G {
    let (wire, now): (Wire, Rc<Cell<u32>>) = Default::default();
    let mut all: Vec<(Net<G>, G, Vec<u64>)> = (0..n)
        .map(|me| {
            let players: Vec<_> = (0..n).map(|p| (p != me).then_some(NetAddr::Seat(p))).collect();
            let mut net = NetPlay::p2p(Pipe { me, wire: wire.clone(), now: now.clone(), rng: u32::from(me) + 1 }, &players).unwrap();
            net.peers_loading = false;
            (Net(net), game.clone(), Vec::new())
        })
        .collect();
    let mut back = 0;
    for tick in 0..frames as u32 * 4 {
        now.set(tick);
        for (me, (net, g, sums)) in all.iter_mut().enumerate() {
            for r in net.0.tick(&[pad(me as u32, tick)]) {
                back += usize::from(matches!(r, Request::LoadGameState { .. }));
                let plays = matches!(r, Request::AdvanceFrame { .. });
                net.run(g, vec![r], hash, step);
                if plays {
                    let f = net.0.frame() as usize;
                    sums.resize(sums.len().max(f), 0);
                    sums[f - 1] = hash(g);
                }
            }
            assert!(net.0.gone.is_none() && !net.0.status.starts_with("DESYNC"), "computer {me}: {}", net.0.status);
        }
        if all.iter().all(|a| a.2.len() >= frames + 12) {
            break;
        }
    }
    assert!(back > 100, "only {back} times back");
    for a in &all {
        assert!(a.2.len() >= frames, "only {} frames", a.2.len());
        assert_eq!((0..frames).find(|&f| a.2[f] != all[0].2[f]), None, "the first frame that differs");
    }
    all.swap_remove(0).1
}
