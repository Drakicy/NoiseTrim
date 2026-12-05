# Audio stage fixtures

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

The low-cut test mixes a 30 Hz tone into clean speech and checks that the filter attenuates the tone more than the speech. The denoiser test checks for an improvement in SI-SDR on at least 5 of the 10 noisy recordings.

The gate test replays quiet speech after a 2.5 s pause using the background estimated from the paired tracks. It uses the clean version as a reference to measure speech in the output. At least 5 of the 10 recordings must pass speech and attenuate the pause more than the speech. The tests report the measured levels for each recording.

The README examples use the original noisy recordings `p257_003`, `p232_010`, and `p232_019`. NoiseTrim's default processing produces the matching `-after.wav` files. The exported clips have the same duration as the originals, with the processing delay trimmed for comparison.
