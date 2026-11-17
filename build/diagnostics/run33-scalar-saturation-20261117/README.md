# Run33 current-compiler scalar saturation artifact

Ordinary Run33 preparation produced the exact retained fog pair under compiler `039024c449d97d3c8ead4df967ed9c1c8e61c60ac6b36ffba2226e5fd729093c`. This read-only inspection authenticated those existing products and compared them with the exact old-compiler counterparts. It invoked no shader compiler, disassembler, validator or GPU work.

## Source and build

Root reported Build33 passed in 166.239800488 seconds:

- Integration source: `669782cb7f4cba4830a716104e4b57951f871f78`.
- Host SHA256: `69d2290b542c031e5c8f28a730b44230b660955c0d25b461c5ab172e4a6d7264`.
- Preparation executable SHA256: `61373dec0abc4dd4d4de1d1d9d7a612bb9a0fbfc560c60fdc34da8bf1db5357b`.
- Previous compiler: `f5845364c17275cb4d379e8459870fed2b6d0168c2c9436450d24357c4550a24`.
- Current compiler: `039024c449d97d3c8ead4df967ed9c1c8e61c60ac6b36ffba2226e5fd729093c`.

The run is `build/diagnostics/20261117T111718.575794Z-performance` under the integration worktree. The launcher manifest independently confirms the source revision and current compiler.

## Exact request and product join

The inspector verifies each complete TKNGFX03 request hash and reconstructs the complete canonical specialization. It reproduces the previously authenticated old key before substituting the new compiler identity in the ordinary key formula. It authenticates each cache envelope, payload size, complete typed metadata and SPIR-V plus ABI plus stage fingerprint.

| Stage | Request | Current artifact key | Old words | New words |
| --- | --- | --- | ---: | ---: |
| Fragment | 31c6f8d7e13cde8a297bc1237f14c464acfc1d6661de3d6558df931df85cd95d | 6e40953db0c70b7c23178774b0c306c82c9387af84efc657b1ad18e5bc9736ea | 24,931 | 25,057 |
| Vertex | a306ff5d0b3c3794297b4ab315ad8d31df6451edbb1d6c959b235b6c03e99648 | 2fc6210dd93f5ea8f0e2bb7ab9fb6260e08bc3e5af9789b6ffd5b9053ca36bbd | 1,694 | 1,694 |

The fragment changed from 21 FClamp operations to zero. Its actual optimized SPIR-V has exactly 21 NMax operations with positive zero feeding NMin operations with one. The new content fingerprint is `80a06a7bb669ec644611940537f2d5d31f765e53755ea257d1ba39f211e4eca8`. Its SPIR-V SHA256 is `1d44768842ef7e21ccc38f4ddcec7a870f5d8c14b6446e2832cf3aed181d0512`.

Both products have byte-identical complete interface and program metadata before and after. The vertex has no saturation and remains byte-identical, while its cache key changes with the compiler identity.

The bounded startup prefix records the fragment key in job8955088416538624 at line5649, with success after130ms at line5672. It records the vertex key in job8961505097678848 at line6464, with success after7ms at line6467. [preparation-log-join.json](preparation-log-join.json) preserves those rows and the exact prefix hash.

## Limits and reproduction

This establishes current-compiler CPU product production for the exact pair. It does not establish native driver installation, execution of that pipeline, absence of NaNs at runtime, visible forest correction or FPS. Source-only and same-source generic products were not substituted for the exact requested specialization.

Run the existing-cache inspector from this worktree:

```sh
python3 build/diagnostics/run33-scalar-saturation-20261117/inspect_existing.py
```

It reads only the two retained requests, two old artifacts, two new artifacts and the pinned codec definitions. It uses a 1GiB address-space limit and a 20-second CPU limit. The log join came from one separate fixed-prefix read. No current game state is inspected.

[production.json](production.json) contains complete bounded metadata and exact hashes. The helper source identities are embedded in that receipt. Raw SPIR-V and guest inputs remain private.
