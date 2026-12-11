//! Project time: at a fixed rate, time is `frame / fps` whatever way a frame is
//! reached; in real time it follows the wall clock. Mirrors the TypeScript
//! player's clock.

/// Longest step real-time playback takes, so a stall doesn't jump ahead.
const MAX_REALTIME_DELTA: f64 = 0.1;
/// Longest catch-up fixed-rate playback does after a stall.
const MAX_FIXED_CATCH_UP: f64 = 1.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Timing {
    /// Frames per second: the rate of fixed-rate playback and exports.
    pub fps: f64,
    /// Draw on every display refresh, time following the wall clock.
    pub realtime: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Clock {
    pub time: f64,
    pub delta: f64,
    pub frame: u64,
    pub timing: Timing,
    /// Wall-clock seconds since the current fixed-rate frame was due; negative when it was drawn early.
    carry: f64,
    /// The time of the frame last drawn, which playback's delta counts from.
    drawn_at: Option<f64>,
}

impl Clock {
    pub fn new(timing: Timing) -> Self {
        Self {
            time: 0.0,
            delta: 0.0,
            frame: 0,
            timing,
            carry: 0.0,
            drawn_at: None,
        }
    }

    pub fn frame_duration(&self) -> f64 {
        1.0 / self.timing.fps
    }

    /// Advances by `elapsed` wall-clock seconds; returns whether a new frame is due.
    pub fn tick(&mut self, elapsed: f64) -> bool {
        if self.timing.realtime {
            let step = if elapsed > 0.0 {
                elapsed.min(MAX_REALTIME_DELTA)
            } else {
                0.0
            };
            self.time += step;
            self.delta = self.time - self.drawn_at.unwrap_or(self.time - step);
            self.frame += 1;
            return true;
        }
        let wall = elapsed.max(0.0);
        self.carry = (self.carry + wall).min(MAX_FIXED_CATCH_UP);
        // Leads by half an interval, so animation frames that jitter around the
        // due time don't skip a draw.
        let lead = wall.min(self.frame_duration()) / 2.0;
        // The epsilon absorbs float error in elapsed times summing to exactly a frame.
        let steps = ((self.carry + lead) * self.timing.fps + 1e-6).floor() as i64;
        if steps == 0 {
            return false;
        }
        self.carry -= steps as f64 / self.timing.fps;
        self.set_frame((self.frame as i64 + steps).max(0) as u64);
        if let Some(drawn) = self.drawn_at
            && self.time > drawn
        {
            self.delta = self.time - drawn;
        }
        true
    }

    /// The current frame was drawn: the next delta counts from it.
    pub fn drawn(&mut self) {
        self.drawn_at = Some(self.time);
    }

    /// Jumps to `time` seconds; at a fixed rate, to the frame showing it.
    pub fn seek(&mut self, time: f64) {
        self.carry = 0.0;
        self.drawn_at = None;
        let clamped = time.max(0.0);
        if self.timing.realtime {
            self.time = clamped;
            self.frame = (clamped * self.timing.fps).floor() as u64;
            self.delta = 0.0;
        } else {
            self.set_frame((clamped * self.timing.fps + 1e-6).floor() as u64);
        }
    }

    /// Moves by whole frames (of `fps`, in real time too).
    pub fn step(&mut self, frames: i64) {
        self.carry = 0.0;
        self.drawn_at = None;
        if self.timing.realtime {
            self.time = (self.time + frames as f64 * self.frame_duration()).max(0.0);
            self.frame = (self.frame as i64 + frames).max(0) as u64;
        } else {
            self.set_frame((self.frame as i64 + frames).max(0) as u64);
        }
    }

    /// Re-snaps to the new timing's frame grid.
    pub fn set_timing(&mut self, timing: Timing) {
        self.timing = timing;
        self.seek(self.time);
    }

    fn set_frame(&mut self, frame: u64) {
        self.frame = frame;
        self.time = frame as f64 / self.timing.fps;
        self.delta = self.frame_duration();
    }
}
