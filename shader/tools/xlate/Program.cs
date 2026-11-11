// TOTK Vulkan adaptation of MacNativeGames games/totk/tools/totk_xlate/Program.cs (MIT, see LICENSE; MNG commit b75be8cf).
// Provenance: that file is based on D2R Mobile dm/gfx/tools/dmsh_xlate/Program.cs. Changes here: SPIR-V for Vulkan is the final
// output (no MSL service, no VertexCounterLowering, no NEAR_IS_MINUS_W rewrite), depth clip control reported as supported,
// non-constant texture offsets reported as unsupported, --disasm dropped.
// Protocol (stdout carries replies only; diagnostics go to stderr):
//   totk_xlate --serve              one request per stdin line: {"job": {...}, "out": "<dir>"}; one reply line per request:
//                                   "ok <key>" or "fail <key> <message>"; a malformed line gets "fail ? <message>" and the loop continues.
//   totk_xlate <jobs.json> <outdir> batch mode: a JSON array of jobs, prints a summary, exit 1 if any failed.
//   job: { "key", "stage": "vs|gs|ps|cs|task|mesh", "code": path (graphics = 0x50-byte SPH + instructions, compute = instructions), "c1": hex,
//          "tex": {slot: type}, "img": {slot: {type, fmt}}, "attr": {loc: float|sint|uint}, "fout": {idx: float|sint|uint},
//          "local": [x, y, z], "shared": bytes, "debug": bool, "reduced": bool, "softfloat64": bool,
//          "sbuf_align": int, "subgroup": int }
//   GS additionally requires "geometry_version": 1 and "gs_input": "points|lines|lines_adjacency|triangles|triangles_adjacency".
//   Portable passthrough GS requires geometry_version 2 and gs_passthrough_skip: eight uint32 hardware skip words.
//   Its initial subset is one triangle invocation, Position and whole user vec4 attributes, without explicit output writes.
//   Geometry fields are rejected on other stages; ordinary GS retains geometry_version 1.
//   Task/mesh requires mesh_version 2 and mesh paired allocation/SPH metadata (runtime/nvn_mesh_control.h).
//   Version 2 uses private C0+0x8f0 for the initial workgroup base; child mesh IDs stay task-relative.
//   The complete metadata, including task pair identity, is part of the runtime's shader cache identity.
//   Output: <out>/<key>.spv and <out>/<key>.res.json (bindings, queried slots, notes).
using Ryujinx.Common.Memory;
using Ryujinx.Graphics.Shader;
using Ryujinx.Graphics.Shader.Translation;
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Linq;
using System.IO;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text.Json;
using System.Text.Json.Nodes;

static class SwshXlate
{
    const int TexBase = 0x168, SampBase = 0x568;   // NVN 分离贴图 / 采样器句柄在 c[2] 的字节基址（每槽 8 字节；dm/gfx/tools/maxwell_refs.py 全量实测） | byte base of NVN separate texture / sampler handles in c[2] (8 bytes per slot; full measurement in dm/gfx/tools/maxwell_refs.py)

