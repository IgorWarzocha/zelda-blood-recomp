# Native NVN device

The new device compiles buffer and colour-surface operations into reusable Vulkan command buffers. Submitting a list does not walk its operations or wait for the CPU to receive the result. Mappings are checked at submission, and the queue keeps allocations alive until the hardware timeline reaches their receipt.

To check two distinct packed colour attachments captured from the game on a discrete Radeon:

```sh
cargo run --release -p nvn --bin capture-surfaces -- b10g11r11 1706 960 INITIAL.bin REPLACEMENT.bin
```

The command imports the captures, reuses the compiled image transfers and compares both GPU outputs with the original bytes. It does not replay the draw that produced them.

Zelda still starts with [nvn-old](../nvn-old/). The new crate has no dependency on it. Guest SDK entry points, CPU coherency, draw pipelines and presentation are not yet wired into this device.
