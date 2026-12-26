#include <llvm-c/Analysis.h>
#include <llvm-c/Core.h>
#include <llvm-c/Error.h>
#include <llvm-c/Target.h>
#include <llvm-c/TargetMachine.h>
#include <llvm-c/Transforms/PassBuilder.h>
#include <llvm-c/Types.h>

#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static pthread_once_t g_x86_once = PTHREAD_ONCE_INIT;
static LLVMTargetRef g_x86_target = NULL;
static char g_x86_init_err[256];

static const char *kTriple = "x86_64-unknown-linux-gnu";
static const char *kCpu = "x86-64-v3";
static const char *kFeatures = "+avx,+avx2,+fma,+bmi,+bmi2,+f16c,+lzcnt,+popcnt";

static void do_init_x86(void) {
    LLVMInitializeX86TargetInfo();
    LLVMInitializeX86Target();
    LLVMInitializeX86TargetMC();
    LLVMInitializeX86AsmPrinter();
    char *msg = NULL;
    if (LLVMGetTargetFromTriple(kTriple, &g_x86_target, &msg) != 0) {
        if (msg) {
            snprintf(g_x86_init_err, sizeof(g_x86_init_err), "%s", msg);
            LLVMDisposeMessage(msg);
        }
        g_x86_target = NULL;
    }
}

static size_t copy_err(const char *msg, uint8_t *buf, size_t cap) {
    if (!msg || !buf || cap == 0) return 0;
    size_t n = strlen(msg);
    if (n > cap) n = cap;
    memcpy(buf, msg, n);
    return n;
}

static char *dup_cstr(const uint8_t *s, size_t len, char stack[256]) {
    if (len < 256) {
        if (len > 0) memcpy(stack, s, len);
        stack[len] = '\0';
        return stack;
    }
    char *p = (char *)malloc(len + 1);
    if (len > 0) memcpy(p, s, len);
    p[len] = '\0';
    return p;
}

static void free_cstr(char *p, char stack[256]) {
    if (p != stack) free(p);
}

int32_t zllvm_init_x86(void) {
    pthread_once(&g_x86_once, do_init_x86);
    return g_x86_target != NULL ? 0 : 1;
}

// Per-worker context, module, builder, and target machine.
uint64_t zllvm_context_create(void) {
    return (uint64_t)(uintptr_t)LLVMContextCreate();
}

void zllvm_context_dispose(uint64_t ctx) {
    LLVMContextDispose((LLVMContextRef)(uintptr_t)ctx);
}

uint64_t zllvm_module_create(uint64_t ctx, const uint8_t *name, size_t len) {
    char stack[256];
    char *c = dup_cstr(name, len, stack);
    LLVMModuleRef m = LLVMModuleCreateWithNameInContext(c, (LLVMContextRef)(uintptr_t)ctx);
    free_cstr(c, stack);
    return (uint64_t)(uintptr_t)m;
}

void zllvm_module_dispose(uint64_t mod) {
    LLVMDisposeModule((LLVMModuleRef)(uintptr_t)mod);
}

uint64_t zllvm_builder_create(uint64_t ctx) {
    return (uint64_t)(uintptr_t)LLVMCreateBuilderInContext((LLVMContextRef)(uintptr_t)ctx);
}

void zllvm_builder_dispose(uint64_t b) {
    LLVMDisposeBuilder((LLVMBuilderRef)(uintptr_t)b);
}

uint64_t zllvm_tm_create_x86(int32_t opt_level, const uint8_t *cpu, size_t cpu_len) {
    if (zllvm_init_x86() != 0) return 0;
    LLVMCodeGenOptLevel lvl = LLVMCodeGenLevelLess;
    if (opt_level <= 0) lvl = LLVMCodeGenLevelNone;
    else if (opt_level == 2) lvl = LLVMCodeGenLevelDefault;
    else if (opt_level >= 3) lvl = LLVMCodeGenLevelAggressive;

    char stack[256];
    char *cpu_c = dup_cstr(cpu, cpu_len, stack);
    char *host_cpu = NULL;
    char *host_feats = NULL;
    const char *use_cpu = cpu_c;
    const char *use_feats = "";

    if (cpu_len == 0 || strcmp(cpu_c, "native") == 0) {
        host_cpu = LLVMGetHostCPUName();
        host_feats = LLVMGetHostCPUFeatures();
        use_cpu = (host_cpu && host_cpu[0]) ? host_cpu : kCpu;
        use_feats = host_feats ? host_feats : kFeatures;
    } else if (strcmp(cpu_c, "x86-64-v3") == 0) {
        use_cpu = kCpu;
        use_feats = kFeatures;
    }

    LLVMTargetMachineOptionsRef opts = LLVMCreateTargetMachineOptions();
    LLVMTargetMachineOptionsSetCPU(opts, use_cpu);
    LLVMTargetMachineOptionsSetFeatures(opts, use_feats);
    LLVMTargetMachineOptionsSetCodeGenOptLevel(opts, lvl);
    LLVMTargetMachineOptionsSetRelocMode(opts, LLVMRelocPIC);
    LLVMTargetMachineOptionsSetCodeModel(opts, LLVMCodeModelDefault);
    LLVMTargetMachineRef tm = LLVMCreateTargetMachineWithOptions(g_x86_target, kTriple, opts);
    LLVMDisposeTargetMachineOptions(opts);
    if (host_cpu) LLVMDisposeMessage(host_cpu);
    if (host_feats) LLVMDisposeMessage(host_feats);
    free_cstr(cpu_c, stack);
    return (uint64_t)(uintptr_t)tm;
}

uint64_t zllvm_tm_create_x86_v3(int32_t opt_level) {
    return zllvm_tm_create_x86(opt_level, (const uint8_t *)kCpu, strlen(kCpu));
}