    sealed class Accessor : IGpuAccessor
    {
        readonly byte[] _code; readonly JsonObject _job; int _binding = 1; public readonly List<string> Notes = new(); public readonly SortedSet<int> TexQueried = new(), ImgQueried = new();
        readonly byte[] _c1;
        readonly int _rootBytes;
        public readonly Dictionary<int, (int Slot, int Offset)> NativeBindlessTables = new();
        public readonly Dictionary<int, List<uint[]>> NativeBindlessWords = new();
        public readonly Dictionary<int, (uint Mask, uint Value)> NativeBindlessResidues = new();
        public readonly Dictionary<int, (int Slot, int Offset, int ViewBinding)> NativeBindlessMaps = new();
        public int StorageFaultBinding { get; private set; } = -1;
        public int StorageCandidatesVersion { get; }
        public MeshShaderInfo Mesh { get; }
        bool ArchiveStatic => _job["archive_static"]?.GetValue<bool>() == true;
        public MeshShaderInfo QueryMeshShaderInfo() => Mesh;
        public int GeometryVersion { get; }
        public string GeometryInputName { get; }
        public InputTopology GeometryInput { get; } = InputTopology.Triangles;
        public int GeometryInputVertices { get; }
        public string GeometryOutputName { get; }
        public uint[] GeometryPassthroughSkip { get; }
        public int GeometryPassthroughAttributes { get; }
        public Accessor(byte[] code, JsonObject job)
        {
            _code = code; _job = job; _c1 = job["c1"] is JsonNode h ? Convert.FromHexString((string)h) : Array.Empty<byte>();
            bool meshStage = (string)job["stage"] is "task" or "mesh";
            if (meshStage)
            {
                if (job["mesh_version"]?.GetValue<int>() != 2 || job["mesh"] is not JsonObject m)
                    throw new InvalidDataException("task/mesh requires mesh_version 2 and explicit paired metadata");
                int GetMesh(string name, int min, int max)
                {
                    if (m[name] is not JsonValue v || !v.TryGetValue<int>(out int n) || n < min || n > max)
                        throw new InvalidDataException("invalid mesh " + name);
                    return n;
                }
                bool task = (string)job["stage"] == "task";
                int topology = GetMesh("topology", 0, 4);
                if (topology is not (0 or 1 or 4)) throw new InvalidDataException("unsupported mesh topology");
                byte[] vertex = Convert.FromHexString(m["vertex_sph"].GetValue<string>());
                byte[] primitive = Convert.FromHexString(m["primitive_sph"].GetValue<string>());
                if (vertex.Length != 80 || primitive.Length != 80 || code.Length < 0x60 || code.Length % 8 != 0)
                    throw new InvalidDataException("incomplete mesh SPH or code");
                if (!task && !code.AsSpan(0, 80).SequenceEqual(vertex))
                    throw new InvalidDataException("mesh SPH differs from paired metadata");
                int payload = GetMesh("payload_words", 1, 511 * 32);
                int local = GetMesh("local_words", 1, 511 * 32), passed = GetMesh("passed_words", 0, 511 * 32);
                if (local != payload || passed > local || local % 32 != 0 || passed % 32 != 0)
                    throw new InvalidDataException("mesh payload line allocation");
                if (m["task_identity"] is not JsonValue identity || !identity.TryGetValue<string>(out string id) ||
                    id.Length != 16 || !ulong.TryParse(id, System.Globalization.NumberStyles.HexNumber, null, out ulong pairIdentity))
                    throw new InvalidDataException("mesh task pair identity must be 16 hex digits");
                Mesh = new MeshShaderInfo {
                    Task = task, Threads = GetMesh("threads", 1, 63), PayloadWords = payload,
                    Topology = topology, MaxVertices = GetMesh("max_vertices", task ? 0 : 1, 511),
                    MaxPrimitives = GetMesh("max_primitives", task ? 0 : 1, 1023),
                    TaskThreads = GetMesh("task_threads", 0, 63),
                    VertexLines = task ? [] : MeshShaderInfo.OutputLines(vertex),
                    PrimitiveLines = task ? [] : MeshShaderInfo.OutputLines(primitive),
                };
                if ((Mesh.TaskThreads == 0 ? (pairIdentity != 0 || passed != 0 || payload != 32) :
                                              (pairIdentity == 0 || passed == 0)) ||
                    (task && (Mesh.TaskThreads != Mesh.Threads || Mesh.TaskThreads == 0 ||
                              Mesh.MaxVertices != 0 || Mesh.MaxPrimitives != 0)))
                    throw new InvalidDataException("mesh task pairing/allocation context is inconsistent");
                if (job.ContainsKey("c0") || job.ContainsKey("c0_version") || job.ContainsKey("c0_roots"))
                    throw new InvalidDataException("mesh does not use the compute driver layout");
            }
            else if (job.ContainsKey("mesh") || job.ContainsKey("mesh_version"))
                throw new InvalidDataException("mesh metadata requires task/mesh stage");
            if (job.TryGetPropertyValue("storage_candidates_version", out JsonNode storageVersion))
            {
                if (storageVersion is not JsonValue value || !value.TryGetValue<int>(out int parsed) || parsed is not (0 or 1 or 2 or 3 or 4))
                    throw new InvalidDataException("unsupported storage_candidates_version; expected integer 0 through 4");
                StorageCandidatesVersion = parsed;
            }
            if (StorageCandidatesVersion is 1 or 2 && ((string)job["stage"] != "cs" || job["c0"] is not JsonArray))
                throw new InvalidDataException("storage candidates require NVN 2 compute root layout version 2");
            if (StorageCandidatesVersion >= 3 && !QueryNativeRegisterBanks())
                throw new InvalidDataException("storage candidates version 3+ requires native register-bank metadata");
            if ((string)job["stage"] == "gs")
            {
                if (job["geometry_version"] is not JsonValue version || !version.TryGetValue<int>(out int v) || v is not (1 or 2))
                    throw new InvalidDataException("GS requires geometry_version integer 1 or 2");
                if (job["gs_input"] is not JsonValue input || !input.TryGetValue<string>(out string name))
                    throw new InvalidDataException("GS requires a supported gs_input topology");
                (GeometryInput, GeometryInputVertices) = name switch
                {
                    "points" => (InputTopology.Points, 1),
                    "lines" => (InputTopology.Lines, 2),
                    "lines_adjacency" => (InputTopology.LinesAdjacency, 4),
                    "triangles" => (InputTopology.Triangles, 3),
                    "triangles_adjacency" => (InputTopology.TrianglesAdjacency, 6),
                    _ => throw new InvalidDataException("Unsupported GS input topology: " + name),
                };
                if (code.Length < 0x60 || code.Length % 8 != 0)
                    throw new InvalidDataException("GS requires a complete 0x50-byte SPH and instructions");
                uint word0 = BitConverter.ToUInt32(code, 0);
                if (((word0 >> 10) & 15) != (uint)ShaderStage.Geometry)
                    throw new InvalidDataException("GS request requires a geometry SPH stage");
                bool passthrough = (word0 & (1u << 24)) != 0;
                if (v == 1 && passthrough)
                    throw new NotSupportedException("Passthrough GS requires explicit downstream varying linkage");
                if (v == 1 && job.ContainsKey("gs_passthrough_skip"))
                    throw new InvalidDataException("Passthrough skip words require geometry_version 2");
                if (v == 2 && !passthrough)
                    throw new InvalidDataException("geometry_version 2 requires a passthrough GS SPH");
                if ((BitConverter.ToUInt32(code, 8) >> 24) == 0 || (BitConverter.ToUInt32(code, 16) & 0xfff) == 0)
                    throw new InvalidDataException("GS requires nonzero invocation and output vertex counts");
                GeometryOutputName = ((BitConverter.ToUInt32(code, 12) >> 24) & 15) switch
                {
                    1 => "points", 6 => "line_strip", 7 => "triangle_strip",
                    _ => throw new InvalidDataException("Unsupported GS output topology"),
                };
                GeometryVersion = v;
                GeometryInputName = name;
                if (v == 2)
                {
                    if ((word0 & 31) != 1 || ((word0 >> 5) & 31) != 3)
                        throw new InvalidDataException("Portable passthrough requires a Maxwell kind-1 version-3 SPH");
                    if (name != "triangles" || GeometryOutputName != "triangle_strip" ||
                        (BitConverter.ToUInt32(code, 8) >> 24) != 1 || (BitConverter.ToUInt32(code, 16) & 0xfff) != 1)
                        throw new NotSupportedException("Portable passthrough requires triangles, triangle strip, one invocation and raw maximum vertex count 1");
                    if (job.ContainsKey("c0") || job.ContainsKey("c0_version") || job.ContainsKey("c0_roots"))
                        throw new InvalidDataException("Portable passthrough does not accept a compute driver layout");
                    if (job["gs_passthrough_skip"] is not JsonArray skip || skip.Count != 8)
                        throw new InvalidDataException("Portable passthrough requires exactly eight uint32 skip words");
                    GeometryPassthroughSkip = new uint[8];
                    for (int i = 0; i < 8; i++)
                    {
                        if (skip[i] is not JsonValue value || !value.TryGetValue<uint>(out uint word))
                            throw new InvalidDataException("Passthrough skip words must be uint32 integers");
                        GeometryPassthroughSkip[i] = word;
                    }
                    // Attribute components are hardware word bits: Position is 28..31 and user vec4s are 32..159.
                    // Other builtins and partial user vectors need a wider lowering contract.
                    if (GeometryPassthroughSkip[0] != 0x0fffffffu || GeometryPassthroughSkip[5] != uint.MaxValue ||
                        GeometryPassthroughSkip[6] != uint.MaxValue || GeometryPassthroughSkip[7] != uint.MaxValue)
                        throw new NotSupportedException("Portable passthrough requires full Position and no other builtin components");
                    int attributes = 0;
                    for (int location = 0; location < 32; location++)
                    {
                        uint components = (GeometryPassthroughSkip[1 + location / 8] >> ((location % 8) * 4)) & 15;
                        if (components is not (0 or 15))
                            throw new NotSupportedException("Portable passthrough requires whole user vec4 attributes");
                        if (components == 0) attributes |= 1 << location;
                    }
                    GeometryPassthroughAttributes = attributes;
                }
            }
            else
            {
                if (job.ContainsKey("geometry_version") || job.ContainsKey("gs_input") || job.ContainsKey("gs_passthrough_skip"))
                    throw new InvalidDataException("Geometry fields require the GS stage");
                if ((string)job["stage"] != "cs" && code.Length >= 0x50 &&
                    ((BitConverter.ToUInt32(code, 0) >> 10) & 15) == (uint)ShaderStage.Geometry)
                    throw new InvalidDataException("Geometry SPH requires the GS request contract");
            }
            if (job["c0"] != null)
            {
                if (job["c0_version"]?.GetValue<int>() != 2 || job["c0"] is not JsonArray counts || counts.Count != 4 ||
                    job["c0_roots"] is not JsonArray roots || roots.Count != 8)
                    throw new InvalidDataException("NVN 2 compute requires root layout version 2; regenerate shader inputs");
                foreach (JsonNode root in roots)
                {
                    int words = root.GetValue<int>();
                    if (words < 0 || words > 64) throw new InvalidDataException("NVN 2 root table exceeds 64 words");
                    _rootBytes += ((words + 3) & ~3) * 4;
                }
                if ((int)counts[0] < 0 || (int)counts[0] > 32 || (int)counts[1] < 0 || (int)counts[1] > 16 ||
                    (int)counts[2] < 0 || (int)counts[2] > 16 || (int)counts[3] < 0 || (int)counts[3] > 128 ||
                    16 + _rootBytes + 16 * ((int)counts[1] + (int)counts[2]) + 8 * ((int)counts[0] + (int)counts[3]) > 0x800)
                    throw new InvalidDataException("NVN 2 compute parameter block exceeds the host layout");
            }
        }
        // c1 常数段（着色器包控制段前 0x100 字节）：间接跳转 BRX 的跳转表在这里（LDC c[1]）；不提供时翻译器解不出跳转目标、控制流出错（粒子着色器死循环）
        // c1 constant segment (the 0x100 bytes before the control segment in the shader package): the jump table of indirect jump BRX lives here (LDC c[1]); without it the translator cannot resolve jump targets and control flow goes wrong (particle shaders loop forever)
        public uint ConstantBuffer1Read(int offset) { if (offset >= 0 && offset + 4 <= _c1.Length) return BitConverter.ToUInt32(_c1, offset); Notes.Add($"c1 读越界 +{offset:X}（c1 长 {_c1.Length}）"); return 0; }
        // 全部资源放进第 0 组，各占不同绑定号（spirv-cross 出成一个参数缓冲）；常量段号 index 的缓冲由翻译器给 binding = index+1 的惯例不依赖
        // All resources go into set 0, each with a distinct binding number (spirv-cross emits them as one argument buffer); the translator's convention of giving the buffer of constant segment number index binding = index+1 is not relied on
        public SetBindingPair CreateConstantBufferBinding(int index) => new(0, _binding++);
        public SetBindingPair CreateImageBinding(int count, bool isBuffer) { int b = _binding; _binding += count; return new(0, b); }
        public SetBindingPair CreateStorageBufferBinding(int index) => new(0, _binding++);
        public SetBindingPair CreateTextureBinding(int count, bool isBuffer) { int b = _binding; _binding += Math.Max(count, 1); return new(0, b); }
        public ReadOnlySpan<ulong> GetCode(ulong address, int minimumSize) => MemoryMarshal.Cast<byte, ulong>(new ReadOnlySpan<byte>(_code)[(int)address..]);
        public int QuerySamplerArrayLengthFromPool() => 32;
        public int QueryTextureArrayLengthFromBuffer(int slot) => 32;
        public int QueryTextureArrayLengthFromPool() => 32;

