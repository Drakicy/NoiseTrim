# Stage quality fixtures

The `voicebank/clean/` and `voicebank/noisy/` folders contain matching, unmodified 48 kHz mono 16-bit PCM WAV files from Cassia Valentini-Botinhao's *Noisy speech database for training speech enhancement algorithms and TTS models*, University of Edinburgh Centre for Speech Technology Research, 2017. The speech comes from the CSTR VCTK corpus and the noise from DEMAND. [Dataset](https://doi.org/10.7488/ds/2117) · [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/) · [CSTR VCTK](https://doi.org/10.7488/ds/1994) · [DEMAND](https://doi.org/10.5281/zenodo.1227121)

| Filename | Noise | Listed SNR |
| --- | --- | ---: |
| `p232_001.wav` | Bus | 17.5 dB |
| `p257_003.wav` | Bus | 7.5 dB |
| `p232_010.wav` | Café | 2.5 dB |
| `p257_007.wav` | Café | 12.5 dB |
| `p232_013.wav` | Living room | 7.5 dB |
| `p257_013.wav` | Living room | 2.5 dB |
| `p232_019.wav` | Office | 2.5 dB |
| `p257_015.wav` | Office | 12.5 dB |
| `p232_021.wav` | Public square | 12.5 dB |
| `p257_018.wav` | Public square | 17.5 dB |

The archive names are `clean_testset_wav.zip` and `noisy_testset_wav.zip`. The noise and SNR labels come from `log_testset.txt` in the published condition log. [Clean archive](https://datashare.ed.ac.uk/bitstreams/dec213d3-bf57-4777-9663-c24bdce92d5e/download) · [Noisy archive](https://datashare.ed.ac.uk/bitstreams/13c1bfbf-14a6-41db-9b41-8f7310f01ad5/download) · [Condition log](https://datashare.ed.ac.uk/bitstreams/11185dc8-9cf1-405b-b858-35bd6a04aedd/download)

The gate test marks starts on the clean tracks, applies the same quiet input gain to each pair, and replays the utterance after a 2.5 s pause. The noisy pause uses the background estimated from the paired tracks. The test compares the first 60 ms of speech with the same input processed with the gate bypassed at the same delay.

A recording passes when all 32 offsets in both versions lose less than 1 dB at the start of speech and the noisy pause meets its attenuation target. The target is 2 dB for the two café recordings and 24 dB for the other noise conditions. At least 5 of the 10 recordings must pass.

With the 72 ms adaptive gate in NoiseTrim 1.1.0, 6 of 10 recordings pass. Across all recordings, 22 of 320 clean starts and 41 of 320 noisy starts lose at least 1 dB. Most losses are in the opening sound of `p257_003.wav`. The café recording `p257_007.wav` has 1.09 dB of pause attenuation.