size_t zllvm_host_cpu_name(uint8_t *out, size_t cap) {
    char *host_cpu = LLVMGetHostCPUName();
    if (!host_cpu) return 0;
    size_t n = copy_err(host_cpu, out, cap);
    LLVMDisposeMessage(host_cpu);
    return n;
}

void zllvm_tm_dispose(uint64_t tm) {
    LLVMDisposeTargetMachine((LLVMTargetMachineRef)(uintptr_t)tm);
}

void zllvm_module_setup_tm(uint64_t mod, uint64_t tm) {
    LLVMModuleRef m = (LLVMModuleRef)(uintptr_t)mod;
    LLVMSetTarget(m, kTriple);
    LLVMTargetDataRef td = LLVMCreateTargetDataLayout((LLVMTargetMachineRef)(uintptr_t)tm);
    LLVMSetModuleDataLayout(m, td);
    LLVMDisposeTargetData(td);
}

// Types.
uint64_t zllvm_ty_int(uint64_t ctx, uint32_t bits) {
    return (uint64_t)(uintptr_t)LLVMIntTypeInContext((LLVMContextRef)(uintptr_t)ctx, bits);
}
uint64_t zllvm_ty_f32(uint64_t ctx) {
    return (uint64_t)(uintptr_t)LLVMFloatTypeInContext((LLVMContextRef)(uintptr_t)ctx);
}
uint64_t zllvm_ty_f64(uint64_t ctx) {
    return (uint64_t)(uintptr_t)LLVMDoubleTypeInContext((LLVMContextRef)(uintptr_t)ctx);
}
uint64_t zllvm_ty_void(uint64_t ctx) {
    return (uint64_t)(uintptr_t)LLVMVoidTypeInContext((LLVMContextRef)(uintptr_t)ctx);
}
uint64_t zllvm_ty_ptr(uint64_t ctx) {
    return (uint64_t)(uintptr_t)LLVMPointerTypeInContext((LLVMContextRef)(uintptr_t)ctx, 0);
}
uint64_t zllvm_ty_vec(uint64_t elem, uint32_t count) {
    return (uint64_t)(uintptr_t)LLVMVectorType((LLVMTypeRef)(uintptr_t)elem, count);
}
uint64_t zllvm_ty_array(uint64_t elem, uint64_t count) {
    return (uint64_t)(uintptr_t)LLVMArrayType2((LLVMTypeRef)(uintptr_t)elem, count);
}
uint64_t zllvm_ty_fn(uint64_t ret, const uint64_t *params, size_t n_params) {
    LLVMTypeRef buf[16];
    LLVMTypeRef *p = buf;
    if (n_params > 16) p = (LLVMTypeRef *)malloc(n_params * sizeof(LLVMTypeRef));
    for (size_t i = 0; i < n_params; i++) p[i] = (LLVMTypeRef)(uintptr_t)params[i];
    LLVMTypeRef ft = LLVMFunctionType((LLVMTypeRef)(uintptr_t)ret, p, (unsigned)n_params, 0);
    if (p != buf) free(p);
    return (uint64_t)(uintptr_t)ft;
}
uint64_t zllvm_type_of(uint64_t val) {
    return (uint64_t)(uintptr_t)LLVMTypeOf((LLVMValueRef)(uintptr_t)val);
}
uint32_t zllvm_int_width(uint64_t ty) {
    return (uint32_t)LLVMGetIntTypeWidth((LLVMTypeRef)(uintptr_t)ty);
}
int32_t zllvm_is_vector(uint64_t ty) {
    return LLVMGetTypeKind((LLVMTypeRef)(uintptr_t)ty) == LLVMVectorTypeKind ? 1 : 0;
}
uint32_t zllvm_vec_len(uint64_t ty) {
    return (uint32_t)LLVMGetVectorSize((LLVMTypeRef)(uintptr_t)ty);
}
uint64_t zllvm_elem_type(uint64_t ty) {
    return (uint64_t)(uintptr_t)LLVMGetElementType((LLVMTypeRef)(uintptr_t)ty);
}

// Constants.
uint64_t zllvm_const_int(uint64_t ty, uint64_t val, int32_t sext) {
    return (uint64_t)(uintptr_t)LLVMConstInt((LLVMTypeRef)(uintptr_t)ty, (unsigned long long)val, sext ? 1 : 0);
}
uint64_t zllvm_const_real(uint64_t ty, double val) {
    return (uint64_t)(uintptr_t)LLVMConstReal((LLVMTypeRef)(uintptr_t)ty, val);
}
uint64_t zllvm_const_null(uint64_t ty) {
    return (uint64_t)(uintptr_t)LLVMConstNull((LLVMTypeRef)(uintptr_t)ty);
}
uint64_t zllvm_undef(uint64_t ty) {
    return (uint64_t)(uintptr_t)LLVMGetUndef((LLVMTypeRef)(uintptr_t)ty);
}
uint64_t zllvm_poison(uint64_t ty) {
    return (uint64_t)(uintptr_t)LLVMGetPoison((LLVMTypeRef)(uintptr_t)ty);
}
uint64_t zllvm_const_vec_u8(uint64_t ctx, const uint8_t *bytes, size_t len) {
    LLVMTypeRef i8 = LLVMIntTypeInContext((LLVMContextRef)(uintptr_t)ctx, 8);
    LLVMValueRef elts[32];
    LLVMValueRef *p = elts;
    if (len > 32) p = (LLVMValueRef *)malloc(len * sizeof(LLVMValueRef));
    for (size_t i = 0; i < len; i++) p[i] = LLVMConstInt(i8, bytes[i], 0);
    LLVMValueRef v = LLVMConstVector(p, (unsigned)len);
    if (p != elts) free(p);
    return (uint64_t)(uintptr_t)v;
}
uint64_t zllvm_const_vec_i32(uint64_t ctx, const int32_t *vals, size_t len) {
    LLVMTypeRef i32 = LLVMIntTypeInContext((LLVMContextRef)(uintptr_t)ctx, 32);
    LLVMValueRef elts[32];
    LLVMValueRef *p = elts;
    if (len > 32) p = (LLVMValueRef *)malloc(len * sizeof(LLVMValueRef));
    for (size_t i = 0; i < len; i++) {
        p[i] = vals[i] < 0 ? LLVMGetUndef(i32) : LLVMConstInt(i32, (unsigned long long)(uint32_t)vals[i], 0);
    }
    LLVMValueRef v = LLVMConstVector(p, (unsigned)len);
    if (p != elts) free(p);
    return (uint64_t)(uintptr_t)v;
}
uint64_t zllvm_const_splat(uint64_t scalar, uint32_t count) {
    LLVMValueRef elts[32];
    LLVMValueRef *p = elts;
    if (count > 32) p = (LLVMValueRef *)malloc(count * sizeof(LLVMValueRef));
    LLVMValueRef s = (LLVMValueRef)(uintptr_t)scalar;
    for (uint32_t i = 0; i < count; i++) p[i] = s;
    LLVMValueRef v = LLVMConstVector(p, count);
    if (p != elts) free(p);
    return (uint64_t)(uintptr_t)v;
}

