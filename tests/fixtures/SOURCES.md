# Stage quality fixtures

The three recordings used by `tests/stage_quality.rs` are 48 kHz mono 16-bit PCM WAV files.

- `voicebank-p232-010.wav` is the unmodified clean test utterance `p232_010.wav` from Cassia Valentini-Botinhao's *Noisy speech database for training speech enhancement algorithms and TTS models*, University of Edinburgh Centre for Speech Technology Research, 2017. [Dataset](https://doi.org/10.7488/ds/2117) · [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/)
- `box-fan.wav` is the first 4.8 seconds of Ranch9613's *AT&T copper fan small box.ogg*, converted to mono WAV at 48 kHz. [Recording and CC0 dedication](https://commons.wikimedia.org/wiki/File:AT%26T_copper_fan_small_box.ogg)
- `mechanical-keyboard.wav` is the 1.0–4.2 second excerpt of Raymangold22's *Typing - Model F 122 1984.ogg*, converted to mono WAV at 48 kHz. [Recording and CC0 dedication](https://commons.wikimedia.org/wiki/File:Typing_-_Model_F_122_1984.ogg)

The voice isolation test scores windows within 0.60–1.11, 1.32–1.79, and 1.84–2.24 seconds of the clean utterance. Both copies of that utterance use the same labels. The fan and keyboard are noise-only regions, with 0.5 seconds at each speech-to-noise transition left for the detector and gate to settle.
