use std::{f32::consts::TAU, io::Cursor, time::Instant};

use noisetrim::dsp::{
    DELAY_SAMPLES, Frame, HOP, Params, Pipeline, RATE,
    butterworth::HighPass,
    deepfilternet::{DELAY_HOPS, Denoiser},
    rms,
    silero::{CHUNK, Decimator, Detector, Gate},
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
fn deepfilternet_reduces_stationary_noise_and_respects_the_limit() {
    let mut moderate = Denoiser::new().unwrap();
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
        let mut wet = [0.0; HOP];
        let mut soft = [0.0; HOP];
        strong.process(&input, &mut wet, 48.0).unwrap();
        moderate.process(&input, &mut soft, 6.0).unwrap();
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
        "DeepFilterNet noise RMS difference: {moderate_db:.2} dB at 6 dB limit, {strong_db:.2} dB at 48 dB limit"
    );
    assert!(speech_power > 1.0);
    assert!((-7.5..=-3.0).contains(&moderate_db));
    assert!(strong_db < moderate_db - 5.0);
}

#[test]
fn quiet_speech_survives_denoising_and_the_voice_gate() {
    let speech = speech();
    let speech_rms = (powers(&speech) / speech.len() as f64).sqrt() as f32;
    let scale = 0.001 / speech_rms; // −60 dBFS
    let start = RATE / 3;
    let end = start + speech.len();
    let default = Params::default();
    let template = Pipeline::new(default).unwrap();

    for attenuation in [18, default.attenuation] {
        let params = Params {
            attenuation,
            ..default
        };
        let mut chain = template.clone();
        let mut output = Vec::new();
        let mut speech_probability = 0.0_f32;
        for hop in 0..(end + DELAY_SAMPLES).div_ceil(HOP) {
            let input = std::array::from_fn(|i| {
                (hop * HOP + i)
                    .checked_sub(start)
                    .and_then(|index| speech.get(index))
                    .copied()
                    .unwrap_or_default()
                    * scale
            });
            let (block, levels) = chain.process(&input, params).unwrap();
            speech_probability = speech_probability.max(levels.probability.unwrap_or_default());
            output.extend(block);
        }
        let input_power = powers(&speech) * f64::from(scale).powi(2);
        let output_power = powers(&output[start + DELAY_SAMPLES..end + DELAY_SAMPLES]);
        let change = 10.0 * (output_power / input_power).log10();
        eprintln!(
            "Quiet speech at {attenuation} dB strength: {change:+.1} dB, voice peak {speech_probability:.3}"
        );
        assert!(speech_probability > 0.80);
        assert!(
            (-3.0..=1.5).contains(&change),
            "Quiet speech changed by {change} dB"
        );
    }
}

#[test]
fn quiet_speech_onset_survives_a_long_pause() {
    let speech = speech();
    let phrase = &speech[..RATE / 2];
    let phrase_rms = (powers(phrase) / phrase.len() as f64).sqrt() as f32;
    let scale = 0.001 / phrase_rms; // −60 dBFS
    let params = Params::default();
    let template = Pipeline::new(params).unwrap();
    let bypass = Params {
        gate: false,
        ..params
    };
    let mut worst_loss_db = 0.0_f64;
    // Move the second phrase relative to Silero's 32 ms inference windows.
    for phase_ms in 0..32 {
        let restart = 3 * RATE + phase_ms * RATE / 1_000;
        // Measure the quiet opening consonant before the louder vowel.
        let start = restart + template.delay_samples() + HOP;
        let end = start + 6 * HOP;
        let mut gated = template.clone();
        let mut reference = template.clone();
        let mut gated_power = 0.0;
        let mut reference_power = 0.0;
        for offset in (0..end).step_by(HOP) {
            let frame = std::array::from_fn(|i| {
                let at = offset + i;
                phrase
                    .get(at)
                    .or_else(|| at.checked_sub(restart).and_then(|i| phrase.get(i)))
                    .copied()
                    .unwrap_or_default()
                    * scale
            });
            let (output, _) = gated.process(&frame, params).unwrap();
            let (clean, _) = reference.process(&frame, bypass).unwrap();
            let low = start.saturating_sub(offset);
            let high = (end - offset).min(HOP);
            if low < high {
                gated_power += powers(&output[low..high]);
                reference_power += powers(&clean[low..high]);
            }
        }
        assert!(reference_power > 0.0);
        let loss_db = 10.0 * (gated_power / reference_power).log10();
        assert!(
            loss_db > -1.0,
            "Opening consonant lost {loss_db:.2} dB at {phase_ms} ms offset"
        );
        worst_loss_db = worst_loss_db.min(loss_db);
    }
    eprintln!("Worst opening-consonant change across 32 offsets: {worst_loss_db:+.2} dB");
}