// Functions, globals, visibility, sections, attributes.
uint64_t zllvm_add_function(uint64_t mod, const uint8_t *name, size_t len, uint64_t fn_ty) {
    char stack[256];
    char *c = dup_cstr(name, len, stack);
    LLVMValueRef f = LLVMAddFunction((LLVMModuleRef)(uintptr_t)mod, c, (LLVMTypeRef)(uintptr_t)fn_ty);
    free_cstr(c, stack);
    return (uint64_t)(uintptr_t)f;
}
uint64_t zllvm_add_global(uint64_t mod, const uint8_t *name, size_t len, uint64_t ty) {
    char stack[256];
    char *c = dup_cstr(name, len, stack);
    LLVMValueRef g = LLVMAddGlobal((LLVMModuleRef)(uintptr_t)mod, (LLVMTypeRef)(uintptr_t)ty, c);
    free_cstr(c, stack);
    return (uint64_t)(uintptr_t)g;
}
void zllvm_set_linkage_internal(uint64_t val) {
    LLVMSetLinkage((LLVMValueRef)(uintptr_t)val, LLVMInternalLinkage);
}
void zllvm_set_linkage_external(uint64_t val) {
    LLVMSetLinkage((LLVMValueRef)(uintptr_t)val, LLVMExternalLinkage);
}
void zllvm_set_visibility_hidden(uint64_t val) {
    LLVMSetVisibility((LLVMValueRef)(uintptr_t)val, LLVMHiddenVisibility);
}
void zllvm_set_section(uint64_t val, const uint8_t *sec, size_t len) {
    char stack[256];
    char *c = dup_cstr(sec, len, stack);
    LLVMSetSection((LLVMValueRef)(uintptr_t)val, c);
    free_cstr(c, stack);
}
void zllvm_set_cpu_param_attrs(uint64_t ctx, uint64_t fn) {
    LLVMContextRef c = (LLVMContextRef)(uintptr_t)ctx;
    LLVMValueRef f = (LLVMValueRef)(uintptr_t)fn;
    unsigned noalias_k = LLVMGetEnumAttributeKindForName("noalias", 7);
    unsigned align_k = LLVMGetEnumAttributeKindForName("align", 5);
    unsigned deref_k = LLVMGetEnumAttributeKindForName("dereferenceable", 15);
    if (noalias_k) LLVMAddAttributeAtIndex(f, 1, LLVMCreateEnumAttribute(c, noalias_k, 0));
    if (align_k) LLVMAddAttributeAtIndex(f, 1, LLVMCreateEnumAttribute(c, align_k, 16));
    if (deref_k) LLVMAddAttributeAtIndex(f, 1, LLVMCreateEnumAttribute(c, deref_k, 1024));
}
void zllvm_set_fn_nounwind(uint64_t ctx, uint64_t fn) {
    LLVMContextRef c = (LLVMContextRef)(uintptr_t)ctx;
    LLVMValueRef f = (LLVMValueRef)(uintptr_t)fn;
    unsigned nw = LLVMGetEnumAttributeKindForName("nounwind", 8);
    if (nw) LLVMAddAttributeAtIndex(f, LLVMAttributeFunctionIndex, LLVMCreateEnumAttribute(c, nw, 0));
}
uint64_t zllvm_get_param(uint64_t fn, uint32_t idx) {
    return (uint64_t)(uintptr_t)LLVMGetParam((LLVMValueRef)(uintptr_t)fn, idx);
}

// Alias scopes separating Cpu* from guest RAM.
typedef struct AliasScopes {
    uint64_t md_scope_kind;
    uint64_t md_noalias_kind;
    uint64_t md_prof_kind;
    uint64_t cpu_list;
    uint64_t ram_list;
    uint64_t cold_true_prof;
    uint64_t cold_false_prof;
} AliasScopes;

