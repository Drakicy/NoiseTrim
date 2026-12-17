use crate::dsp::{Frame, HOP};

// Group delay on the 48 kHz side of the FIR, in either direction.
pub(super) const FILTER_DELAY: usize = (FILTER.len() - 1) / 2;

// Unity-gain low-pass FIR for the 3:1 sample-rate change.
const FILTER: [f32; 61] = [
    0.0,
    -5.075_758e-4,
    -7.171_615e-4,
    0.0,
    1.275_830_9e-3,
    1.636_325_7e-3,
    0.0,
    -2.551_690_2e-3,
    -3.121_165_8e-3,
    0.0,
    4.526_423e-3,
    5.382_747e-3,
    0.0,
    -7.467_288_5e-3,
    -8.729_113e-3,
    0.0,
    1.180_763_6e-2,
    1.369_067e-2,
    0.0,
    -1.839_848_8e-2,
    -2.138_583e-2,
    0.0,
    2.934_103_8e-2,
    3.484_134e-2,
    0.0,
    -5.182_809e-2,
    -6.626_323_6e-2,
    0.0,
    1.365_522_1e-1,
    2.751_477_4e-1,
    3.335_354e-1,
    2.751_477_4e-1,
    1.365_522_1e-1,
    0.0,
    -6.626_323_6e-2,
    -5.182_809e-2,
    0.0,
    3.484_134e-2,
    2.934_103_8e-2,
    0.0,
    -2.138_583e-2,
    -1.839_848_8e-2,
    0.0,
    1.369_067e-2,
    1.180_763_6e-2,
    0.0,
    -8.729_113e-3,
    -7.467_288_5e-3,
    0.0,
    5.382_747e-3,
    4.526_423e-3,
    0.0,
    -3.121_165_8e-3,
    -2.551_690_2e-3,
    0.0,
    1.636_325_7e-3,
    1.275_830_9e-3,
    0.0,
    -7.171_615e-4,
    -5.075_758e-4,
    0.0,
];

pub(super) struct Downsample {
    history: [f32; 60],
}

impl Default for Downsample {
    fn default() -> Self {
        Self { history: [0.0; 60] }
    }
}

impl Downsample {
    pub(super) fn run(&mut self, input: &Frame) -> [f32; HOP / 3] {
        let mut block = [0.0; HOP + 60];
        block[..60].copy_from_slice(&self.history);
        block[60..].copy_from_slice(input);
        self.history.copy_from_slice(&block[HOP..]);
        std::array::from_fn(|i| {
            block[i * 3..][..FILTER.len()]
                .iter()
                .zip(FILTER)
                .map(|(sample, coefficient)| sample * coefficient)
                .sum()
        })
    }
}

#[derive(Default)]
pub(super) struct Upsample {
    history: [f32; 20],
}

impl Upsample {
    pub(super) fn run<const N: usize>(&mut self, input: &[f32; N], mut append: impl FnMut(f32)) {
        for &sample in input {
            for phase in 0..3 {
                let mut value = sample * FILTER[phase];
                for (&previous, &coefficient) in self
                    .history
                    .iter()
                    .rev()
                    .zip(FILTER[phase + 3..].iter().step_by(3))
                {
                    value += previous * coefficient;
                }
                append(3.0 * value);
            }
            self.history.copy_within(1.., 0);
            self.history[19] = sample;
        }
    }
}
