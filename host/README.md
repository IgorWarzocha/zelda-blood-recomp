Places `main`, `subsdk0`, and `sdk` from a prepared ExeFS directory, seals each image, and exits.

```sh
cargo run -p host -- /path/to/exefs
```

Game files stay outside this repository. After the seal report the process stops. It does not map the guest, call `DT_INIT` or `nnMain`, open a window, or present a Vulkan frame. Host-function overrides are empty, so a strong import that the three modules do not define fails the load.
