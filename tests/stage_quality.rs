use std::{
    f32::consts::TAU,
    fs,
    path::{Path, PathBuf},
};

use noisetrim::dsp::{HOP, Params, Pipeline, RATE};

const SAMPLES_PER_MS: usize = RATE / 1_000;
const PAUSE: usize = 2_500 * SAMPLES_PER_MS;
const LEAD_IN: usize = 100 * SAMPLES_PER_MS;
const QUIET_SPEECH_RMS: f64 = 0.001; // −60 dBFS
const MIN_PASSING_PAIRS: usize = 5;

struct SpeechPair {
    name: &'static str,
    onset_ms: usize,
}

// Mark the first speech sound using the clean variant for both tracks.
const PAIRS: [SpeechPair; 10] = [
    SpeechPair {
        name: "p232_005",
        onset_ms: 585,
    },
    SpeechPair {
        name: "p232_014",
        onset_ms: 570,
    },
    SpeechPair {
        name: "p257_009",
        onset_ms: 590,
    },
    SpeechPair {
        name: "p257_017",
        onset_ms: 600,
    },
    SpeechPair {
        name: "p257_022",
        onset_ms: 590,
    },
    SpeechPair {
        name: "p226_004",
        onset_ms: 595,
    },
    SpeechPair {
        name: "p226_008",
        onset_ms: 605,
    },
    SpeechPair {
        name: "p226_042",
        onset_ms: 600,
    },
    SpeechPair {
        name: "p236_028",
        onset_ms: 595,
    },
    SpeechPair {
        name: "p236_040",
        onset_ms: 510,
    },
];

impl SpeechPair {
    fn audio(&self) -> (Vec<f32>, Vec<f32>) {
        let clean = wav("clean", self.name);
        let noisy = wav("noisy", self.name);
        assert_eq!(clean.len(), noisy.len(), "Unmatched pair {}", self.name);
        (clean, noisy)
    }
}

fn fixture(variant: &str, name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/voicebank")
        .join(variant)
        .join(format!("{name}.wav"))
}