void zllvm_init_metadata(uint64_t ctx, uint64_t *out7) {
    LLVMContextRef c = (LLVMContextRef)(uintptr_t)ctx;
    LLVMMetadataRef dom_name = LLVMMDStringInContext2(c, "guest_domain", 12);
    LLVMMetadataRef dom = LLVMMDNodeInContext2(c, &dom_name, 1);

    LLVMMetadataRef cpu_s = LLVMMDStringInContext2(c, "cpu", 3);
    LLVMMetadataRef cpu_args[2] = { cpu_s, dom };
    LLVMMetadataRef cpu_scope = LLVMMDNodeInContext2(c, cpu_args, 2);
    LLVMMetadataRef cpu_list = LLVMMDNodeInContext2(c, &cpu_scope, 1);

    LLVMMetadataRef ram_s = LLVMMDStringInContext2(c, "ram", 3);
    LLVMMetadataRef ram_args[2] = { ram_s, dom };
    LLVMMetadataRef ram_scope = LLVMMDNodeInContext2(c, ram_args, 2);
    LLVMMetadataRef ram_list = LLVMMDNodeInContext2(c, &ram_scope, 1);

    LLVMTypeRef i32 = LLVMIntTypeInContext(c, 32);
    LLVMMetadataRef bw_str = LLVMMDStringInContext2(c, "branch_weights", 14);
    LLVMMetadataRef ct_args[3] = {
        bw_str,
        LLVMValueAsMetadata(LLVMConstInt(i32, 1, 0)),
        LLVMValueAsMetadata(LLVMConstInt(i32, 2000, 0))
    };
    LLVMMetadataRef cf_args[3] = {
        bw_str,
        LLVMValueAsMetadata(LLVMConstInt(i32, 2000, 0)),
        LLVMValueAsMetadata(LLVMConstInt(i32, 1, 0))
    };
    LLVMMetadataRef cold_true = LLVMMDNodeInContext2(c, ct_args, 3);
    LLVMMetadataRef cold_false = LLVMMDNodeInContext2(c, cf_args, 3);

    out7[0] = (uint64_t)LLVMGetMDKindIDInContext(c, "alias.scope", 11);
    out7[1] = (uint64_t)LLVMGetMDKindIDInContext(c, "noalias", 7);
    out7[2] = (uint64_t)LLVMGetMDKindIDInContext(c, "prof", 4);
    out7[3] = (uint64_t)(uintptr_t)cpu_list;
    out7[4] = (uint64_t)(uintptr_t)ram_list;
    out7[5] = (uint64_t)(uintptr_t)cold_true;
    out7[6] = (uint64_t)(uintptr_t)cold_false;
}

void zllvm_tag_alias(uint64_t ctx, uint64_t inst, uint32_t scope_kind, uint32_t noalias_kind, uint64_t scope_list, uint64_t noalias_list) {
    LLVMContextRef c = (LLVMContextRef)(uintptr_t)ctx;
    LLVMValueRef i = (LLVMValueRef)(uintptr_t)inst;
    LLVMSetMetadata(i, scope_kind, LLVMMetadataAsValue(c, (LLVMMetadataRef)(uintptr_t)scope_list));
    LLVMSetMetadata(i, noalias_kind, LLVMMetadataAsValue(c, (LLVMMetadataRef)(uintptr_t)noalias_list));
}

void zllvm_tag_prof(uint64_t ctx, uint64_t br_inst, uint32_t prof_kind, uint64_t prof_md) {
    LLVMContextRef c = (LLVMContextRef)(uintptr_t)ctx;
    LLVMSetMetadata((LLVMValueRef)(uintptr_t)br_inst, prof_kind, LLVMMetadataAsValue(c, (LLVMMetadataRef)(uintptr_t)prof_md));
}

// Blocks & Builder positioning.
uint64_t zllvm_append_bb(uint64_t ctx, uint64_t fn, const uint8_t *name, size_t len) {
    char stack[256];
    char *c = dup_cstr(name, len, stack);
    LLVMBasicBlockRef bb = LLVMAppendBasicBlockInContext((LLVMContextRef)(uintptr_t)ctx, (LLVMValueRef)(uintptr_t)fn, c);
    free_cstr(c, stack);
    return (uint64_t)(uintptr_t)bb;
}
void zllvm_position_at_end(uint64_t b, uint64_t bb) {
    LLVMPositionBuilderAtEnd((LLVMBuilderRef)(uintptr_t)b, (LLVMBasicBlockRef)(uintptr_t)bb);
}
void zllvm_position_before_first(uint64_t b, uint64_t bb) {
    LLVMBuilderRef br = (LLVMBuilderRef)(uintptr_t)b;
    LLVMBasicBlockRef blk = (LLVMBasicBlockRef)(uintptr_t)bb;
    LLVMValueRef first = LLVMGetFirstInstruction(blk);
    if (first) LLVMPositionBuilderBefore(br, first);
    else LLVMPositionBuilderAtEnd(br, blk);
}
uint64_t zllvm_get_insert_bb(uint64_t b) {
    return (uint64_t)(uintptr_t)LLVMGetInsertBlock((LLVMBuilderRef)(uintptr_t)b);
}
int32_t zllvm_bb_has_terminator(uint64_t bb) {
    return LLVMGetBasicBlockTerminator((LLVMBasicBlockRef)(uintptr_t)bb) != NULL ? 1 : 0;
}