        string Get(string table, int slot) => _job[table] is JsonObject t && t[slot.ToString()] is JsonNode n ? (n is JsonObject o ? (string)o["type"] : (string)n) : null;
        int TexSlot(int handle, int cbufSlot)
        {
            (int off0, _, _) = TextureHandle.UnpackOffsets(handle);
            int bytes = off0 * 4;
            // SDK task/mesh BindTexture selects the stage's C2 bank and writes one
            // handle at 0x20 + 8*slot, rather than the legacy separate-handle region.
            if (Mesh != null)
                return (cbufSlot < 0 || cbufSlot == 2) && bytes >= 0x20 && bytes < 0x120 && (bytes - 0x20) % 8 == 0
                    ? (bytes - 0x20) / 8 : -1;
            // "c0": [images, uniform buffers, storage buffers, textures] of an NVN 2 compute bank (the host's gfx_shader.c,
            // NVN2_C0_LAYOUT): a 16-byte head, separately padded root tables, uniform/storage tables, texture and
            // image handles. Root counts are independent of the number of images. Texture/image handles are 8 bytes.
            if (_job["c0"] is JsonArray c && c.Count == 4)
            {
                int tex = 0x10 + _rootBytes + 16 * ((int)c[1] + (int)c[2]), img = tex + 8 * (int)c[3];
                if (bytes >= tex && bytes < img && (bytes - tex) % 8 == 0) return (bytes - tex) / 8;
                if (bytes >= img && bytes < img + 8 * (int)c[0] && (bytes - img) % 8 == 0) return (bytes - img) / 8;
                return -1;
            }
            return (cbufSlot < 0 || (cbufSlot & 0xffff) == 2) && bytes >= TexBase && bytes < SampBase && (bytes - TexBase) % 8 == 0 ? (bytes - TexBase) / 8 : -1;
        }
        public SamplerType QuerySamplerType(int handle, int cbufSlot = -1)
        {
            if (ArchiveStatic) throw new RuntimeSpecializationRequiredException($"sampled texture shape at handle {handle:X}, cbuf {cbufSlot}");
            int slot = TexSlot(handle, cbufSlot);
            if (slot >= 0) TexQueried.Add(slot);
            string t = slot >= 0 ? Get("tex", slot) ?? Get("img", slot) : null;
            if (t == null) { Notes.Add($"贴图句柄 {handle:X}（常量段 {cbufSlot}，槽 {slot}）无 PC 类型，按 2D"); return SamplerType.Texture2D; }
            if (t.EndsWith("_depth")) t = t.Substring(0, t.Length - 6);   // depth-format texture: same sampler type here; the host binds a depth view
            return t switch
            {
                "1d" => SamplerType.Texture1D, "1darray" => SamplerType.Texture1D | SamplerType.Array,
                "buffer" => SamplerType.TextureBuffer, "2d" => SamplerType.Texture2D, "2darray" => SamplerType.Texture2D | SamplerType.Array,
                "2dms" => SamplerType.Texture2D | SamplerType.Multisample, "2dmsarray" => SamplerType.Texture2D | SamplerType.Multisample | SamplerType.Array,
                "3d" => SamplerType.Texture3D, "cube" => SamplerType.TextureCube, "cubearray" => SamplerType.TextureCube | SamplerType.Array,
                _ => SamplerType.Texture2D,
            };
        }
        // Sampled textures and storage images have independent slot banks. Only the sampled numeric class matters;
        // R32* are representative formats, not requests to reinterpret the bound view's texel layout.
        public TextureFormat QuerySampledTextureFormat(int handle, int cbufSlot = -1)
        {
            if (ArchiveStatic) throw new RuntimeSpecializationRequiredException($"sampled texture numeric type at handle {handle:X}, cbuf {cbufSlot}");
            int slot = TexSlot(handle, cbufSlot);
            if (slot >= 0) TexQueried.Add(slot);
            string f = _job["tex"] is JsonObject t && slot >= 0 && t[slot.ToString()] is JsonObject o ? (string)o["fmt"] : null;
            if (f == null) return TextureFormat.Unknown; // Legacy requests declare float sampled images.
            if (!Enum.TryParse(f, true, out TextureFormat tf))
                throw new InvalidDataException($"Invalid sampled texture format {f} at slot {slot}");
            return tf;
        }
        public TextureFormat QueryTextureFormat(int handle, int cbufSlot = -1)
        {
            if (ArchiveStatic) throw new RuntimeSpecializationRequiredException($"storage image format at handle {handle:X}, cbuf {cbufSlot}");
            int slot = TexSlot(handle, cbufSlot);
            if (slot >= 0) ImgQueried.Add(slot);
            string f = _job["img"] is JsonObject t && slot >= 0 && t[slot.ToString()] is JsonObject o ? (string)o["fmt"] : null;
            if (f == null) { Notes.Add($"图像句柄 {handle:X} 槽 {slot} 无 PC 格式，按 R8G8B8A8Unorm"); return TextureFormat.R8G8B8A8Unorm; }
            return Enum.TryParse(f, true, out TextureFormat tf) ? tf : TextureFormat.R8G8B8A8Unorm;
        }
        int Local(int i) => _job["local"] is JsonArray a && a.Count > i ? (int)a[i] : 1;
        public int QueryComputeLocalSizeX() => Local(0);
        public int QueryComputeLocalSizeY() => Local(1);
        public int QueryComputeLocalSizeZ() => Local(2);
        public int QueryComputeSharedMemorySize() => _job["shared"] is JsonNode n ? (int)n : 0;   // 配对 PC 的 groupshared 声明之和 | sum of the paired PC shader's groupshared declarations
        static AttributeType Attr(string s) => s switch { "sint" => AttributeType.Sint, "uint" => AttributeType.Uint, _ => AttributeType.Float };
        public GpuGraphicsState QueryGraphicsState()
        {
            Array32<AttributeType> attr = default; Array8<AttributeType> fout = default;
            if (_job["attr"] is JsonObject a) foreach (var kv in a) attr[int.Parse(kv.Key)] = Attr((string)kv.Value);
            if (_job["fout"] is JsonObject f) foreach (var kv in f) fout[int.Parse(kv.Key)] = Attr((string)kv.Value);
            // Vulkan: VK_EXT_depth_clip_control handles NEAR_IS_MINUS_W, so the shader is never rewritten ("depth_minus_w" in a job is ignored).
            const bool depthMinusW = false;
            // "early_fragment_tests": the fragment shader's NVN control byte +0x718 (the driver's early-Z-force, Ryujinx's
            // EarlyZForce); the SPIR-V then declares EarlyFragmentTests (MacNativeGames ae8f4f4).
            bool earlyZ = _job["early_fragment_tests"] is JsonValue ez && ez.TryGetValue<bool>(out bool eb) && eb;
            return new GpuGraphicsState(earlyZ, GeometryInput, false, TessPatchType.Triangles, TessSpacing.EqualSpacing,
                false, false, false, depthMinusW, false, 1f, AlphaTestOp.Always, 0f, attr, false, fout, false,
                false /* 不做 Y 取反 | no Y flip */, true /* 原点左上 | origin upper-left */, false,
                archiveUnresolvedIo: ArchiveStatic);
        }
        public bool QueryHostSupportsDepthClipControl() => true;
        public bool QueryHostSupportsGeometryShaderPassthrough() => false;
        // Formatless images still need the correct float/int/uint sampled type.
        // Native image bindings supply their view format; retain it in the declaration and cache key.
        public bool QueryHostSupportsImageLoadFormatted() => !QueryNativeRegisterBanks();
        // Vulkan: the ConstOffset / ConstOffsets image operands Ryujinx emits must be constants. A TLD4.PTP whose offsets
        // come from registers (agl_technique_pfx compute b940aa86, dfe7662f) otherwise becomes an OpConstantComposite over
        // computed ids, which spirv-val rejects; false makes TexturePass emulate only non-constant offsets.
        public bool QueryHostSupportsNonConstantTextureOffset() => false;
        // "softfloat64": true lowers FP64 operations to FP32 (Ryujinx's DoubleToFloat pass), for a host without shaderFloat64.
        public bool QueryHostSupportsShaderFloat64() => _job["softfloat64"] is not JsonValue v || !(v.TryGetValue<bool>(out bool b) && b);
        public bool QueryHostSupportsTextureShadowLod() => true;
        // Sub-texel precision bits of a host whose gathers round differently from Maxwell (AMD, Intel): Ryujinx then
        // biases gather coordinates so the same texels are picked (TexturePass.InsertCoordGatherBias). 0: no bias.
        public int QueryHostGatherBiasPrecision() => _job["gather_bias"] is JsonNode n ? (int)n : 0;
        // 作业 reduced = true：放宽精度——翻译器只给强制精确的运算打 NoContraction（缺省全部打：保持 Maxwell 分开舍入的逐位结果，代价是 MSL 里大量禁优化的 spvFMul 等）
        // Job reduced = true: relaxed precision - the translator marks NoContraction only on operations that must be exact (the default marks all: keeps the bit-exact results of Maxwell's separate rounding, at the cost of many optimization-disabled spvFMul etc. in the MSL)
        public bool QueryHostReducedPrecision() => _job["reduced"] is JsonNode n && (bool)n;
        // Host answers for GPUs other than the RX 9070 (runtime/vk_caps.c); absent from the job they keep Ryujinx's defaults.
        // "sbuf_align": n: the host binds each storage buffer at its guest address rounded down to n (minStorageBufferOffsetAlignment
        // above 4), so storage offsets count from there (Ryujinx's unaligned path; the multi-target path uses n too).
        public bool QueryHasUnalignedStorageBuffer() => _job["sbuf_align"] is JsonNode;
        public bool QueryStorageBufferRuntimeCandidates() => StorageCandidatesVersion != 0;
        public bool QueryStorageBufferPointerPaths() => StorageCandidatesVersion >= 2;
        public int QueryStorageBufferRuntimeStage() => StorageCandidatesVersion < 3 ? 0 : (string)_job["stage"] switch
        {
            "vs" => 0, "ps" => 1, "gs" => 2, "cs" => 5, "task" => 6, "mesh" => 7,
            _ => throw new InvalidDataException("unsupported guarded storage stage"),
        };
        public ReadOnlySpan<int> QueryStorageBufferRuntimeDescriptorOffsets(int cbufSlot)
        {
            if (StorageCandidatesVersion == 0 || cbufSlot != 0 || _job["c0"] is not JsonArray counts)
                return ReadOnlySpan<int>.Empty;
            // The packed NVN 2 uniform/storage tables contain 16-byte typed
            // descriptors: address64, size32, reserved32. Indexed LDC can select
            // any entry, but sizes and texture handles are never pointer pairs.
            int count = (int)counts[1] + (int)counts[2];
            int first = (16 + _rootBytes) / 4;
            return Enumerable.Range(0, count).Select(i => first + 4 * i).ToArray();
        }
        public bool QueryNativeRegisterBanks() => _job["native_register_banks"] is JsonValue value && value.TryGetValue<bool>(out bool enabled) && enabled;
        public bool QueryNativeBindlessTables() => QueryNativeRegisterBanks() && _job["native_bindless_version"]?.GetValue<int>() == 10;
        public bool QueryHostSupportsShaderNonUniformIndexing() => QueryNativeBindlessTables();
        public void RegisterNativeBindlessTable(int binding, int cbufSlot, int cbufOffset, uint[] wordCode, uint byteMask, uint byteResidue)
        {
            if (NativeBindlessTables.TryGetValue(binding, out var previous) && previous != (cbufSlot, cbufOffset))
                throw new NotSupportedException($"Native bindless binding {binding} refers to different source tables.");
            NativeBindlessTables[binding] = (cbufSlot, cbufOffset);
            if (NativeBindlessResidues.TryGetValue(binding, out var residue))
            {
                byteMask &= residue.Mask;
                uint different = (residue.Value ^ byteResidue) & byteMask;
                if (different != 0) byteMask &= (1u << System.Numerics.BitOperations.TrailingZeroCount(different)) - 1;
            }
            NativeBindlessResidues[binding] = (byteMask, byteResidue & byteMask);
            if (!NativeBindlessWords.TryGetValue(binding, out var expressions))
                NativeBindlessWords[binding] = expressions = new();
            if (wordCode == null) NativeBindlessWords[binding] = null;
            else if (expressions != null && !expressions.Any(x => x.AsSpan().SequenceEqual(wordCode))) expressions.Add(wordCode);
        }
        public void RegisterNativeBindlessMap(int binding, int cbufSlot, int cbufOffset, int viewBinding) =>
            NativeBindlessMaps.Add(binding, (cbufSlot, cbufOffset, viewBinding));
        public int QueryOotVisualWorkaround()
        {
            if (!_job.ContainsKey("oot_visual_workaround")) return 0;
            if (!QueryNativeRegisterBanks() || _job["oot_visual_workaround"] is not JsonValue v ||
                !v.TryGetValue<int>(out int mode) ||
                !((mode == 1 && (string)_job["stage"] == "cs") || (mode == 2 && (string)_job["stage"] == "ps")))
                throw new InvalidDataException("invalid native OoT visual workaround mode/stage");
            return mode;
        }
        public bool QueryNativeCooperativeMatrix()
        {
            if (_job["native_cooperative_matrix"] is not JsonNode requested || !requested.GetValue<bool>()) return false;
            // This is a host capability, also sent for compute shaders without HMMA.
            // Tile/subgroup shape is checked only when a matrix helper is emitted.
            return (string)_job["stage"] == "cs" && QueryNativeRegisterBanks() && QueryHostSubgroupSize() == 32;
        }
        public bool QueryHostSupportsStorageBufferArrayLength() => true;
        public bool QueryPhysicalStorageLoads() => _job["physical_storage"]?.GetValue<bool>() == true;
        public bool QueryStorageAccessFaults() => StorageCandidatesVersion >= 4;
        public void RegisterStorageFaultBuffer(int binding) => StorageFaultBinding = binding;
        public int QueryHostStorageBufferOffsetAlignment() => _job["sbuf_align"] is JsonNode n ? (int)n : 16;
        // "subgroup": n: lanes per subgroup when the host cannot pin 32 (AMD GCN/Vega run 64): ballots and votes span n lanes.
        public int QueryHostSubgroupSize() => _job["subgroup"] is JsonNode n ? (int)n : 32;
        // Visual results must survive service stderr redirection and cached shader loads.
        public void Log(string message)
        {
            // Ryujinx would replace this unresolved texture operation with zero after logging it.
            if (message.StartsWith("Failed to find handle source for bindless access", StringComparison.Ordinal))
                throw new InvalidDataException(message);
            bool visual = message.StartsWith("TEMPORARY OoT visual workaround:", StringComparison.Ordinal);
            if (visual) Notes.Add(message);
            if (visual || Environment.GetEnvironmentVariable("DMSH_STACK") != null) Console.Error.WriteLine(message);
        }
    }


