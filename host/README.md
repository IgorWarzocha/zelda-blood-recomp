Diagnoses startup from prepared game inputs on a discrete AMD GPU. It loads the RomFS index, builds the FSR 4.1.1 INT8 device, maps `main`, `subsdk0` and `sdk`, and runs startup instructions. It does not run the compiled game or open a game window.

```sh
cargo run -p host -- /path/to/exefs /path/to/romfs /path/to/fsr411
```

Game files and FSR weights stay outside this repository. `romfs.bin` may be a link. The loader checks its length without reading the image.

The runner stops on unsupported instructions, services and SVCs. Missing services are reported by name rather than answered with fabricated success. Reaching `nnMain` without a compiled body is an error, not a successful boot. FSR device setup does not establish that a game frame was rendered or upscaled.
