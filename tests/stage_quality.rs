use std::{f32::consts::TAU, io::Cursor};

use noisetrim::dsp::{DELAY_SAMPLES, HOP, Params, Pipeline, RATE, silero::CHUNK};

const VAD_WINDOW: usize = CHUNK * (RATE / 16_000);
const VOICE: &[u8] = include_bytes!("fixtures/voicebank-p232-010.wav");
const FAN: &[u8] = include_bytes!("fixtures/box-fan.wav");
const KEYBOARD: &[u8] = include_bytes!("fixtures/mechanical-keyboard.wav");

fn wav(bytes: &[u8]) -> Vec<f32> {
    let reader = hound::WavReader::new(Cursor::new(bytes)).unwrap();
    let spec = reader.spec();
    assert_eq!(spec.sample_rate as usize, RATE);
    assert_eq!(spec.channels, 1);
    assert_eq!(spec.bits_per_sample, 16);
    reader
        .into_samples::<i16>()
        .map(|sample| f32::from(sample.unwrap()) / 32768.0)
        .collect()
}

fn bypass() -> Params {
    Params {
        high_pass: false,
        denoise: false,
        gate: false,
        ..Params::default()
    }
}

fn run(input: &[f32], params: Params) -> (Vec<f32>, Vec<f32>) {
    let mut pipeline = Pipeline::new(params).unwrap();
    let mut output = Vec::new();
    let mut probabilities = Vec::new();
    for offset in (0..input.len() + DELAY_SAMPLES).step_by(HOP) {
        let frame = std::array::from_fn(|i| input.get(offset + i).copied().unwrap_or_default());
        let (processed, levels) = pipeline.process(&frame, params).unwrap();
        output.extend(processed);
        // The meter repeats the latest prediction between 32 ms inference windows.
        if (offset + HOP) / VAD_WINDOW > offset / VAD_WINDOW
            && let Some(probability) = levels.probability
        {
            probabilities.push(probability);
        }
    }
    (
        output[DELAY_SAMPLES..DELAY_SAMPLES + input.len()].to_vec(),
        probabilities,
    )
}

fn energy(samples: &[f32]) -> f64 {
    samples
        .iter()
        .map(|&sample| f64::from(sample).powi(2))
        .sum()
}

fn db_ratio(output: f64, input: f64) -> f64 {
    10.0 * (output / input).log10()
}

fn speech_scores(signal: &[f32], clean: &[f32]) -> (f64, f64) {
    let clean_energy = energy(clean);
    let scale = signal
        .iter()
        .zip(clean)
        .map(|(&sample, &reference)| f64::from(sample) * f64::from(reference))
        .sum::<f64>()
        / clean_energy;
    let speech_energy = scale.powi(2) * clean_energy;
    let error_energy = signal
        .iter()
        .zip(clean)
        .map(|(&sample, &reference)| (f64::from(sample) - scale * f64::from(reference)).powi(2))
        .sum::<f64>();
    // Scale-invariant SDR scores the residual, while level guards against ducking everything.
    (
        db_ratio(speech_energy, error_energy),
        db_ratio(speech_energy, clean_energy),
    )
}

#[test]
fn low_cut_rejects_rumble_and_preserves_speech() {
    let params = Params {
        high_pass: true,
        ..bypass()
    };
    let voice = wav(VOICE);
    let rumble: Vec<_> = (0..voice.len())
        .map(|i| 0.1 * (TAU * 30.0 * i as f32 / RATE as f32).sin())
        .collect();
    let mixed: Vec<_> = voice.iter().zip(&rumble).map(|(a, b)| a + b).collect();
    let (filtered_mix, _) = run(&mixed, params);
    let (filtered_voice, _) = run(&voice, params);
    // Subtract the filtered clean reference after the filter has settled.
    let settled = RATE / 5;
    let filtered_rumble: Vec<_> = filtered_mix[settled..]
        .iter()
        .zip(&filtered_voice[settled..])
        .map(|(mixed, clean)| mixed - clean)
        .collect();
    let rumble_db = db_ratio(energy(&filtered_rumble), energy(&rumble[settled..]));
    let speech_db = db_ratio(
        energy(&filtered_voice[settled..]),
        energy(&voice[settled..]),
    );
    eprintln!(
        "Low cut ({} Hz): 30 Hz rumble {rumble_db:+.1} dB, speech {speech_db:+.1} dB",
        params.cutoff
    );
    assert!(
        rumble_db <= -14.0,
        "Rumble attenuation was only {rumble_db:.1} dB"
    );
    assert!(
        speech_db >= -2.0,
        "Speech level changed by {speech_db:.1} dB"
    );
}

