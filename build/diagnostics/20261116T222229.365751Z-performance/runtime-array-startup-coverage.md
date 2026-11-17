# Runtime-array startup coverage

Observed normal run: 20261116T222229.365751Z-performance.
Source: 5e1bb767c5ec1d0114e6bf003b8b62fe19333707.
Host SHA-256: 8217eee96d7e2b8a65ed26d9165f8c58fba40e8af34d8c11862dd206ce06e48c.
Compiler: ed6564ef0e149ff9e37d9a61bae1759e27ae78c3ca215ac9232b1d494b0a7924.

At the recorded startup snapshot (log lines 1–9057, about 303 seconds after
launch), all 26 formerly cold graphics requests mapped to the same new
runtime-array keys as their named prior observed requests. All 26 exact keys
had normal-cache files and successful startup compile receipts. The join read
only these 26 requests and their nearest prior records.

Graphics CPU preparation finished all 1,857 requests in 92.311 seconds:
576 rebuilt, 28 coalesced, 1,253 warm. Warm here includes reuse within the
preparation batch; it is not a claim that all those files predated this new
compiler startup. Compute started with 97 cold and zero warm requests.

The independently validated source 7e3de7d9aedd734f2954e0d81562487bf4288138f84094b8de17b1f3b247e81f
compiled successfully into normal key
22d9244517ef57e828c4ae2d4b375a3d6b23aa2877c138ec45269a1335a704ed
in 463 ms during actual startup (log lines 636 and 701).

The snapshot still showed driver preparation: 584 logged streaming completion
outcomes, native graphics creation call 585 active for 8,581 ms, and program
234 waiting for driver credit for 155,709 ms. Creation call 584 had just
returned successfully after 15,678 ms. Native-call IDs and program IDs are
different identities; no index-based request mapping was inferred.

No retained owner-installed aggregate receipt or live cold draw request had
appeared at this snapshot. This establishes actual startup CPU artifact coverage
for the captured cardinality misses, not Vulkan installation, GPU correctness,
forest loading or gameplay performance. Later Load selection is outside this
snapshot and belongs to root's runtime evidence.

The JSON retains exact source/request/key identities, file metadata and compile
receipt line numbers. The companion script fixes the log scan at the recorded
line boundary. No guest source bytes, binary requests, caches or SPIR-V are
included. The analysis did not launch compiler, build or game work.
