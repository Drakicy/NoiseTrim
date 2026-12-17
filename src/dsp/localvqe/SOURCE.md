# LocalVQE v1.4-AEC 2.7K

`adaptive_filter.cpp` contains the online adaptive filter and delay estimator from [`ggml/daf_frontend.cpp` and `ggml/daf_frontend.h` at cf5bac9](https://github.com/localai-org/LocalVQE/tree/cf5bac96b3b1b49d6b0ca2ca2d75534785fc038c/ggml). NoiseTrim builds just this echo canceller, with the original 128-sample blocks and a small C interface. The streaming filter uses its gated GCC-PHAT alignment and the 2,742-parameter controller. NoiseTrim caches the FFT bit-reversal indices and twiddles using the upstream recurrence. It keeps reference spectra and alignment windows in circular buffers, reuses the alignment peak across quiet windows, and lays out GRU weights for vectorization across gates.

`weights.h` contains the 22 original F32 tensors from [localvqe-v1.4-aec-2.7K-f32.gguf](https://huggingface.co/LocalAI-io/LocalVQE/blob/29ca38495cba9d6393a92a4dd890f28dd81f758d/localvqe-v1.4-aec-2.7K-f32.gguf). Its SHA-256 is `d79f824f6ee6f58b2a7108d1df90db51c42c15a7400a5addbd3be9972ba657a4`. The hexadecimal constants preserve the original float values and allow the filter to load directly from the executable.

The filter code and weights are distributed under [Apache 2.0](LICENSE-Apache).