#[test]
fn noise_reduction_improves_speech_over_fan_and_typing() {
    let params = Params {
        denoise: true,
        ..bypass()
    };
    let voice = wav(VOICE);
    let fan = wav(FAN);
    let keyboard = wav(KEYBOARD);
    let start = RATE / 2;
    let utterance = start..start + voice.len();
    let mut mixed: Vec<_> = fan.iter().map(|sample| sample * 0.65).collect();
    for (sample, keypress) in mixed.iter_mut().zip(keyboard) {
        *sample += keypress * 0.5;
    }
    for (sample, speech) in mixed[utterance.clone()].iter_mut().zip(&voice) {
        *sample += speech;
    }

    let (output, _) = run(&mixed, params);
    let (input_sdr, _) = speech_scores(&mixed[utterance.clone()], &voice);
    let (output_sdr, speech_db) = speech_scores(&output[utterance], &voice);
    let noise_only = 4 * RATE..fan.len();
    let noise_db = db_ratio(
        energy(&output[noise_only.clone()]),
        energy(&mixed[noise_only]),
    );
    eprintln!(
        "Noise reduction: SI-SDR {input_sdr:.1} to {output_sdr:.1} dB, speech {speech_db:+.1} dB, fan alone {noise_db:+.1} dB"
    );
    assert!(
        output_sdr - input_sdr >= 3.0,
        "Speech SI-SDR improved by less than 3 dB"
    );
    assert!(
        speech_db >= -4.0,
        "Speech level changed by {speech_db:.1} dB"
    );
    assert!(
        noise_db <= -8.0,
        "Fan attenuation was only {noise_db:.1} dB"
    );
}

#[test]
fn voice_isolation_detects_speech_after_a_pause_and_rejects_noise() {
    let params = Params {
        gate: true,
        ..bypass()
    };
    let voice = wav(VOICE);
    let keyboard = wav(KEYBOARD);
    let fan = wav(FAN);
    let pause = &fan[..RATE * 32 / 10];
    let second_phrase = voice.len() + pause.len();
    let keyboard_start = second_phrase + voice.len();
    let input = [&voice[..], pause, &voice, &keyboard].concat();
    let (output, probabilities) = run(&input, params);
    assert!(probabilities.len() >= input.len() / VAD_WINDOW);

    // Score windows inside speech and noise regions, beyond the gate's closing ramp.
    let voiced = [0, second_phrase]
        .into_iter()
        .flat_map(|offset| {
            [(600, 1110), (1320, 1790), (1840, 2240)]
                .map(|(start, end)| offset + RATE * start / 1000..offset + RATE * end / 1000)
        })
        .collect::<Vec<_>>();
    let noise = [
        voice.len() + RATE / 2..second_phrase,
        keyboard_start + RATE / 2..input.len(),
    ];
    let mut speech_windows = 0;
    let mut noise_windows = 0;
    let mut detected = 0;
    let mut false_positives = 0;
    let mut onset = None;
    let second_onset = second_phrase + RATE * 600 / 1000;
    for (window, &probability) in probabilities.iter().enumerate() {
        let start = window * VAD_WINDOW;
        let end = start + VAD_WINDOW;
        assert!(probability.is_finite());
        let positive = probability >= params.threshold;
        if voiced
            .iter()
            .any(|region| region.start <= start && end <= region.end)
        {
            speech_windows += 1;
            detected += usize::from(positive);
        }
        if noise
            .iter()
            .any(|region| region.start <= start && end <= region.end)
        {
            noise_windows += 1;
            false_positives += usize::from(positive);
        }
        if end >= second_onset && positive {
            onset.get_or_insert(end);
        }
    }
    let onset_ms =
        (onset.expect("Speech never detected after the pause") - second_onset) * 1000 / RATE;
    let recall = detected as f64 / speech_windows as f64;
    let false_positive_rate = false_positives as f64 / noise_windows as f64;
    let speech_db = db_ratio(
        voiced.iter().map(|r| energy(&output[r.clone()])).sum(),
        voiced.iter().map(|r| energy(&input[r.clone()])).sum(),
    );
    let noise_db = db_ratio(
        noise.iter().map(|r| energy(&output[r.clone()])).sum(),
        noise.iter().map(|r| energy(&input[r.clone()])).sum(),
    );
    eprintln!(
        "Voice isolation: {detected}/{speech_windows} speech windows, {false_positives}/{noise_windows} false positives, onset after {onset_ms} ms, speech {speech_db:+.1} dB, noise {noise_db:+.1} dB"
    );
    assert!(recall >= 0.85, "Speech recall was {:.1}%", recall * 100.0);
    assert!(
        false_positive_rate <= 0.03,
        "Noise false positives were {:.1}%",
        false_positive_rate * 100.0
    );
    assert!(
        onset_ms <= 160,
        "Speech after the pause took {onset_ms} ms to detect"
    );
    assert!(
        speech_db >= -2.0,
        "Speech level changed by {speech_db:.1} dB"
    );
    assert!(
        noise_db <= -24.0,
        "Closed gate attenuated noise by only {noise_db:.1} dB"
    );
}