#[test]
fn silero_classifies_speech_and_digital_silence() {
    let mut detector = Detector::new().unwrap();
    let mut decimator = Decimator::default();
    let silence_max = (0..32)
        .map(|_| detector.probability(&[0.0; CHUNK]).unwrap())
        .fold(0.0_f32, f32::max);
    detector.reset().unwrap();
    let resampled = speech()
        .into_iter()
        .filter_map(|s| decimator.push(s))
        .collect::<Vec<_>>();
    let probabilities: Vec<_> = resampled
        .as_chunks::<CHUNK>()
        .0
        .iter()
        .map(|chunk| detector.probability(chunk).unwrap())
        .collect();
    let voice_count = probabilities.iter().filter(|&&p| p > 0.5).count();
    let max = probabilities.into_iter().fold(0.0_f32, f32::max);
    eprintln!(
        "Silero speech peak {max:.3} ({voice_count} windows over 0.50), silence peak {silence_max:.3}"
    );
    assert!(silence_max < 0.15);
    assert!(max > 0.90 && voice_count > 15);
}

#[test]
fn silero_decimator_preserves_voice_and_rejects_high_frequencies() {
    for (hz, min, max) in [(1_000.0, -9.1, -8.9), (12_000.0, -72.0, -52.0)] {
        let mut decimator = Decimator::default();
        let wet: Vec<_> = (0..40)
            .flat_map(|hop| tone(hop, hz, 0.5))
            .filter_map(|s| decimator.push(s))
            .skip(100)
            .collect();
        let db = rms(&wet);
        assert!((min..=max).contains(&db), "{hz}: {db}");
    }
}

#[test]
fn voice_gate_holds_and_fades() {
    let attack_samples = RATE * 15 / 1_000;
    let release_samples = RATE * 100 / 1_000;
    let hold_ms = Params::default().hold_ms;
    assert_eq!(hold_ms, 200);
    let hold_samples = RATE * hold_ms as usize / 1_000;

    let mut gate = Gate::default();
    assert_eq!(gate.next_gain(true), 0.0);
    gate.update(0.8, 0.5, hold_samples);
    for sample in 1..=attack_samples {
        let expected = sample as f32 / attack_samples as f32;
        assert!((gate.next_gain(true) - expected).abs() < 1e-4);
    }
    // At a 50% opening threshold, 35.5% keeps an existing voice open.
    gate.update(0.355, 0.5, hold_samples);
    for _ in 0..hold_samples {
        assert_eq!(gate.next_gain(true), 1.0);
    }
    for sample in 1..=release_samples {
        let expected = 1.0 - sample as f32 / release_samples as f32;
        assert!((gate.next_gain(true) - expected).abs() < 1e-4);
    }
    assert_eq!(gate.next_gain(true), 0.0);
}

#[test]
fn chain_bypass_is_aligned_and_live_switches_skip_inference() {
    let bypass = Params {
        high_pass: false,
        denoise: false,
        gate: false,
        ..Params::default()
    };
    let enabled = Params::default();
    let mut chain = Pipeline::new(Params {
        gate: true,
        ..bypass
    })
    .unwrap();
    let mut without_gate = Pipeline::new(bypass).unwrap();
    for (pipeline, expected_ms) in [(&mut chain, 90), (&mut without_gate, 30)] {
        let delay = RATE * expected_ms / 1_000;
        assert_eq!(pipeline.delay_samples(), delay);
        let mut input = Vec::new();
        let mut output = Vec::new();
        for hop in 0..30 {
            let raw = tone(hop, 440.0, 0.15);
            let (processed, levels) = pipeline.process(&raw, bypass).unwrap();
            assert!(levels.probability.is_none());
            input.extend(raw);
            output.extend(processed);
        }
        assert!(output[..delay].iter().all(|&x| x == 0.0));
        assert_eq!(input[..input.len() - delay], output[delay..]);
    }

    for hop in 0..60 {
        let (clean, levels) = chain.process(&tone(hop, 440.0, 0.1), enabled).unwrap();
        assert!(clean.iter().all(|x| x.is_finite()));
        if hop >= DELAY_HOPS + 4 {
            assert!(levels.probability.is_some());
        }
    }
    assert!(
        chain
            .process(&[0.0; HOP], bypass)
            .unwrap()
            .1
            .probability
            .is_none()
    );

    let zero_attenuation = Params {
        denoise: true,
        attenuation: 0,
        ..bypass
    };
    let pulse = [0.125; HOP];
    chain.process(&pulse, zero_attenuation).unwrap();
    for _ in 1..chain.delay_samples() / HOP {
        chain.process(&[0.0; HOP], zero_attenuation).unwrap();
    }
    assert_eq!(
        chain.process(&[0.0; HOP], zero_attenuation).unwrap().0,
        pulse
    );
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
    let mut max_prob = 0_f32;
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
        let (clean, levels) = chain.process(&raw, params).unwrap();
        times.push(start.elapsed().as_secs_f64());
        max_prob = max_prob.max(levels.probability.unwrap_or_default());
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
        "Full chain: speech+noise RMS {speech_change:.1} dB, pause RMS {pause_change:.1} dB, voice peak {max_prob:.3}, DSP mean {mean_ms:.3} ms/hop, p95 {p95:.3} ms/hop"
    );
    assert!(max_prob > 0.80);
    assert!((-10.0..=2.0).contains(&speech_change));
    assert!(pause_change < -24.0);
}