// Memory & GEPs.
uint64_t zllvm_build_alloca(uint64_t b, uint64_t ty, uint32_t align) {
    LLVMValueRef a = LLVMBuildAlloca((LLVMBuilderRef)(uintptr_t)b, (LLVMTypeRef)(uintptr_t)ty, "");
    if (align > 0) LLVMSetAlignment(a, align);
    return (uint64_t)(uintptr_t)a;
}
uint64_t zllvm_build_load(uint64_t b, uint64_t ty, uint64_t ptr, uint32_t align, int32_t ordering) {
    LLVMValueRef l = LLVMBuildLoad2((LLVMBuilderRef)(uintptr_t)b, (LLVMTypeRef)(uintptr_t)ty, (LLVMValueRef)(uintptr_t)ptr, "");
    if (align > 0) LLVMSetAlignment(l, align);
    if (ordering > 0) LLVMSetOrdering(l, (LLVMAtomicOrdering)ordering);
    return (uint64_t)(uintptr_t)l;
}
uint64_t zllvm_build_store(uint64_t b, uint64_t val, uint64_t ptr, uint32_t align, int32_t ordering) {
    LLVMValueRef s = LLVMBuildStore((LLVMBuilderRef)(uintptr_t)b, (LLVMValueRef)(uintptr_t)val, (LLVMValueRef)(uintptr_t)ptr);
    if (align > 0) LLVMSetAlignment(s, align);
    if (ordering > 0) LLVMSetOrdering(s, (LLVMAtomicOrdering)ordering);
    return (uint64_t)(uintptr_t)s;
}
uint64_t zllvm_build_gep_i8(uint64_t b, uint64_t i8_ty, uint64_t ptr, uint64_t idx, int32_t inbounds) {
    LLVMValueRef i = (LLVMValueRef)(uintptr_t)idx;
    if (inbounds) {
        return (uint64_t)(uintptr_t)LLVMBuildInBoundsGEP2((LLVMBuilderRef)(uintptr_t)b, (LLVMTypeRef)(uintptr_t)i8_ty, (LLVMValueRef)(uintptr_t)ptr, &i, 1, "");
    }
    return (uint64_t)(uintptr_t)LLVMBuildGEP2((LLVMBuilderRef)(uintptr_t)b, (LLVMTypeRef)(uintptr_t)i8_ty, (LLVMValueRef)(uintptr_t)ptr, &i, 1, "");
}

// Integer / Float ALU.
uint64_t zllvm_add(uint64_t b, uint64_t a, uint64_t c) { return (uint64_t)(uintptr_t)LLVMBuildAdd((LLVMBuilderRef)(uintptr_t)b, (LLVMValueRef)(uintptr_t)a, (LLVMValueRef)(uintptr_t)c, ""); }
uint64_t zllvm_sub(uint64_t b, uint64_t a, uint64_t c) { return (uint64_t)(uintptr_t)LLVMBuildSub((LLVMBuilderRef)(uintptr_t)b, (LLVMValueRef)(uintptr_t)a, (LLVMValueRef)(uintptr_t)c, ""); }
uint64_t zllvm_mul(uint64_t b, uint64_t a, uint64_t c) { return (uint64_t)(uintptr_t)LLVMBuildMul((LLVMBuilderRef)(uintptr_t)b, (LLVMValueRef)(uintptr_t)a, (LLVMValueRef)(uintptr_t)c, ""); }
uint64_t zllvm_udiv(uint64_t b, uint64_t a, uint64_t c) { return (uint64_t)(uintptr_t)LLVMBuildUDiv((LLVMBuilderRef)(uintptr_t)b, (LLVMValueRef)(uintptr_t)a, (LLVMValueRef)(uintptr_t)c, ""); }
uint64_t zllvm_sdiv(uint64_t b, uint64_t a, uint64_t c) { return (uint64_t)(uintptr_t)LLVMBuildSDiv((LLVMBuilderRef)(uintptr_t)b, (LLVMValueRef)(uintptr_t)a, (LLVMValueRef)(uintptr_t)c, ""); }
uint64_t zllvm_and(uint64_t b, uint64_t a, uint64_t c) { return (uint64_t)(uintptr_t)LLVMBuildAnd((LLVMBuilderRef)(uintptr_t)b, (LLVMValueRef)(uintptr_t)a, (LLVMValueRef)(uintptr_t)c, ""); }
uint64_t zllvm_or(uint64_t b, uint64_t a, uint64_t c) { return (uint64_t)(uintptr_t)LLVMBuildOr((LLVMBuilderRef)(uintptr_t)b, (LLVMValueRef)(uintptr_t)a, (LLVMValueRef)(uintptr_t)c, ""); }
uint64_t zllvm_xor(uint64_t b, uint64_t a, uint64_t c) { return (uint64_t)(uintptr_t)LLVMBuildXor((LLVMBuilderRef)(uintptr_t)b, (LLVMValueRef)(uintptr_t)a, (LLVMValueRef)(uintptr_t)c, ""); }
uint64_t zllvm_shl(uint64_t b, uint64_t a, uint64_t c) { return (uint64_t)(uintptr_t)LLVMBuildShl((LLVMBuilderRef)(uintptr_t)b, (LLVMValueRef)(uintptr_t)a, (LLVMValueRef)(uintptr_t)c, ""); }
uint64_t zllvm_lshr(uint64_t b, uint64_t a, uint64_t c) { return (uint64_t)(uintptr_t)LLVMBuildLShr((LLVMBuilderRef)(uintptr_t)b, (LLVMValueRef)(uintptr_t)a, (LLVMValueRef)(uintptr_t)c, ""); }
uint64_t zllvm_ashr(uint64_t b, uint64_t a, uint64_t c) { return (uint64_t)(uintptr_t)LLVMBuildAShr((LLVMBuilderRef)(uintptr_t)b, (LLVMValueRef)(uintptr_t)a, (LLVMValueRef)(uintptr_t)c, ""); }
uint64_t zllvm_neg(uint64_t b, uint64_t a) { return (uint64_t)(uintptr_t)LLVMBuildNeg((LLVMBuilderRef)(uintptr_t)b, (LLVMValueRef)(uintptr_t)a, ""); }
uint64_t zllvm_not(uint64_t b, uint64_t a) { return (uint64_t)(uintptr_t)LLVMBuildNot((LLVMBuilderRef)(uintptr_t)b, (LLVMValueRef)(uintptr_t)a, ""); }