fn wav(variant: &str, name: &str) -> Vec<f32> {
    let path = fixture(variant, name);
    let reader = hound::WavReader::open(&path)
        .unwrap_or_else(|error| panic!("Could not read {}: {error}", path.display()));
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

fn run(input: &[f32], params: Params) -> Vec<f32> {
    let mut pipeline = Pipeline::new(params).unwrap();
    let delay = pipeline.delay_samples();
    let mut output = Vec::new();
    for offset in (0..input.len() + delay).step_by(HOP) {
        let frame = std::array::from_fn(|i| input.get(offset + i).copied().unwrap_or_default());
        output.extend(pipeline.process(&frame, params).unwrap().0);
    }
    let output = &output[delay..delay + input.len()];
    assert!(output.iter().all(|sample| sample.is_finite()));
    output.to_vec()
}

#[test]
#[ignore = "writes the README listening examples"]
fn export_readme_audio_examples() {
    let project = Path::new(env!("CARGO_MANIFEST_DIR"));
    let destination = project.join("target/audio-examples");
    fs::create_dir_all(&destination).unwrap();
    fs::copy(
        project.join("tests/fixtures/SOURCES.md"),
        destination.join("SOURCES.md"),
    )
    .unwrap();

    let spec = hound::WavSpec {
        sample_rate: RATE as u32,
        channels: 1,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    for name in ["p232_005", "p226_008", "p226_042"] {
        fs::copy(
            fixture("noisy", name),
            destination.join(format!("{name}-before.wav")),
        )
        .unwrap();

        let output = run(&wav("noisy", name), Params::default());
        let path = destination.join(format!("{name}-after.wav"));
        let mut writer = hound::WavWriter::create(path, spec).unwrap();
        for sample in output {
            writer
                .write_sample((sample * 32768.0).round() as i16)
                .unwrap();
        }
        writer.finalize().unwrap();
    }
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

fn speech_scale(signal: &[f32], clean: &[f32]) -> f64 {
    signal
        .iter()
        .zip(clean)
        .map(|(&sample, &reference)| f64::from(sample) * f64::from(reference))
        .sum::<f64>()
        / energy(clean)
}

fn speech_scores(signal: &[f32], clean: &[f32]) -> (f64, f64) {
    let clean_energy = energy(clean);
    let scale = speech_scale(signal, clean);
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
    let voice = wav("clean", "p232_005");
    let rumble: Vec<_> = (0..voice.len())
        .map(|i| 0.1 * (TAU * 30.0 * i as f32 / RATE as f32).sin())
        .collect();
    let mixed: Vec<_> = voice.iter().zip(&rumble).map(|(a, b)| a + b).collect();
    let filtered_mix = run(&mixed, params);
    let filtered_voice = run(&voice, params);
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
    assert!(rumble_db < 0.0, "Rumble was not attenuated");
    assert!(
        speech_db.is_finite() && speech_db > rumble_db,
        "The filter did not preserve speech relative to rumble"
    );
}

#[test]
fn noise_reduction_improves_the_paired_recordings() {
    let params = Params {
        denoise: true,
        ..bypass()
    };
    let mut improved = 0;
    for pair in &PAIRS {
        let (clean, noisy) = pair.audio();
        let output = run(&noisy, params);
        let (input_sdr, input_speech_db) = speech_scores(&noisy, &clean);
        let (output_sdr, output_speech_db) = speech_scores(&output, &clean);
        let speech_db = output_speech_db - input_speech_db;
        let gain = output_sdr - input_sdr;
        eprintln!(
            "{}: SI-SDR {input_sdr:.1} to {output_sdr:.1} dB ({gain:+.1} dB), speech {speech_db:+.1} dB",
            pair.name
        );
        improved += usize::from(output_sdr > input_sdr && speech_db.is_finite());
    }
    eprintln!("DPDFNet-2 improved {improved}/{} recordings", PAIRS.len());
    assert!(
        improved >= MIN_PASSING_PAIRS,
        "DPDFNet-2 improved only {improved}/{} recordings",
        PAIRS.len()
    );
}

#[test]
fn silence_gate_preserves_speech_starts_at_the_default_threshold() {
    let dry = Params::default();
    assert!(!dry.gate);
    assert_eq!(dry.gate_threshold_dbfs, -85);
    let gated = Params { gate: true, ..dry };
    let mut silent_pauses = [0; 2];
    for pair in &PAIRS {
        let (clean, noisy) = pair.audio();
        let trim = pair.onset_ms * SAMPLES_PER_MS - LEAD_IN;
        let (clean, noisy) = (&clean[trim..], &noisy[trim..]);
        let quiet_gain = (QUIET_SPEECH_RMS / (energy(clean) / clean.len() as f64).sqrt()) as f32;
        let scale = speech_scale(noisy, clean) as f32;
        for (index, (condition, gain)) in [("original", 1.0), ("quiet", quiet_gain)]
            .into_iter()
            .enumerate()
        {
            let mut input: Vec<_> = noisy.iter().map(|sample| sample * gain).collect();
            input.extend((0..PAUSE).map(|index| {
                let index = index % noisy.len();
                (noisy[index] - scale * clean[index]) * gain
            }));
            let resume = input.len();
            input.extend(noisy.iter().map(|sample| sample * gain));
            let before = run(&input, dry);
            let after = run(&input, gated);

            let start = resume + LEAD_IN..resume + 2 * LEAD_IN;
            let reference = &clean[LEAD_IN..2 * LEAD_IN];
            // Weight the gate's measured gain by the clean speech in the first 100 ms.
            let onset_power: f64 = before[start.clone()]
                .iter()
                .zip(&after[start])
                .zip(reference)
                .map(|((&x, &y), &voice)| {
                    let gain = if x.abs() > 1e-10 { y / x } else { 1.0 };
                    (f64::from(voice) * f64::from(gain)).powi(2)
                })
                .sum();
            let onset_db = db_ratio(onset_power, energy(reference));
            let pause = resume - 1_800 * SAMPLES_PER_MS..resume - 300 * SAMPLES_PER_MS;
            let before_pause = energy(&before[pause.clone()]);
            let after_pause = energy(&after[pause]);
            let pause_db = db_ratio(after_pause, before_pause);
            eprintln!(
                "{} ({condition}): onset {onset_db:+.2} dB, pause {pause_db:+.1} dB",
                pair.name
            );
            assert!(
                onset_db >= -1.0,
                "{} ({condition}): clipped speech onset",
                pair.name
            );
            assert!(
                after_pause <= before_pause,
                "{} ({condition}): pause grew louder",
                pair.name
            );
            silent_pauses[index] += usize::from(after_pause == 0.0);
        }
    }
    eprintln!(
        "Silent pauses at original and quiet levels: {silent_pauses:?}/{}",
        PAIRS.len()
    );
    assert!(
        silent_pauses
            .iter()
            .all(|&count| count >= MIN_PASSING_PAIRS)
    );
}