    internal static string Translate(JsonObject job, string outDir)   // also called by the --service mode (Service.cs)
    {
        string key = (string)job["key"];
            try
            {
                byte[] code = File.ReadAllBytes((string)job["code"]);
                var acc = new Accessor(code, job);
                // 作业 debug = false：关 DebugMode（DebugMode 会跳过 AST 优化器，产物满是临时变量；不改语义）
                // Job debug = false: turn off DebugMode (DebugMode skips the AST optimizer and the output is full of temporaries; semantics unchanged)
                var flags = (job["debug"] is JsonNode dbg && !(bool)dbg ? 0 : TranslationFlags.DebugMode) | ((string)job["stage"] == "cs" ? TranslationFlags.Compute : 0);
                var ctx = Translator.CreateContext(0, acc, new TranslationOptions(TargetLanguage.Spirv, TargetApi.Vulkan, flags));
                if (acc.GeometryVersion == 2)
                    ctx.SetGeometryPassthroughAttributes(acc.GeometryPassthroughAttributes);
                ShaderProgram p = ctx.Translate();
                if (acc.Mesh != null && p.Info.Stage != (acc.Mesh.Task ? ShaderStage.Task : ShaderStage.Mesh))
                    throw new InvalidDataException("mesh translation produced a different stage");
                if (acc.GeometryVersion != 0 && p.Info.Stage != ShaderStage.Geometry)
                    throw new InvalidDataException("Geometry translation produced a different stage");
                bool nativeMatrix = HasSpirvCapability(p.BinaryCode, 6022); // CooperativeMatrixKHR.
                int matrixShared = nativeMatrix ? checked(acc.QueryComputeLocalSizeX() * acc.QueryComputeLocalSizeY() * acc.QueryComputeLocalSizeZ() / 32 * 1536) : 0;
                int totalShared = checked(acc.QueryComputeSharedMemorySize() + matrixShared);
                if (nativeMatrix && (job["max_shared_memory"] is not JsonValue maxShared ||
                    !maxShared.TryGetValue<int>(out int limit) || totalShared > limit))
                    throw new InvalidDataException("Native cooperative matrix exceeds or lacks the host shared-memory limit");
                bool optimizeNativeCompute = (string)job["stage"] == "cs" && acc.QueryNativeRegisterBanks();
                byte[] spirv = p.BinaryCode;
                if (nativeMatrix || optimizeNativeCompute)
                {
                    spirv = OptimizeNativeSpirv(spirv, outDir, nativeMatrix);
                    string diagnostic = $"SPIR-V optimization {key} ({(nativeMatrix ? "matrix SSA+DCE" : "native compute -O")}): {p.BinaryCode.Length / 4} -> {spirv.Length / 4} words";
                    acc.Notes.Add(diagnostic);
                    Console.Error.WriteLine(diagnostic);
                }
                if (nativeMatrix && !HasSpirvCapability(spirv, 6022))
                    throw new InvalidDataException("SPIR-V optimization removed native cooperative matrix capability");
                WriteCacheAtomic(Path.Combine(outDir, key + ".spv"), spirv);
                var res = new JsonObject
                {
                    ["key"] = key, ["stage"] = (string)job["stage"], ["notes"] = new JsonArray(acc.Notes.ConvertAll(n => (JsonNode)n).ToArray()),
                    ["cbufs"] = new JsonArray(), ["sbufs"] = new JsonArray(), ["textures"] = new JsonArray(), ["images"] = new JsonArray(),
                    ["uses_frag_coord"] = p.Info.UsesFragCoord, ["frag_out_map"] = p.Info.FragmentOutputMap,
                    ["native_cooperative_matrix"] = nativeMatrix, ["matrix_shared_bytes"] = matrixShared, ["shared_bytes"] = totalShared,
                    ["storage_candidates_version"] = acc.StorageCandidatesVersion,
                    ["tex_queried"] = new JsonArray(acc.TexQueried.Select(x => (JsonNode)x).ToArray()), ["img_queried"] = new JsonArray(acc.ImgQueried.Select(x => (JsonNode)x).ToArray()),
                };
                if (acc.GeometryVersion != 0)
                {
                    res["geometry_version"] = acc.GeometryVersion;
                    res["gs_input"] = acc.GeometryInputName;
                    res["geometry"] = new JsonObject
                    {
                        ["input_vertices"] = acc.GeometryInputVertices, ["output_topology"] = acc.GeometryOutputName,
                        ["invocations"] = p.Info.ThreadsPerInputPrimitive, ["max_output_vertices"] = p.Info.GeometryMaxOutputVertices,
                        ["passthrough"] = false,
                    };
                    if (acc.GeometryVersion == 2)
                    {
                        res["gs_passthrough_skip"] = new JsonArray(acc.GeometryPassthroughSkip.Select(x => (JsonNode)x).ToArray());
                        res["geometry"]["source_passthrough"] = true;
                    }
                }
                if (acc.Mesh is MeshShaderInfo mesh)
                {
                    res["mesh_version"] = 2;
                    res["mesh"] = job["mesh"].DeepClone();
                    res["mesh"]["shared_bytes"] = mesh.SharedBytes;
                    res["mesh"]["vertex_components"] = mesh.VertexComponents;
                    res["mesh"]["primitive_components"] = mesh.PrimitiveComponents;
                }
                foreach (var b in p.Info.CBuffers) res["cbufs"].AsArray().Add((JsonNode)new JsonObject { ["binding"] = b.Binding, ["slot"] = b.Slot });
                foreach (var b in p.Info.SBuffers)
                {
                    var buffer = new JsonObject {
                        ["binding"] = b.Binding, ["slot"] = b.Slot, ["cb_slot"] = b.SbCbSlot, ["cb_offset"] = b.SbCbOffset, ["flags"] = (int)b.Flags,
                        ["pointer_offsets"] = new JsonArray((b.PointerOffsets ?? []).Select(x => (JsonNode)x).ToArray()) };
                    if (acc.NativeBindlessMaps.TryGetValue(b.Binding, out var map))
                    {
                        // BufferDescriptor stores Slot as a byte; this host-owned map has no guest slot.
                        buffer["slot"] = -1;
                        buffer["native_map"] = new JsonObject { ["version"] = 10, ["cb_slot"] = map.Slot, ["cb_offset"] = map.Offset, ["view_binding"] = map.ViewBinding };
                    }
                    if (b.Binding == acc.StorageFaultBinding)
                    {
                        buffer["slot"] = -2;
                        buffer["cb_slot"] = -1;
                        buffer["flags"] = 0x40 | 1;
                    }
                    res["sbufs"].AsArray().Add(buffer);
                }
                foreach (var (list, name) in new[] { (p.Info.Textures, "textures"), (p.Info.Images, "images") })
                    foreach (var t in list)
                    {
                        var texture = new JsonObject { ["binding"] = t.Binding, ["type"] = (int)t.Type, ["format"] = t.Format.ToString(), ["cbuf_slot"] = t.CbufSlot, ["handle"] = t.HandleIndex, ["array"] = t.ArrayLength, ["separate"] = t.Separate, ["flags"] = (int)t.Flags };
                        if (acc.NativeBindlessTables.TryGetValue(t.Binding, out var table))
                            texture["native_table"] = new JsonObject { ["version"] = 10, ["cb_slot"] = table.Slot, ["cb_offset"] = table.Offset,
                                ["byte_mask"] = acc.NativeBindlessResidues[t.Binding].Mask,
                                ["byte_residue"] = acc.NativeBindlessResidues[t.Binding].Value,
                                ["word_code"] = acc.NativeBindlessWords[t.Binding] is { } expressions ?
                                    new JsonArray(expressions.SelectMany(x => x).Select(x => (JsonNode)x).ToArray()) : null };
                        res[name].AsArray().Add(texture);
                    }
                if (job["c0"] is JsonNode c0) {
                    res["c0"] = c0.DeepClone();
                    res["c0_version"] = 2;
                    res["c0_roots"] = job["c0_roots"].DeepClone();
                }
                WriteCacheAtomic(Path.Combine(outDir, key + ".res.json"), System.Text.Encoding.UTF8.GetBytes(res.ToJsonString(new JsonSerializerOptions { WriteIndented = true })));
                return null;
            }
            catch (Exception e) { if (Environment.GetEnvironmentVariable("DMSH_STACK") != null) Console.Error.WriteLine(e.StackTrace); return $"{e.GetType().Name}: {e.Message.Split('\n')[0]}"; }
    }

