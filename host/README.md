Maps `main`, `subsdk0`, and `sdk` from a prepared ExeFS directory, schedules the main thread, and calls `nn::init::Start`.

```sh
cargo run -p host -- /path/to/exefs
```

Game files stay outside this repository. `Start` runs each module's `DT_INIT` and then calls `nnMain`. Those addresses need lifted native bodies, which this repository does not contain. The process does not open a window.
