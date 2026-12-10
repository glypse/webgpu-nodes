//! Cubic Bezier evaluation and subdivision for curve segments.
//!
//! The operations keep the same order of floating-point operations as the
//! library they replaced, so curve results stay bit-identical and the
//! generated WGSL keeps matching them.

use crate::curve::Vec2;

/// A cubic Bezier segment: start, two control points, end.
#[derive(Clone, Copy, Debug)]
pub struct Cubic {
    pub p0: Vec2,
    pub p1: Vec2,
    pub p2: Vec2,
    pub p3: Vec2,
}

impl Cubic {
    /// The point at parameter `t`, with Bernstein weights in the order the
    /// shader uses them.
    pub fn eval(&self, t: f64) -> Vec2 {
        let mt = 1.0 - t;
        self.p0 * (mt * mt * mt)
            + (self.p1 * (mt * mt * 3.0) + (self.p2 * (mt * 3.0) + self.p3 * t) * t) * t
    }

    /// The part between parameters `t0` and `t1`, as a cubic of its own. The
    /// inner control points are the endpoints moved along the derivative, so
    /// the piece keeps the original's tangents at both ends.
    pub fn subsegment(&self, t0: f64, t1: f64) -> Cubic {
        let p0 = self.eval(t0);
        let p3 = self.eval(t1);
        let scale = (t1 - t0) * (1.0 / 3.0);
        let p1 = p0 + self.derivative(t0) * scale;
        let p2 = p3 - self.derivative(t1) * scale;
        Cubic { p0, p1, p2, p3 }
    }

    /// The derivative at `t`: three times the quadratic through the
    /// differences of the control points.
    fn derivative(&self, t: f64) -> Vec2 {
        let d0 = (self.p1 - self.p0) * 3.0;
        let d1 = (self.p2 - self.p1) * 3.0;
        let d2 = (self.p3 - self.p2) * 3.0;
        let mt = 1.0 - t;
        d0 * (mt * mt) + (d1 * (mt * 2.0) + d2 * t) * t
    }
}
