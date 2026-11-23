//! ABI signatures consumed by the Rust guest object and its continuation island.
use cranelift_codegen::ir::{AbiParam, FuncRef, Function, GlobalValue, Type, types::*};
use cranelift_module::{Linkage, Module};
use cranelift_object::ObjectModule;

pub(super) struct Special {
    pub longjmp: FuncRef,
    pub spin: FuncRef,
}

pub(super) struct Runtime {
    pub cpu_op: FuncRef,
    pub fp_value: FuncRef,
    pub udf: FuncRef,
    pub brk: FuncRef,
    pub ticks: FuncRef,
    pub tick_hz: FuncRef,
    pub pacga: FuncRef,
    pub fpcr_sync: FuncRef,
    pub zero_pair: FuncRef,
}

pub(super) struct Patches {
    pub switches: GlobalValue,
    pub project: Option<FuncRef>,
}

impl Patches {
    pub fn declare(
        m: &mut ObjectModule,
        f: &mut Function,
        projection: bool,
    ) -> Result<Self, String> {
        let symbols = m
            .declare_data("rt_patch_on", Linkage::Import, true, false)
            .map_err(|e| e.to_string())?;
        let switches = m.declare_data_in_func(symbols, f);
        let project = if projection {
            Some(import(
                m,
                f,
                "rt_scene_projection_phase",
                &[I64, I64, I64, I64],
                &[I64],
            )?)
        } else {
            None
        };
        Ok(Self { switches, project })
    }
}

impl Special {
    pub fn declare(m: &mut ObjectModule, f: &mut Function) -> Result<Self, String> {
        Ok(Self {
            longjmp: import(m, f, "rt_guest_longjmp", &[I64], &[])?,
            spin: import(m, f, "rt_spin_gate", &[I64, I64], &[])?,
        })
    }
}

impl Runtime {
    pub fn declare(m: &mut ObjectModule, f: &mut Function) -> Result<Self, String> {
        Ok(Self {
            cpu_op: import(m, f, "cg_guest_cpu_op", &[I64, I32, I32], &[])?,
            fp_value: import(
                m,
                f,
                "cg_guest_fp_value",
                &[I64, I32, I128, I128, I128],
                &[I128],
            )?,
            udf: import(m, f, "rt_udf", &[I64, I64], &[])?,
            brk: import(m, f, "rt_brk", &[I64, I32, I64], &[])?,
            ticks: import(m, f, "rt_ticks", &[], &[I64])?,
            tick_hz: import(m, f, "rt_tick_hz", &[], &[I32])?,
            pacga: import(m, f, "rt_pacga", &[I64, I64], &[I64])?,
            fpcr_sync: import(m, f, "cg_guest_fpcr_sync", &[I64], &[])?,
            zero_pair: import(m, f, "rt_try_zero_pair", &[I64, I64], &[I32])?,
        })
    }
}

pub(super) fn import(
    m: &mut ObjectModule,
    f: &mut Function,
    name: &str,
    params: &[Type],
    returns: &[Type],
) -> Result<FuncRef, String> {
    let mut sig = m.make_signature();
    sig.params.extend(params.iter().copied().map(AbiParam::new));
    sig.returns
        .extend(returns.iter().copied().map(AbiParam::new));
    let id = m
        .declare_function(name, Linkage::Import, &sig)
        .map_err(|e| e.to_string())?;
    Ok(m.declare_func_in_func(id, f))
}
