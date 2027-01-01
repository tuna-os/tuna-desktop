# DPDFNet's optimized C runtime

From [ceva-ip/DPDFNet](https://github.com/ceva-ip/DPDFNet), folder
`optimized_inference/`, commit `afa8292f3b8083c3daadd06dbcfe4ff877dd3172`,
Apache-2.0 (`LICENSE`). The files are unchanged. Left out: the larger model
(`dpdfnet8_48khz_hr`), the public wrapper around both (`src/runtime.c`), tests
and tools. `crates/mic-dsp/build.rs` compiles it and calls `dpdfnet_backend2`.

It needs x86-64 with AVX2 and FMA. The weights are not in this repository:
`scripts/tuna-mic-model` downloads and checks them.