    // Exercises the actual resource-query path with roots whose sizes cannot be inferred from imageCount.
    static int ProbeNvn2C0()
    {
        JsonObject job = JsonNode.Parse("""
            {"c0_version":2,"c0":[7,1,2,3],"c0_roots":[3,0,5,0,0,0,0,0],
             "tex":{"0":"3d","1":"cube"},"img":{"0":{"type":"2d","fmt":"R32Uint"}}}
            """).AsObject();
        var a = new Accessor(Array.Empty<byte>(), job);
        int checks = 0;
        void Check(bool value) { checks++; if (!value) throw new InvalidDataException("NVN 2 layout probe failed at check " + checks); }
        Check(a.QuerySamplerType(0x70 / 4, 0) == SamplerType.Texture3D);
        Check(a.QuerySamplerType(0x78 / 4, 0) == SamplerType.TextureCube);
        Check(a.QueryTextureFormat(0x88 / 4, 0) == TextureFormat.R32Uint);
        job["c0"][0] = 1;
        Check(new Accessor(Array.Empty<byte>(), job).QuerySamplerType(0x70 / 4, 0) == SamplerType.Texture3D);
        job["c0_roots"] = new JsonArray(0, 0, 0, 0, 0, 0, 0, 0);
        Check(new Accessor(Array.Empty<byte>(), job).QuerySamplerType(0x40 / 4, 0) == SamplerType.Texture3D);
        job.Remove("c0_version");
        bool rejected = false;
        try { _ = new Accessor(Array.Empty<byte>(), job); } catch (InvalidDataException) { rejected = true; }
        Check(rejected);
        Console.WriteLine($"probe-nvn2-c0: passed ({checks} checks)");
        return 0;
    }

