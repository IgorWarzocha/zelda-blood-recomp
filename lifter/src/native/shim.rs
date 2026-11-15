//! Frameless SysV GuestFn entry. R11 names its Cranelift core; the shared
//! continuation-island trampoline owns the unwind-described call frame.
use cranelift_codegen::binemit::Reloc;
use cranelift_module::{FuncId, Module, ModuleReloc, ModuleRelocTarget};
use cranelift_object::ObjectModule;

pub(super) fn define(
    module: &mut ObjectModule,
    entry: FuncId,
    core: FuncId,
    trampoline: FuncId,
) -> Result<(), String> {
    // xor esi,esi; lea core(%rip), %r11; jmp cg_native_entry. The private
    // ancestor chain starts empty at every public GuestFn entry.
    // No frame exists to retain
    // when the core returns an external tail target in Cpu.pc.
    let bytes = [0x31, 0xf6, 0x4c, 0x8d, 0x1d, 0, 0, 0, 0, 0xe9, 0, 0, 0, 0];
    let relocs = [
        (5, core, Reloc::X86PCRel4),
        (10, trampoline, Reloc::X86CallPCRel4),
    ]
    .map(|(offset, target, kind)| ModuleReloc {
        offset,
        kind,
        name: ModuleRelocTarget::user(0, target.as_u32()),
        addend: -4,
    });
    module
        .define_function_bytes(entry, 16, &bytes, &relocs)
        .map_err(|e| e.to_string())
}