uint64_t zllvm_fadd(uint64_t b, uint64_t a, uint64_t c) { return (uint64_t)(uintptr_t)LLVMBuildFAdd((LLVMBuilderRef)(uintptr_t)b, (LLVMValueRef)(uintptr_t)a, (LLVMValueRef)(uintptr_t)c, ""); }
uint64_t zllvm_fsub(uint64_t b, uint64_t a, uint64_t c) { return (uint64_t)(uintptr_t)LLVMBuildFSub((LLVMBuilderRef)(uintptr_t)b, (LLVMValueRef)(uintptr_t)a, (LLVMValueRef)(uintptr_t)c, ""); }
uint64_t zllvm_fmul(uint64_t b, uint64_t a, uint64_t c) { return (uint64_t)(uintptr_t)LLVMBuildFMul((LLVMBuilderRef)(uintptr_t)b, (LLVMValueRef)(uintptr_t)a, (LLVMValueRef)(uintptr_t)c, ""); }
uint64_t zllvm_fdiv(uint64_t b, uint64_t a, uint64_t c) { return (uint64_t)(uintptr_t)LLVMBuildFDiv((LLVMBuilderRef)(uintptr_t)b, (LLVMValueRef)(uintptr_t)a, (LLVMValueRef)(uintptr_t)c, ""); }
uint64_t zllvm_fneg(uint64_t b, uint64_t a) { return (uint64_t)(uintptr_t)LLVMBuildFNeg((LLVMBuilderRef)(uintptr_t)b, (LLVMValueRef)(uintptr_t)a, ""); }

// Compare, select, casts.
uint64_t zllvm_icmp(uint64_t b, int32_t pred, uint64_t a, uint64_t c) {
    return (uint64_t)(uintptr_t)LLVMBuildICmp((LLVMBuilderRef)(uintptr_t)b, (LLVMIntPredicate)pred, (LLVMValueRef)(uintptr_t)a, (LLVMValueRef)(uintptr_t)c, "");
}
uint64_t zllvm_fcmp(uint64_t b, int32_t pred, uint64_t a, uint64_t c) {
    return (uint64_t)(uintptr_t)LLVMBuildFCmp((LLVMBuilderRef)(uintptr_t)b, (LLVMRealPredicate)pred, (LLVMValueRef)(uintptr_t)a, (LLVMValueRef)(uintptr_t)c, "");
}
uint64_t zllvm_select(uint64_t b, uint64_t cond, uint64_t t, uint64_t f) {
    return (uint64_t)(uintptr_t)LLVMBuildSelect((LLVMBuilderRef)(uintptr_t)b, (LLVMValueRef)(uintptr_t)cond, (LLVMValueRef)(uintptr_t)t, (LLVMValueRef)(uintptr_t)f, "");
}
uint64_t zllvm_trunc(uint64_t b, uint64_t v, uint64_t ty) { return (uint64_t)(uintptr_t)LLVMBuildTrunc((LLVMBuilderRef)(uintptr_t)b, (LLVMValueRef)(uintptr_t)v, (LLVMTypeRef)(uintptr_t)ty, ""); }
uint64_t zllvm_zext(uint64_t b, uint64_t v, uint64_t ty) { return (uint64_t)(uintptr_t)LLVMBuildZExt((LLVMBuilderRef)(uintptr_t)b, (LLVMValueRef)(uintptr_t)v, (LLVMTypeRef)(uintptr_t)ty, ""); }
uint64_t zllvm_sext(uint64_t b, uint64_t v, uint64_t ty) { return (uint64_t)(uintptr_t)LLVMBuildSExt((LLVMBuilderRef)(uintptr_t)b, (LLVMValueRef)(uintptr_t)v, (LLVMTypeRef)(uintptr_t)ty, ""); }
uint64_t zllvm_bitcast(uint64_t b, uint64_t v, uint64_t ty) { return (uint64_t)(uintptr_t)LLVMBuildBitCast((LLVMBuilderRef)(uintptr_t)b, (LLVMValueRef)(uintptr_t)v, (LLVMTypeRef)(uintptr_t)ty, ""); }
uint64_t zllvm_inttoptr(uint64_t b, uint64_t v, uint64_t ty) { return (uint64_t)(uintptr_t)LLVMBuildIntToPtr((LLVMBuilderRef)(uintptr_t)b, (LLVMValueRef)(uintptr_t)v, (LLVMTypeRef)(uintptr_t)ty, ""); }
uint64_t zllvm_ptrtoint(uint64_t b, uint64_t v, uint64_t ty) { return (uint64_t)(uintptr_t)LLVMBuildPtrToInt((LLVMBuilderRef)(uintptr_t)b, (LLVMValueRef)(uintptr_t)v, (LLVMTypeRef)(uintptr_t)ty, ""); }
uint64_t zllvm_sitofp(uint64_t b, uint64_t v, uint64_t ty) { return (uint64_t)(uintptr_t)LLVMBuildSIToFP((LLVMBuilderRef)(uintptr_t)b, (LLVMValueRef)(uintptr_t)v, (LLVMTypeRef)(uintptr_t)ty, ""); }
uint64_t zllvm_uitofp(uint64_t b, uint64_t v, uint64_t ty) { return (uint64_t)(uintptr_t)LLVMBuildUIToFP((LLVMBuilderRef)(uintptr_t)b, (LLVMValueRef)(uintptr_t)v, (LLVMTypeRef)(uintptr_t)ty, ""); }
uint64_t zllvm_fptosi(uint64_t b, uint64_t v, uint64_t ty) { return (uint64_t)(uintptr_t)LLVMBuildFPToSI((LLVMBuilderRef)(uintptr_t)b, (LLVMValueRef)(uintptr_t)v, (LLVMTypeRef)(uintptr_t)ty, ""); }
uint64_t zllvm_fptoui(uint64_t b, uint64_t v, uint64_t ty) { return (uint64_t)(uintptr_t)LLVMBuildFPToUI((LLVMBuilderRef)(uintptr_t)b, (LLVMValueRef)(uintptr_t)v, (LLVMTypeRef)(uintptr_t)ty, ""); }