    static readonly Lazy<string> SpirvOptPath = new(() => {
        string name = OperatingSystem.IsWindows() ? "spirv-opt.exe" : "spirv-opt";
        foreach (string dir in (Environment.GetEnvironmentVariable("PATH") ?? "").Split(Path.PathSeparator))
        {
            if (dir.Length == 0) continue;
            string path = Path.GetFullPath(Path.Combine(dir, name));
            if (!File.Exists(path)) continue;
            using var file = File.OpenRead(path);
            string hash = Convert.ToHexString(SHA256.HashData(file)).ToLowerInvariant();
            if (hash != SpirvOptBuild.Hash)
                throw new InvalidDataException($"spirv-opt at {path} differs from the translator build: expected {SpirvOptBuild.Hash}, got {hash}");
            return path;
        }
        throw new FileNotFoundException("spirv-opt required for native compute and cooperative matrix shaders");
    });

    static void RunSpirvOpt(params string[] args)
    {
        var start = new ProcessStartInfo(SpirvOptPath.Value) { UseShellExecute = false, RedirectStandardOutput = true, RedirectStandardError = true };
        // Match the native renderer's Vulkan API contract. Without an explicit
        // environment spirv-opt defaults to universal SPIR-V, not Vulkan rules.
        start.ArgumentList.Add("--target-env=vulkan1.4");
        foreach (string arg in args) start.ArgumentList.Add(arg);
        using var process = Process.Start(start) ?? throw new InvalidOperationException("Cannot start spirv-opt");
        var stdout = process.StandardOutput.ReadToEndAsync();
        string stderr = process.StandardError.ReadToEnd();
        process.WaitForExit();
        stdout.GetAwaiter().GetResult();
        if (process.ExitCode != 0) throw new InvalidDataException($"spirv-opt exited {process.ExitCode}: {stderr.Trim()}");
    }

