//! The master chain: the effects of `Project::master_effects`, on the finished picture.
//!
//! ```text
//! every layer composited -> device 1 -> device 2 -> ... -> master opacity, blackout, the stage
//! ```
//!
//! Unlike a clip's effects, which are one pass with a fixed order inside, each device here is a
//! pass of its own, so the order of the chain is what is seen: mirroring a datamosh is not
//! datamoshing a mirror.
//!
//! # Targets
//!
//! Most devices only need the picture before them and draw in one shared target, each over the
//! last. Three cases need a target of their own: the Mosh and the Echo, which read their own last
//! picture, and whatever comes right before the Mosh, which reads the last picture of its input
//! from that input's back image and so needs it written once a frame.
//!
//! # Flashes
//!
//! The Strobe effect caps its own rate, but a Mix that follows the music could switch the Strobe
//! or the Negative of the whole stage as fast as the onsets come. [`FlashGate`] keeps the starts
//! of their rises as far apart as `mosh_render::FLASH_INTERVAL` keeps full-frame flashes.

use mosh_core::{AnalysisFrame, EffectKind, EffectSlot};
use mosh_render::{FLASH_INTERVAL, FrameRecorder, LayerTarget, RenderError};

use crate::effects::EffectChain;
use crate::mosh::MoshPass;

/// Below this an effect does nothing that can be seen (the mosh's own limit).
const MIN_AMOUNT: f32 = 0.001;

/// Which target holds the chain's picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum At {
    Shared,
    Own(EffectKind),
}

/// The target of one device, kept while the device is in the chain.
struct Own {
    kind: EffectKind,
    target: LayerTarget,
    /// It drew last frame, so what it holds is its own last picture.
    drew: bool,
}

/// The master chain's GPU state. Allocates nothing until a show has a device on its master.
#[derive(Default)]
pub struct MasterChain {
    effects: Option<EffectChain>,
    mosh: Option<MoshPass>,
    shared: Option<LayerTarget>,
    own: Vec<Own>,
    negative: FlashGate,
    strobe: FlashGate,
    last: Option<At>,
}

impl MasterChain {
    pub fn new() -> MasterChain {
        MasterChain::default()
    }

    /// Runs `devices` over `source`, in order, and remembers where the result is
    /// ([`MasterChain::output`]). Returns whether anything was drawn.
    ///
    /// Call it once per composited frame, with an empty slice too. `source` must be written
    /// exactly once between two calls.
    pub fn apply(
        &mut self,
        rec: &mut FrameRecorder<'_>,
        source: &LayerTarget,
        devices: &[EffectSlot],
        frame: &AnalysisFrame,
        t: f32,
        flow: Option<&LayerTarget>,
    ) -> Result<bool, RenderError> {
        self.last = None;
        // Each kind once: its state is kept by kind. The gates see every frame of a device,
        // also the ones it sits out.
        let mut chain: Vec<EffectSlot> = Vec::with_capacity(devices.len());
        for device in devices {
            if chain.iter().any(|slot| slot.kind == device.kind) {
                continue;
            }
            let amount = match device.kind {
                EffectKind::Negative => self.negative.pass(device.amount, frame.time_s),
                EffectKind::Strobe => self.strobe.pass(device.amount, frame.time_s),
                _ => device.amount,
            };
            chain.push(EffectSlot { amount, ..*device });
        }
        let gone = |own: &Own| !chain.iter().any(|slot| slot.kind == own.kind);
        if self.own.iter().any(gone) {
            // The last frames may still be reading it.
            rec.gpu().wait_idle();
            self.own.retain(|own| !gone(own));
        }
        chain.retain(|slot| slot.amount > MIN_AMOUNT);
        for own in &mut self.own {
            own.drew &= chain.iter().any(|slot| slot.kind == own.kind);
        }
        if !chain.iter().any(|slot| slot.kind == EffectKind::Mosh)
            && let Some(mosh) = self.mosh.as_mut()
        {
            // As on a clip: a mosh that stops forgets its picture, and starts again from a clean
            // one instead of bringing back an old one.
            mosh.invalidate(0);
        }

        for (index, slot) in chain.iter().enumerate() {
            let feeds_mosh = chain.get(index + 1).is_some_and(|next| next.kind == EffectKind::Mosh);
            let at = if feeds_mosh || matches!(slot.kind, EffectKind::Mosh | EffectKind::Echo) {
                At::Own(slot.kind)
            } else {
                At::Shared
            };
            self.make(rec, at, source)?;
            let src = self
                .last
                .and_then(|last| target(&self.shared, &self.own, last))
                .unwrap_or(source);
            let dst = target(&self.shared, &self.own, at).expect("made above");
            let drawn = if slot.kind == EffectKind::Mosh {
                if self.mosh.is_none() {
                    self.mosh = Some(MoshPass::new(rec.gpu(), dst.width(), dst.height())?);
                }
                let mosh = self.mosh.as_mut().expect("made above");
                mosh.set_freeze(0, MoshPass::bloom_freeze(slot.param, frame.bar_phase));
                mosh.apply(rec, 0, src, dst, slot.amount, frame, flow)?
            } else {
                if self.effects.is_none() {
                    self.effects = Some(EffectChain::new(rec.gpu())?);
                }
                let effects = self.effects.as_mut().expect("made above");
                effects.apply(rec, src, dst, std::slice::from_ref(slot), frame, t)?
            };
            if drawn {
                self.last = Some(at);
            }
        }
        Ok(self.last.is_some())
    }