// Vectors.
uint64_t zllvm_extract_elem(uint64_t b, uint64_t v, uint64_t idx) {
    return (uint64_t)(uintptr_t)LLVMBuildExtractElement((LLVMBuilderRef)(uintptr_t)b, (LLVMValueRef)(uintptr_t)v, (LLVMValueRef)(uintptr_t)idx, "");
}
uint64_t zllvm_insert_elem(uint64_t b, uint64_t v, uint64_t elt, uint64_t idx) {
    return (uint64_t)(uintptr_t)LLVMBuildInsertElement((LLVMBuilderRef)(uintptr_t)b, (LLVMValueRef)(uintptr_t)v, (LLVMValueRef)(uintptr_t)elt, (LLVMValueRef)(uintptr_t)idx, "");
}
uint64_t zllvm_shuffle_vec(uint64_t b, uint64_t v1, uint64_t v2, uint64_t mask_vec) {
    return (uint64_t)(uintptr_t)LLVMBuildShuffleVector((LLVMBuilderRef)(uintptr_t)b, (LLVMValueRef)(uintptr_t)v1, (LLVMValueRef)(uintptr_t)v2, (LLVMValueRef)(uintptr_t)mask_vec, "");
}
uint64_t zllvm_splat(uint64_t ctx, uint64_t b, uint64_t scalar, uint32_t count) {
    LLVMContextRef c = (LLVMContextRef)(uintptr_t)ctx;
    LLVMBuilderRef br = (LLVMBuilderRef)(uintptr_t)b;
    LLVMValueRef s = (LLVMValueRef)(uintptr_t)scalar;
    LLVMTypeRef vec_ty = LLVMVectorType(LLVMTypeOf(s), count);
    LLVMTypeRef i32 = LLVMIntTypeInContext(c, 32);
    LLVMValueRef ins = LLVMBuildInsertElement(br, LLVMGetUndef(vec_ty), s, LLVMConstInt(i32, 0, 0), "");
    LLVMValueRef zeros[32];
    LLVMValueRef *p = zeros;
    if (count > 32) p = (LLVMValueRef *)malloc(count * sizeof(LLVMValueRef));
    LLVMValueRef z = LLVMConstInt(i32, 0, 0);
    for (uint32_t i = 0; i < count; i++) p[i] = z;
    LLVMValueRef mask = LLVMConstVector(p, count);
    if (p != zeros) free(p);
    return (uint64_t)(uintptr_t)LLVMBuildShuffleVector(br, ins, LLVMGetUndef(vec_ty), mask, "");
}

// Control flow, PHIs, calls, atomics.
uint64_t zllvm_phi(uint64_t b, uint64_t ty) {
    return (uint64_t)(uintptr_t)LLVMBuildPhi((LLVMBuilderRef)(uintptr_t)b, (LLVMTypeRef)(uintptr_t)ty, "");
}
void zllvm_phi_add_incoming(uint64_t phi, uint64_t val, uint64_t bb) {
    LLVMValueRef v = (LLVMValueRef)(uintptr_t)val;
    LLVMBasicBlockRef blk = (LLVMBasicBlockRef)(uintptr_t)bb;
    LLVMAddIncoming((LLVMValueRef)(uintptr_t)phi, &v, &blk, 1);
}
uint64_t zllvm_br(uint64_t b, uint64_t bb) {
    return (uint64_t)(uintptr_t)LLVMBuildBr((LLVMBuilderRef)(uintptr_t)b, (LLVMBasicBlockRef)(uintptr_t)bb);
}
uint64_t zllvm_cond_br(uint64_t b, uint64_t cond, uint64_t t_bb, uint64_t f_bb) {
    return (uint64_t)(uintptr_t)LLVMBuildCondBr((LLVMBuilderRef)(uintptr_t)b, (LLVMValueRef)(uintptr_t)cond, (LLVMBasicBlockRef)(uintptr_t)t_bb, (LLVMBasicBlockRef)(uintptr_t)f_bb);
}
uint64_t zllvm_switch(uint64_t b, uint64_t v, uint64_t def_bb, uint32_t num_cases) {
    return (uint64_t)(uintptr_t)LLVMBuildSwitch((LLVMBuilderRef)(uintptr_t)b, (LLVMValueRef)(uintptr_t)v, (LLVMBasicBlockRef)(uintptr_t)def_bb, num_cases);
}
void zllvm_switch_add_case(uint64_t sw, uint64_t on_val, uint64_t dest_bb) {
    LLVMAddCase((LLVMValueRef)(uintptr_t)sw, (LLVMValueRef)(uintptr_t)on_val, (LLVMBasicBlockRef)(uintptr_t)dest_bb);
}
uint64_t zllvm_ret(uint64_t b, uint64_t v) {
    return (uint64_t)(uintptr_t)LLVMBuildRet((LLVMBuilderRef)(uintptr_t)b, (LLVMValueRef)(uintptr_t)v);
}
uint64_t zllvm_ret_void(uint64_t b) {
    return (uint64_t)(uintptr_t)LLVMBuildRetVoid((LLVMBuilderRef)(uintptr_t)b);
}
uint64_t zllvm_unreachable(uint64_t b) {
    return (uint64_t)(uintptr_t)LLVMBuildUnreachable((LLVMBuilderRef)(uintptr_t)b);
}
uint64_t zllvm_call(uint64_t b, uint64_t fn_ty, uint64_t fn_val, const uint64_t *args, size_t n_args) {
    LLVMValueRef buf[16];
    LLVMValueRef *p = buf;
    if (n_args > 16) p = (LLVMValueRef *)malloc(n_args * sizeof(LLVMValueRef));
    for (size_t i = 0; i < n_args; i++) p[i] = (LLVMValueRef)(uintptr_t)args[i];
    LLVMValueRef c = LLVMBuildCall2((LLVMBuilderRef)(uintptr_t)b, (LLVMTypeRef)(uintptr_t)fn_ty, (LLVMValueRef)(uintptr_t)fn_val, p, (unsigned)n_args, "");
    if (p != buf) free(p);
    return (uint64_t)(uintptr_t)c;
}
uint64_t zllvm_atomic_rmw(uint64_t b, int32_t op, uint64_t ptr, uint64_t val, int32_t ordering) {
    return (uint64_t)(uintptr_t)LLVMBuildAtomicRMW((LLVMBuilderRef)(uintptr_t)b, (LLVMAtomicRMWBinOp)op, (LLVMValueRef)(uintptr_t)ptr, (LLVMValueRef)(uintptr_t)val, (LLVMAtomicOrdering)ordering, 0);
}
uint64_t zllvm_atomic_cmpxchg(uint64_t b, uint64_t ptr, uint64_t cmp, uint64_t new_val, int32_t succ_ord, int32_t fail_ord) {
    return (uint64_t)(uintptr_t)LLVMBuildAtomicCmpXchg((LLVMBuilderRef)(uintptr_t)b, (LLVMValueRef)(uintptr_t)ptr, (LLVMValueRef)(uintptr_t)cmp, (LLVMValueRef)(uintptr_t)new_val, (LLVMAtomicOrdering)succ_ord, (LLVMAtomicOrdering)fail_ord, 0);
}
uint64_t zllvm_extract_value(uint64_t b, uint64_t agg, uint32_t idx) {
    return (uint64_t)(uintptr_t)LLVMBuildExtractValue((LLVMBuilderRef)(uintptr_t)b, (LLVMValueRef)(uintptr_t)agg, idx, "");
}
uint64_t zllvm_fence(uint64_t b, int32_t ordering) {
    return (uint64_t)(uintptr_t)LLVMBuildFence((LLVMBuilderRef)(uintptr_t)b, (LLVMAtomicOrdering)ordering, 0, "");
}

