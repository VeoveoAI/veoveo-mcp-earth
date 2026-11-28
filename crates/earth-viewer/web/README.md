# The globe's page and the files it loads

`openshell/run` copies this folder beside the globe's WASM into `target/globe/`, which the
server serves at the root of its app origin. Everything the page loads comes from that origin.

| File | What it is | Source | SHA-256 |
|---|---|---|---|
| `index.html` | The page: the canvas, the WebGPU check, the Draco base, the shims and the globe | This repository | |
| `shims.js` | `__tt_ktx2_transcode` and `__tt_draco_decode` for `bevy_3d_tiles` in the browser | [VeoveoAI/bevy_3d_tiles](https://github.com/VeoveoAI/bevy_3d_tiles) `9802879`, `wasm/shims.js` | `11d7688888e5557751209fc18f019944ed89db57558228378e19e6fd49e2732e` |
| `libktx_read.js`, `libktx_read.wasm` | KTX-Software's reader, Apache-2.0 | The same revision, `wasm/` | `235d8265b5c30908272ecd3a33502a6b9175f5518c671b753b0f0fcaaf48fca8`, `8336a23659f306c93f45816022dcdfae122f66eaf566488a2b7cf40e0bf65f0e` |
| `draco/draco_wasm_wrapper_gltf.js`, `draco/draco_decoder_gltf.wasm` | Google's glTF Draco decoder 1.5.7, Apache-2.0 | [google/draco](https://github.com/google/draco) tag `1.5.7`, `javascript/`; byte-identical to `https://www.gstatic.com/draco/versioned/decoders/1.5.7/` | `8bb2952d2ba7d67e1414f8df819410cb0434a666be53f671fff75f68843d76f6`, `712db3449ae2041d6e8a224c395bda6cedb49e51322fae38b7db9beb8b381889` |

A copied file changes only with its source: re-copy it from the revision or tag the fork's pin or
this table names, and update its row.
