use std::{f32::consts::TAU, io::Cursor, time::Instant};

use noisetrim::dsp::{
    DELAY_SAMPLES, Frame, HOP, Params, Pipeline, RATE, butterworth::HighPass, rms,
};

fn tone(hop: usize, hz: f32, amplitude: f32) -> Frame {
    std::array::from_fn(|i| amplitude * (TAU * hz * (hop * HOP + i) as f32 / RATE as f32).sin())
}

fn speech() -> Vec<f32> {
    hound::WavReader::new(Cursor::new(include_bytes!("fixtures/speech.wav")))
        .unwrap()
        .into_samples::<i16>()
        .map(|sample| f32::from(sample.unwrap()) / 32768.0)
        .collect()
}

fn noise(seed: &mut u32) -> f32 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 17;
    *seed ^= *seed << 5;
    (*seed as f64 / u32::MAX as f64 * 2.0 - 1.0) as f32
}

fn powers(input: &[f32]) -> f64 {
    input.iter().map(|&x| f64::from(x).powi(2)).sum()
}

#[test]
fn butterworth_response() {
    for (hz, expected, tolerance) in [(20.0, -24.1, 0.6), (80.0, -3.0, 0.3), (1_000.0, 0.0, 0.08)] {
        let mut filter = HighPass::new(80.0);
        let mut source = Vec::new();
        let mut output = Vec::new();
        for hop in 0..100 {
            let frame = tone(hop, hz, 0.25);
            let mut wet = frame;
            filter.process(&mut wet);
            if hop >= 50 {
                source.extend(frame);
                output.extend(wet);
            }
        }
        let attenuation = 10.0 * (powers(&output) / powers(&source)).log10();
        eprintln!("Butterworth {hz} Hz: {attenuation:.2} dB");
        assert!(
            (attenuation - expected).abs() <= tolerance,
            "{hz}: {attenuation}"
        );
    }
}

#[test]
fn dpdfnet_reduces_more_noise_at_higher_strength() {
    let moderate_params = Params {
        high_pass: false,
        attenuation: 6,
        ..Params::default()
    };
    let strong_params = Params {
        attenuation: 48,
        ..moderate_params
    };
    let mut moderate = Pipeline::new(moderate_params).unwrap();
    let mut strong = moderate.clone();
    let voice = speech();
    let mut seed = 8;
    let mut dry_power = 0.0;
    let mut moderate_power = 0.0;
    let mut strong_power = 0.0;
    let mut speech_power = 0.0;
    // Adapt on a speech/noise mixture, then measure a noise-only interval.
    for hop in 0..500 {
        let input = std::array::from_fn(|i| {
            let index = hop * HOP + i;
            let hiss = 0.026 * noise(&mut seed);
            if hop < 210 {
                voice[index % voice.len()] * 0.65 + hiss
            } else {
                hiss
            }
        });
        let (wet, _) = strong.process(&input, strong_params).unwrap();
        let (soft, _) = moderate.process(&input, moderate_params).unwrap();
        assert!(wet.iter().chain(&soft).all(|s| s.is_finite()));
        if (10..210).contains(&hop) {
            speech_power += powers(&wet);
        }
        if hop >= 350 {
            dry_power += powers(&input);
            moderate_power += powers(&soft);
            strong_power += powers(&wet);
        }
    }
    let moderate_db = 10.0 * (moderate_power / dry_power).log10();
    let strong_db = 10.0 * (strong_power / dry_power).log10();
    eprintln!(
        "DPDFNet-2 noise RMS difference: {moderate_db:.2} dB at 6 dB limit, {strong_db:.2} dB at 48 dB limit"
    );
    assert!(speech_power > 0.0);
    assert!(moderate_db < 0.0);
    assert!(strong_db < moderate_db);
}

#[test]
fn quiet_speech_survives_denoising_and_auto_gain() {
    let speech = speech();
    let speech_rms = (powers(&speech) / speech.len() as f64).sqrt() as f32;
    let scale = 0.001 / speech_rms; // −60 dBFS
    let start = RATE / 3;
    let end = start + speech.len();
    let default = Params {
        auto_gain: true,
        ..Params::default()
    };
    let template = Pipeline::new(default).unwrap();

    for attenuation in [18, default.attenuation] {
        let params = Params {
            attenuation,
            ..default
        };
        let mut chain = template.clone();
        let mut output = Vec::new();
        for hop in 0..(end + DELAY_SAMPLES).div_ceil(HOP) {
            let input = std::array::from_fn(|i| {
                (hop * HOP + i)
                    .checked_sub(start)
                    .and_then(|index| speech.get(index))
                    .copied()
                    .unwrap_or_default()
                    * scale
            });
            let (block, _) = chain.process(&input, params).unwrap();
            output.extend(block);
        }
        let input_power = powers(&speech) * f64::from(scale).powi(2);
        let output_power = powers(&output[start + DELAY_SAMPLES..end + DELAY_SAMPLES]);
        let change = 10.0 * (output_power / input_power).log10();
        eprintln!("Quiet speech at {attenuation} dB strength: {change:+.1} dB");
        assert!(change.is_finite(), "Quiet speech did not reach the output");
    }
}