// Intrinsics.
uint64_t zllvm_intrinsic_decl(uint64_t mod, const uint8_t *name, size_t len, const uint64_t *tys, size_t n_tys, uint64_t *out_fn_ty) {
    unsigned id = LLVMLookupIntrinsicID((const char *)name, len);
    if (id == 0) return 0;
    LLVMTypeRef buf[8];
    LLVMTypeRef *p = buf;
    if (n_tys > 8) p = (LLVMTypeRef *)malloc(n_tys * sizeof(LLVMTypeRef));
    for (size_t i = 0; i < n_tys; i++) p[i] = (LLVMTypeRef)(uintptr_t)tys[i];
    LLVMValueRef f = LLVMGetIntrinsicDeclaration((LLVMModuleRef)(uintptr_t)mod, id, p, n_tys);
    if (p != buf) free(p);
    if (out_fn_ty) {
        *out_fn_ty = (uint64_t)(uintptr_t)LLVMGlobalGetValueType(f);
    }
    return (uint64_t)(uintptr_t)f;
}

// Verification, pass pipeline, and object emission.
int32_t zllvm_verify_module(uint64_t mod, uint8_t *err_buf, size_t err_cap, size_t *out_len) {
    char *msg = NULL;
    LLVMBool bad = LLVMVerifyModule((LLVMModuleRef)(uintptr_t)mod, LLVMReturnStatusAction, &msg);
    if (bad) {
        *out_len = copy_err(msg, err_buf, err_cap);
        if (msg) LLVMDisposeMessage(msg);
        return 1;
    }
    if (msg) LLVMDisposeMessage(msg);
    *out_len = 0;
    return 0;
}

int32_t zllvm_run_passes(uint64_t mod, uint64_t tm, const uint8_t *passes, size_t len, uint8_t *err_buf, size_t err_cap, size_t *out_len) {
    char stack[256];
    char *c = dup_cstr(passes, len, stack);
    LLVMPassBuilderOptionsRef opts = LLVMCreatePassBuilderOptions();
    LLVMErrorRef err = LLVMRunPasses((LLVMModuleRef)(uintptr_t)mod, c, (LLVMTargetMachineRef)(uintptr_t)tm, opts);
    LLVMDisposePassBuilderOptions(opts);
    free_cstr(c, stack);
    if (err) {
        char *msg = LLVMGetErrorMessage(err);
        *out_len = copy_err(msg, err_buf, err_cap);
        LLVMDisposeErrorMessage(msg);
        return 1;
    }
    *out_len = 0;
    return 0;
}

int32_t zllvm_emit_obj(uint64_t mod, uint64_t tm, const uint8_t *path, size_t len, uint8_t *err_buf, size_t err_cap, size_t *out_len) {
    char stack[256];
    char *c = dup_cstr(path, len, stack);
    char *msg = NULL;
    LLVMBool bad = LLVMTargetMachineEmitToFile((LLVMTargetMachineRef)(uintptr_t)tm, (LLVMModuleRef)(uintptr_t)mod, c, LLVMObjectFile, &msg);
    free_cstr(c, stack);
    if (bad) {
        *out_len = copy_err(msg, err_buf, err_cap);
        if (msg) LLVMDisposeMessage(msg);
        return 1;
    }
    if (msg) LLVMDisposeMessage(msg);
    *out_len = 0;
    return 0;
}