    static void WriteCacheAtomic(string path, byte[] bytes)
    {
        string temporary = path + ".tmp-" + Guid.NewGuid().ToString("N");
        try { File.WriteAllBytes(temporary, bytes); File.Move(temporary, path, overwrite: true); }
        finally { File.Delete(temporary); }
    }

    static byte[] OptimizeNativeSpirv(byte[] spirv, string outDir, bool nativeMatrix)
    {
        string prefix = Path.Combine(outDir, ".spirv-opt-" + Guid.NewGuid().ToString("N"));
        string input = prefix + ".in", output = prefix + ".out";
        try
        {
            File.WriteAllBytes(input, spirv);
            if (nativeMatrix)
            {
                // Keep the matrix path's calls and native operations intact.
                RunSpirvOpt("--ssa-rewrite", "--eliminate-dead-code-aggressive", input, "-o", output);
            }
            else
            {
                // Inline register-bank helpers, scalarize locals and promote them to SSA
                // before the driver sees thousands of Function variables and calls.
                RunSpirvOpt("-O", input, "-o", output);
            }
            return File.ReadAllBytes(output);
        }
        finally
        {
            File.Delete(input);
            File.Delete(output);
        }
    }

    static bool HasSpirvCapability(byte[] binary, uint capability)
    {
        ReadOnlySpan<uint> words = MemoryMarshal.Cast<byte, uint>(binary);
        for (int i = 5; i < words.Length;)
        {
            int count = checked((int)(words[i] >> 16));
            if (count == 0 || i + count > words.Length) throw new InvalidDataException("Malformed SPIR-V instruction");
            if ((words[i] & 65535) == 17 && count == 2 && words[i + 1] == capability) return true;
            i += count;
        }
        return false;
    }

