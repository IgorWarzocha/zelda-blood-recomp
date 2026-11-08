Loads a prepared RomFS (`index.json` and `romfs.bin`), builds the FSR 4.1.1 INT8 device from an asset directory, maps `main`, `subsdk0`, and `sdk`, schedules the main thread, and calls `nn::init::Start`.

```sh
cargo run -p host -- /path/to/exefs /path/to/romfs /path/to/fsr411
```

Game files and FSR weights stay outside this repository. `romfs.bin` may be a link; the loader checks its length and does not read the image. `Start` runs each module's `DT_INIT` and then calls `nnMain`. Those addresses need lifted native bodies, which this repository does not contain. The process does not open a window.