#[test]
fn chain_bypass_and_live_auto_gain_switches_keep_the_same_delay() {
    let bypass = Params {
        high_pass: false,
        denoise: false,
        ..Params::default()
    };
    let enabled = Params {
        auto_gain: true,
        ..bypass
    };
    let delay = RATE * 50 / 1_000;
    for initial in [bypass, enabled] {
        let mut chain = Pipeline::new(initial).unwrap();
        let mut input = Vec::new();
        let mut output = Vec::new();
        for hop in 0..40 {
            let raw = tone(hop, 440.0, 0.15);
            let params = if (10..30).contains(&hop) {
                enabled
            } else {
                initial
            };
            input.extend(raw);
            output.extend(chain.process(&raw, params).unwrap().0);
            assert_eq!(chain.delay_samples(), delay);
        }
        assert!(output[..delay].iter().all(|&x| x == 0.0));
        for (&dry, &wet) in input.iter().zip(&output[delay..]) {
            assert_eq!(dry.is_sign_positive(), wet.is_sign_positive());
        }
        assert!(output[delay + 1] > 0.0);
    }

    let zero_attenuation = Params {
        denoise: true,
        attenuation: 0,
        ..bypass
    };
    let pulse = [0.125; HOP];
    let mut chain = Pipeline::new(bypass).unwrap();
    let mut output = chain.process(&pulse, zero_attenuation).unwrap().0.to_vec();
    while output.len() < delay + HOP {
        output.extend(chain.process(&[0.0; HOP], zero_attenuation).unwrap().0);
    }
    assert_eq!(output[delay..delay + HOP], pulse);
}

#[test]
fn full_chain_retains_speech_and_removes_noise_during_pauses() {
    let params = Params::default();
    let mut chain = Pipeline::new(params).unwrap();
    let voice = speech();
    let mut seed = 0xacf8367a;
    let mut pause_input = 0.0;
    let mut pause_output = 0.0;
    let mut speech_input = 0.0;
    let mut speech_output = 0.0;
    let mut times = Vec::new();
    for hop in 0..900 {
        let raw = std::array::from_fn(|i| {
            let t = (hop * HOP + i) as f32 / RATE as f32;
            let speech_i = (hop * HOP + i).checked_sub(RATE / 2);
            let voiced = speech_i
                .and_then(|j| voice.get(j))
                .copied()
                .unwrap_or_default();
            voiced * 0.7 + 0.027 * noise(&mut seed) + 0.06 * (TAU * 30.0 * t).sin()
        });
        let start = Instant::now();
        let (clean, _) = chain.process(&raw, params).unwrap();
        times.push(start.elapsed().as_secs_f64());
        if (80..390).contains(&hop) {
            speech_input += powers(&raw);
            speech_output += powers(&clean);
        }
        if hop >= 550 {
            pause_input += powers(&raw);
            pause_output += powers(&clean);
        }
    }
    let speech_change = 10.0 * (speech_output / speech_input).log10();
    let pause_change = 10.0 * (pause_output.max(1e-8) / pause_input).log10();
    let mean_ms = times.iter().sum::<f64>() * 1000.0 / times.len() as f64;
    times.sort_by(f64::total_cmp);
    let p95 = 1000.0 * times[times.len() * 95 / 100];
    eprintln!(
        "Full chain: speech+noise RMS {speech_change:.1} dB, pause RMS {pause_change:.1} dB, DSP mean {mean_ms:.3} ms/hop, p95 {p95:.3} ms/hop"
    );
    assert!(speech_change.is_finite());
    assert!(pause_change < 0.0 && pause_change < speech_change);
}

#[test]
fn agc2_boosts_quiet_speech_limits_peaks_and_leaves_steady_noise_quiet() {
    let bypass = Params {
        high_pass: false,
        denoise: false,
        ..Params::default()
    };
    let enabled = Params {
        auto_gain: true,
        ..bypass
    };
    let mut chain = Pipeline::new(enabled).unwrap();
    let clip = speech();
    let gain = 10.0_f32.powf((-34.0 - rms(&clip)) / 20.0);
    let samples: Vec<_> = clip
        .iter()
        .cycle()
        .take(RATE * 10)
        .map(|s| s * gain)
        .collect();
    let mut output = Vec::new();
    for input in samples.as_chunks::<HOP>().0 {
        output.extend(chain.process(input, enabled).unwrap().0);
    }
    let start = RATE * 6;
    let end = output.len();
    let boost =
        rms(&output[start..end]) - rms(&samples[start - DELAY_SAMPLES..end - DELAY_SAMPLES]);
    assert!(
        (3.0..=18.0).contains(&boost),
        "AGC2 speech boost: {boost:.1} dB"
    );

    let mut transient = [0.0; HOP];
    transient[HOP / 2] = 0.99;
    chain.process(&transient, enabled).unwrap();
    let silence = [0.0; HOP];
    for _ in 1..DELAY_SAMPLES / HOP {
        chain.process(&silence, enabled).unwrap();
    }
    let (limited, _) = chain.process(&silence, enabled).unwrap();
    assert!((0.55..=0.892).contains(&limited[HOP / 2].abs()));

    let mut seed = 49;
    let noise_amplitude = 10.0_f32.powf(-55.0 / 20.0) * 3.0_f32.sqrt();
    let mut fresh = Pipeline::new(enabled).unwrap();
    let mut noise_after_speech = Vec::new();
    let mut noise_only = Vec::new();
    for hop in 0..800 {
        let raw = std::array::from_fn(|_| noise(&mut seed) * noise_amplitude);
        let (after_speech, _) = chain.process(&raw, enabled).unwrap();
        let (quiet, _) = fresh.process(&raw, enabled).unwrap();
        if hop >= 600 {
            noise_after_speech.extend(after_speech);
            noise_only.extend(quiet);
        }
    }
    let steady_noise_dbfs = rms(&noise_only);
    let after_speech_dbfs = rms(&noise_after_speech);
    eprintln!(
        "AGC2 noise-only {steady_noise_dbfs:.1} dBFS, after speech {after_speech_dbfs:.1} dBFS"
    );
    assert!((-60.0..=-53.0).contains(&steady_noise_dbfs));
    assert!((-60.0..=-45.0).contains(&after_speech_dbfs));
}