    static int Main(string[] args)
    {
        if (args.Length == 1 && args[0] == "--probe-nvn2-c0") return ProbeNvn2C0();
        if (args.Length == 1 && args[0] == "--serve")
        {
            // One request per line: {"job": {...}, "out": "<dir>"}; one reply line "ok <key>" / "fail <key> <message>".
            string line;
            while ((line = Console.ReadLine()) != null)
            {
                if (line.Length == 0) continue;
                string key = "?", err;
                try
                {
                    var req = JsonNode.Parse(line).AsObject(); var job = req["job"].AsObject(); string o = (string)req["out"];
                    key = (string)job["key"];
                    Directory.CreateDirectory(o);
                    err = Translate(job, o);
                }
                catch (Exception e) { err = $"{e.GetType().Name}: {e.Message.Split((char)10)[0]}"; }
                Console.WriteLine(err == null ? $"ok {key}" : $"fail {key} {err}");
                Console.Out.Flush();
            }
            return 0;
        }
        var jobs = JsonNode.Parse(File.ReadAllText(args[0])).AsArray(); string outDir = args[1]; Directory.CreateDirectory(outDir);
        int ok = 0, bad = 0;
        foreach (JsonObject job in jobs)
        {
            string err = Translate(job, outDir);
            if (err == null) ok++; else { bad++; Console.Error.WriteLine($"【红】{(string)job["key"]}：{err}"); }
        }
        Console.WriteLine($"翻译 {ok} 成功，{bad} 失败");
        return bad == 0 ? 0 : 1;
    }
}
