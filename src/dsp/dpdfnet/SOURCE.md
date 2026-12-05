# DPDFNet-2 model

NoiseTrim bundles Ceva's `dpdfnet2_48khz_hr.onnx` under the [Apache License 2.0](https://www.apache.org/licenses/LICENSE-2.0). Daniel Rika, Nino Sapir, and Ido Gus describe the model in *DPDFNet: Boosting DeepFilterNet2 via Dual-Path RNN*. [Code](https://github.com/ceva-ip/DPDFNet) · [Paper](https://arxiv.org/abs/2512.16420) · [Pinned model](https://huggingface.co/Ceva-IP/DPDFNet/blob/dd6818d00f50c836fed43a6243ebe49116de5964/onnx/dpdfnet2_48khz_hr.onnx)

The ONNX file is unmodified. Its SHA-256 is `7f0575a5cec0ba4ffd8f8bd657e06d007e4ccdd955d76faab922b9d3291dc14b`.

On Linux and Windows x64, NoiseTrim also embeds the Ceva DPDFNet-2 W7A8
runtime from `optimized_inference/` at DPDFNet commit
`afa8292f3b8083c3daadd06dbcfe4ff877dd3172`, as shipped in HushMic 1.0.0.
`native/manifest.json` pins the ONNX export and the float32 weights.
Linux uses fused assembly, with AVX-VNNI when the compiler and CPU support
it. Windows uses the AVX2 intrinsics. The native dispatcher builds model 2.
The source and weights are covered by `native/LICENSE-Apache`.
