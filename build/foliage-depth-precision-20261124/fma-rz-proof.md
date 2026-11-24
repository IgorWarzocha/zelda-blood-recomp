# Original FFMA.RZ: exact integer lowering

This extends the precision/device contract in PR #319 after its first real cold game gate found a previously unqualified form. The original gate selected 248 compute requests, installed 232 and failed 16 requests belonging to seven distinct Source identities. NVIDIA nvdisasm identifies 17 FFMA.RZ instructions across those seven originals. Every instance has rounding bits 78–79 equal to 3 and DNZ, FTZ and SAT clear.

The implementation admits this preserving FFMA.RZ class. Other directed FFMA combinations remain explicit decoder declines. Ordinary nearest-even FFMA/HFMA retain their existing enabled-width OpFmaKHR route; independent multiply/add NoContraction, Position Invariant and all device/worker/artifact feature contracts are unchanged.

## Primary semantics and source authentication

- [NVIDIA PTX ISA, floating-point FMA](https://docs.nvidia.com/cuda/parallel-thread-execution/#floating-point-instructions-fma): compute the product and addition without intermediate precision loss, then round once. RZ means towards zero. The non-FTZ operation preserves subnormal inputs and results.
- [NVIDIA CUDA Math API, single-precision intrinsics](https://docs.nvidia.com/cuda/cuda-math-api/cuda_math_api/group__CUDA__MATH__INTRINSIC__SINGLE.html): the __fmaf_rz contract specifies invalid infinity/zero products, opposing infinities, equal/opposing signed zeros, exact cancellation and NaN inputs.
- [NVIDIA CUDA programming guide, IEEE compliance](https://docs.nvidia.com/cuda/cuda-programming-guide/05-appendices/mathematical-functions.html#cuda-and-ieee-754-compliance): NaN payloads may change, signalling NaNs are quiet exceptions, and arithmetic exception flags are unavailable.
- [NVIDIA CUDA Binary Utilities](https://docs.nvidia.com/cuda/cuda-binary-utilities/): nvdisasm accepts raw instruction sequences with a declared SM target. The qualification uses the untouched declared original instruction spans with SM86.
- [Official CUDA 13.0.2 redistributable manifest](https://developer.download.nvidia.com/compute/cuda/redist/redistrib_13.0.2.json): nvdisasm 13.0.85 archive SHA256 is 0541e0230f724a43d67288ef882c63351d0c302bf567591b7620d40f93c2c93c. The downloaded archive is verified against that value. Its executable SHA256 is 3c27bded09bd877807207b62db8186a0a9a359d10311ab6e2c885f9b418c9f41.

The repository's source_record, origin_link and validate_native readers verify the original archive checksum, declared control/GPU extents, normalised original identity and native Source identity before extraction. Complete original declarations, native links, per-instruction offsets, modifier bits and NVIDIA disassembly are retained privately. They are not copied into public evidence.

| Original Source | FFMA.RZ sites | First failing instruction |
| --- | ---: | ---: |
| 8489100596070ccf71700284f61b88e95914d065f555413f3906a9d5c44eea16 | 2 | 1064 |
| 0a61622a0113a983167e9c59f51c6e67f409140a8d9263061651f7d10e71a0cc | 3 | 1845 |
| 06202b99a06040b60ec424a4aff44dd20fbe496270344c0b36688e5d7833cdb1 | 3 | 2023 |
| 42ea05a444ac520183709619102b0e797104530b04b9f46071f5140d75a1b329 | 2 | 1058 |
| d55ebdbe35126662b3c640fda420c450a150ab7211f7cdfb3f572bee7550d589 | 3 | 1937 |
| e73c777c7912e4cf0720d348a5898d54f1390829d932112325bda34eafd9a88b | 2 | 1199 |
| ee881ae4135aaf78642dbbc30fe46143de33a44348e0faab1667d377effb82b9 | 2 | 1017 |

These are source/code facts, not a claim that every listed dynamic instruction executed on the GPU.

## Exact finite representation

For every finite binary32 magnitude, let m be the fraction plus the implicit bit for normal inputs, and let e be max(raw_exponent, 1). Then:

    x = m * 2^(e - 150), with 0 <= m < 2^24.

This represents normal numbers, subnormals and zero without any host floating-point operation. Source absolute/negate modifiers are applied to the original bits before classification.

The integer product p = ma * mb has at most 48 significant bits. The addend mantissa has at most 24. Let kp and kc be their highest set-bit indices; the helper defines the index of zero as zero. Shift each nonzero integer so its leading bit is at bit 62:

    P = p << (62 - kp), ep = ea + eb + kp
    C = mc << (62 - kc), ec = ec_input + kc + 150

A zero term receives exponent zero. The represented values are:

    product = P * 2^(ep - 362)
    addend  = C * 2^(ec - 362)

The exponent bias 300 keeps all intermediate exponents unsigned, including the smallest possible product 2^-298. Normalised P has at least 15 trailing zero bits; C has at least 39.

## Alignment, addition and cancellation

Choose E = max(ep, ec), right-align each integer by E minus its exponent and jam any discarded nonzero bits into its least significant bit. Only the smaller-exponent term can lose bits. Right shifts are clamped to 63: each unaligned term has its leading bit at 62, so every distance at least 63 has quotient zero and the same sticky result.

For any aligned exact value y, jamming produces floor(y) OR (fraction(y) != 0). Its error is strictly less than one alignment unit. When inexact, its low bit is one.

There are two exhaustive cases:

1. Alignment is exact. The unsigned sum or magnitude difference is the exact mathematical sum in the common scale. Deep opposite-sign cancellation is therefore preserved. Equal or adjacent exponents are always in this case because the unaligned terms have at least 15 trailing zeros.

2. Alignment loses bits. The exponent gap must be at least 16 (and at least 40 if the smaller term is C). The larger term cannot suffer deep cancellation: the result's leading bit remains at position 61, 62 or 63. The larger term retains a zero low bit, while the jammed smaller term is odd; therefore their sum or difference is odd. The exact result differs from that integer by less than one unit and has the same sign. A binary32 truncation boundary is a multiple of at least 2^38 alignment units. An odd retained integer cannot equal such a boundary; its nonzero integer distance may be exactly one. The strict error below one therefore cannot cross the boundary. The same argument preserves the leading exponent. Subnormal packing uses an equal or coarser quantum.

This proves that jamming preserves the final towards-zero result even with opposite signs. No intermediate product is rounded to binary32.

Same-sign addition fits in u64: each normalised term is strictly below 2^63. Opposite-sign addition subtracts the smaller aligned magnitude from the larger; the selected result cannot underflow. Both unsigned differences can be computed safely before selection because integer wraparound is defined.

## Single packing and subnormals

After signed addition, the integer magnitude M represents:

    abs(result) = M * 2^(E - 362)

Let k be its highest set-bit index. Its normal biased exponent is E + k - 235. Define:

    offset = max(E + k - 236, 0)
    quantum = offset + 213

The significand is obtained by shifting M right by quantum - E, or left by E - quantum if that difference is negative. This is the only towards-zero rounding. For normal results, the right distance is k - 23. For subnormals, offset is zero and the chosen quantum is exactly 2^-149.

The packed magnitude is (offset << 23) + significand. The retained leading bit supplies the normal exponent increment; subnormal significands have no implicit bit. No rounding increment is added. Consequently small nonzero results can become a sign-preserving zero, and no rounded subnormal spuriously becomes the smallest normal.

Every executed shift is bounded below 64. The packer separately selects zero for a right distance above 63, so clamping cannot retain a spurious high bit. Zero highest-bit queries are explicitly selected to zero. For nonzero results, the normal left distance is 23 - k and is at most 23; the subnormal left distance is at most 22 - k. Left shifts only normalise exact significant bits; inexact alignments have at least 38 discarded bits at the final pack.

## Overflow, infinities, NaNs and signed zero

Finite overflow in round-towards-zero yields the signed largest finite binary32 value, rather than infinity. The helper clamps the unsigned packed magnitude to 0x7f7fffff before attaching its sign. The conservative finite exponent bound is offset <= 382; even adding a 24-bit significand after shifting offset by 23 remains below 2^32.

Infinite inputs are classified separately from finite overflow. An infinite product is possible only when a factor is infinite; an arbitrarily large finite exact product remains finite for addition to an infinite c. Zero times infinity, opposite-sign infinite product/addend, or any NaN input returns a quiet NaN. The existing directed-multiply canonical quiet NaN 0x7fffffff is reused; guest NaN payload preservation is not promised.

An exact zero from opposite signs is positive in RZ mode. If both the product and c are zero with the same sign, that sign is retained. A nonzero exact result that truncates to zero retains its result sign. These rules match NVIDIA's __fmaf_rz contract.

## Emission and admission boundaries

The module contains one uint(uint, uint, uint) helper only when FFMA.RZ is emitted. It is marked DontInline, matching the existing native shared-helper convention, and uses only its parameters, module constants, integer instructions and integer GLSL operations. The original instruction applies operand modifiers, whole-instruction predication and register publication around an ordinary function call.

The helper introduces no Float64 or new device capability: native shaders already require Int64. It changes no entry-point rounding/denormal execution mode and does not weaken float-control admission. Shader FMA feature/requirement fields continue to describe only the actual native OpFmaKHR widths elsewhere in the shader. Driver code generation may inline independently. This qualification demonstrates one helper in raw emitted SPIR-V; production optimiser and driver shape remain a separate gate.

The numerical proof is algebraic. Qualification uses these seven authenticated failed original shaders and their real declarations; no fabricated arithmetic shaders, synthetic numerical vectors or altered guest instructions are used. A successful compiler/validator qualification does not replace the assembled optimiser, device creation and Forest gate owned by integration. The full culling/depth-authority and white-petal visual rows remain open.


## Retained source qualification

Source 0268e12220c5ed01d69101bf0f12261a1d4b076b built with Rust/Cargo 1.100.0 in 5.36 seconds. The actual compiled emitter was frozen with SHA256 4a9017a9f6255e321dde0f721ef2429aa2e6ea80423de0bc9b07bd6170fbaa71. All seven originals compiled and passed Vulkan 1.4 spirv-val. Each raw module has one 153-instruction DontInline helper containing one uint64 multiply and no memory or floating-point operations. Typed requirements match all 4,020 remaining native F32 OpFmaKHR operations.

There are 17 original sites and 18 emitted calls. Source 06202b99's instruction 4700 appears in two existing BlockDispatch continuations; both calls load the same original operand register variables and store the same destination. Every emitted call maps to an original site. The private receipt's initial one-call-per-site assertion was corrected to retain this actual mapping, then only the four unfinished original qualifications were run with the same frozen emitter. The compiler, validator and lowering did not fail that assertion.

The adjacent qualification-fma-rz.json retains full identities, declared extents, input/output hashes, tool provenance, exit codes, durations, exact width requirements and per-original-site call multiplicity. The numerical guarantees above come from the algebraic proof; these source checks establish authenticated input coverage and structurally valid emission.
