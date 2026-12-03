//! Second-order Butterworth high-pass, in transposed direct form II.

use std::f64::consts::{PI, SQRT_2};

use super::{Frame, RATE};

#[derive(Clone)]
pub struct HighPass {
    cutoff: f32,
    b: [f64; 3],
    a: [f64; 2],
    z: [f64; 2],
}

impl HighPass {
    pub fn new(cutoff: f32) -> Self {
        let mut filter = Self {
            cutoff: 0.0,
            b: [0.0; 3],
            a: [0.0; 2],
            z: [0.0; 2],
        };
        filter.set_cutoff(cutoff);
        filter
    }

    pub fn set_cutoff(&mut self, cutoff: f32) {
        let cutoff = cutoff.clamp(40.0, 200.0);
        if cutoff == self.cutoff {
            return;
        }
        let k = (PI * f64::from(cutoff) / RATE as f64).tan();
        let k2 = k * k;
        let n = 1.0 / (1.0 + SQRT_2 * k + k2);
        self.b = [n, -2.0 * n, n];
        self.a = [2.0 * (k2 - 1.0) * n, (1.0 - SQRT_2 * k + k2) * n];
        self.cutoff = cutoff;
    }

    pub fn process(&mut self, frame: &mut Frame) {
        for sample in frame {
            let input = f64::from(*sample);
            let output = self.b[0] * input + self.z[0];
            self.z[0] = self.b[1] * input - self.a[0] * output + self.z[1];
            self.z[1] = self.b[2] * input - self.a[1] * output;
            *sample = output as f32;
        }
        // Keep the filter out of the denormal range during digital silence.
        for state in &mut self.z {
            if state.abs() < 1e-20 {
                *state = 0.0;
            }
        }
    }
}