    /// The picture after the last device, or `None` when no device drew: then it is the source.
    pub fn output(&self) -> Option<&LayerTarget> {
        self.picture()
    }

    /// The chain did not run this frame: what the devices remember is no longer the last frame.
    pub fn reset(&mut self) {
        self.last = None;
        for own in &mut self.own {
            own.drew = false;
        }
        if let Some(mosh) = self.mosh.as_mut() {
            mosh.invalidate(0);
        }
    }

    fn picture(&self) -> Option<&LayerTarget> {
        target(&self.shared, &self.own, self.last?)
    }

    /// The target a device draws in, at the source's size, and cleared for an Echo that starts.
    fn make(
        &mut self,
        rec: &mut FrameRecorder<'_>,
        at: At,
        source: &LayerTarget,
    ) -> Result<(), RenderError> {
        let (width, height) = (source.width(), source.height());
        let At::Own(kind) = at else {
            self.shared
                .get_or_insert_with(|| LayerTarget::new(rec.gpu(), width, height));
            return Ok(());
        };
        let index = match self.own.iter().position(|own| own.kind == kind) {
            Some(index) => index,
            None => {
                self.own.push(Own {
                    kind,
                    target: LayerTarget::new(rec.gpu(), width, height),
                    drew: false,
                });
                self.own.len() - 1
            }
        };
        let own = &mut self.own[index];
        if kind == EffectKind::Echo && !own.drew {
            rec.clear(&own.target)?;
        }
        own.drew = true;
        Ok(())
    }
}

fn target<'a>(shared: &'a Option<LayerTarget>, own: &'a [Own], at: At) -> Option<&'a LayerTarget> {
    match at {
        At::Shared => shared.as_ref(),
        At::Own(kind) => own.iter().find(|own| own.kind == kind).map(|own| &own.target),
    }
}

/// Lets an amount fall at any time, and start to rise again only [`FLASH_INTERVAL`] after it last
/// started to.
#[derive(Clone, Copy, Debug, Default)]
struct FlashGate {
    value: f32,
    rising: bool,
    started: Option<f64>,
}

impl FlashGate {
    fn pass(&mut self, wanted: f32, now: f64) -> f32 {
        if wanted <= self.value {
            // Level is not the end of a rise: a knob that rests on the way up goes on from there.
            self.rising &= wanted == self.value;
        } else {
            let due = self.started.is_none_or(|started| {
                // A clock that went back has started over.
                !(0.0..FLASH_INTERVAL.as_secs_f64()).contains(&(now - started))
            });
            if !self.rising && !due {
                return self.value;
            }
            if !self.rising {
                self.started = Some(now);
                self.rising = true;
            }
        }
        self.value = wanted;
        wanted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How many times the gated amount starts to rise in `seconds` of `signal`, at 60 fps.
    fn rises(seconds: f64, signal: impl Fn(f64) -> f32) -> Vec<f64> {
        let mut gate = FlashGate::default();
        let mut last = 0.0;
        let mut up = false;
        let mut starts = Vec::new();
        for frame in 0..(seconds * 60.0) as usize {
            let now = frame as f64 / 60.0;
            let value = gate.pass(signal(now), now);
            if value > last && !up {
                starts.push(now);
                up = true;
            } else if value < last {
                up = false;
            }
            last = value;
        }
        starts
    }

    #[test]
    fn a_fast_signal_flashes_no_faster_than_the_limit() {
        // Eight hits a second.
        let starts = rises(4.0, |now| (1.0 - (now * 8.0).fract()) as f32);
        assert!(starts.len() >= 5, "it still moves: {starts:?}");
        for pair in starts.windows(2) {
            assert!(pair[1] - pair[0] >= 0.4 - 1e-9, "{pair:?}");
        }
    }

    #[test]
    fn a_slow_signal_passes_as_it_is() {
        let mut gate = FlashGate::default();
        for frame in 0..240 {
            let now = f64::from(frame) / 60.0;
            let wanted = (0.5 - 0.5 * (now * std::f64::consts::TAU).cos()) as f32;
            assert_eq!(gate.pass(wanted, now), wanted);
        }
    }
}