#[test]
fn input_gain_changes_stage_levels_before_the_delayed_output() {
    let dry = Params {
        high_pass: false,
        denoise: false,
        gate: false,
        ..Params::default()
    };
    let mut chain = Pipeline::new(dry).unwrap();
    let input = [0.125; HOP];
    let delay_blocks = chain.delay_samples() / HOP;
    for _ in 0..delay_blocks {
        chain.process(&input, dry).unwrap();
    }

    let louder = Params {
        input_gain_db: 6,
        ..dry
    };
    let (unchanged_output, levels) = chain.process(&input, louder).unwrap();
    assert_eq!(unchanged_output, input);
    assert!(levels.stages[0][0] > rms(&input));
    assert_eq!(levels.stages[0][0], levels.stages[0][1]);
    for _ in 1..delay_blocks {
        chain.process(&input, louder).unwrap();
    }

    let (ramp, _) = chain.process(&input, louder).unwrap();
    let (steady, _) = chain.process(&input, louder).unwrap();
    assert!((0.125..0.126).contains(&ramp[0]));
    assert!(ramp.is_sorted());
    assert!((ramp[HOP - 1] - steady[0]).abs() < 1e-6);
    assert!((rms(&steady) - rms(&input) - 6.0).abs() < 0.01);
}

#[test]
fn output_gain_ramps_after_the_stage_meters_and_limits_full_scale() {
    let dry = Params {
        high_pass: false,
        denoise: false,
        gate: false,
        ..Params::default()
    };
    let mut chain = Pipeline::new(dry).unwrap();
    let delay_blocks = chain.delay_samples() / HOP;
    let input = [0.2; HOP];
    for _ in 0..delay_blocks {
        chain.process(&input, dry).unwrap();
    }
    let (unity, levels) = chain.process(&input, dry).unwrap();
    assert_eq!(unity, input);

    let louder = Params {
        output_gain_db: 6,
        ..dry
    };
    let (ramp, louder_levels) = chain.process(&input, louder).unwrap();
    assert!((0.2..0.201).contains(&ramp[0]));
    assert!(ramp.is_sorted());
    let (steady, _) = chain.process(&input, louder).unwrap();
    assert!((ramp[HOP - 1] - steady[0]).abs() < 1e-6);
    assert!((rms(&steady) - rms(&unity) - 6.0).abs() < 0.01);
    assert_eq!(levels.stages, louder_levels.stages);

    let quiet = Params {
        output_gain_db: -24,
        ..dry
    };
    chain.process(&input, quiet).unwrap();
    let (steady, _) = chain.process(&input, quiet).unwrap();
    assert!((rms(&steady) - rms(&unity) + 24.0).abs() < 0.01);

    let maximum = Params {
        output_gain_db: 20,
        ..dry
    };
    for _ in 0..delay_blocks {
        chain.process(&[0.1; HOP], maximum).unwrap();
    }
    let (clipped, _) = chain.process(&[0.1; HOP], maximum).unwrap();
    assert_eq!(clipped, [1.0; HOP]);

    let extreme = Params {
        output_gain_db: i32::MAX,
        ..dry
    };
    for _ in 0..delay_blocks {
        chain.process(&[0.0; HOP], extreme).unwrap();
    }
    assert_eq!(chain.process(&[0.0; HOP], extreme).unwrap().0, [0.0; HOP]);
}
