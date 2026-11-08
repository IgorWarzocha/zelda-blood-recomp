Loads a prepared RomFS (`index.json` and `romfs.bin`), builds the FSR 4.1.1 INT8 device from an asset directory, maps `main`, `subsdk0`, and `sdk`, schedules the main thread, and calls `nn::init::Start`.

```sh
cargo run -p host -- /path/to/exefs /path/to/romfs /path/to/fsr411
```

Game files and FSR weights stay outside this repository. `romfs.bin` may be a link; the loader checks its length and does not read the image. `nn::init::Start` is lifted from the mapped image and followed until it reaches `nnMain`. A guest function that is not a straight lifted sequence has no body yet, so Start continues past it. The process does not open a window.
