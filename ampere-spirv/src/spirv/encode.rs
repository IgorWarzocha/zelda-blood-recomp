//! Map emitter words onto rspirv instructions using the SPIR-V grammar.
//!
//! Operand kinds that assemble as one word stay one word. Mask kinds consume
//! the same trailing arguments as the SPIR-V binary parser, so the assembled
//! module keeps the emitter's word order.

use rspirv::dr::{Instruction, Operand};
use rspirv::grammar::{self, Instruction as Grammar, OperandKind, OperandQuantifier};
use rspirv::spirv;
use std::collections::HashMap;
use std::sync::OnceLock;

pub(super) fn instruction(opcode: u32, head: &[u32], tail: &[u32]) -> Instruction {
    let class = grammar(opcode);
    let mut cursor = Cursor { head, tail, at: 0 };
    let mut result_type = None;
    let mut result_id = None;
    let mut operands = Vec::new();
    let mut index = 0;
    while index < class.operands.len() {
        if !cursor.remaining() {
            if class.operands[index].quantifier == OperandQuantifier::One {
                panic!("SPIR-V opcode {opcode} is missing an operand");
            }
            break;
        }
        match class.operands[index].kind {
            OperandKind::IdResultType => result_type = Some(cursor.next()),
            OperandKind::IdResult => result_id = Some(cursor.next()),
            kind => operands.extend(operand(kind, &mut cursor)),
        }
        if class.operands[index].quantifier != OperandQuantifier::ZeroOrMore {
            index += 1;
        }
    }
    debug_assert!(
        !cursor.remaining(),
        "SPIR-V opcode {opcode} left operand words unused"
    );
    Instruction::new(class.opcode, result_type, result_id, operands)
}

fn grammar(opcode: u32) -> &'static Grammar<'static> {
    static INDEX: OnceLock<HashMap<u32, &'static Grammar<'static>>> = OnceLock::new();
    INDEX
        .get_or_init(|| {
            grammar::INSTRUCTION_TABLE
                .iter()
                .map(|inst| (spirv::Word::from(inst.opcode), inst))
                .collect()
        })
        .get(&opcode)
        .copied()
        .unwrap_or_else(|| panic!("SPIR-V opcode {opcode} is not in the rspirv grammar"))
}

struct Cursor<'a> {
    head: &'a [u32],
    tail: &'a [u32],
    at: usize,
}

impl Cursor<'_> {
    fn remaining(&self) -> bool {
        self.at < self.head.len() + self.tail.len()
    }

    fn next(&mut self) -> u32 {
        let at = self.at;
        self.at += 1;
        if at < self.head.len() {
            self.head[at]
        } else {
            self.tail[at - self.head.len()]
        }
    }
}

fn operand(kind: OperandKind, cursor: &mut Cursor<'_>) -> Vec<Operand> {
    match kind {
        OperandKind::IdRef => vec![Operand::IdRef(cursor.next())],
        OperandKind::IdScope => vec![Operand::IdScope(cursor.next())],
        OperandKind::IdMemorySemantics => vec![Operand::IdMemorySemantics(cursor.next())],
        OperandKind::LiteralInteger | OperandKind::LiteralFloat => {
            vec![Operand::LiteralBit32(cursor.next())]
        }
        OperandKind::LiteralExtInstInteger => {
            vec![Operand::LiteralExtInstInteger(cursor.next())]
        }
        OperandKind::PairIdRefIdRef => {
            vec![Operand::IdRef(cursor.next()), Operand::IdRef(cursor.next())]
        }
        OperandKind::PairIdRefLiteralInteger => {
            vec![
                Operand::IdRef(cursor.next()),
                Operand::LiteralBit32(cursor.next()),
            ]
        }
        OperandKind::PairLiteralIntegerIdRef => {
            vec![
                Operand::LiteralBit32(cursor.next()),
                Operand::IdRef(cursor.next()),
            ]
        }
        OperandKind::MemoryAccess => memory_access(cursor),
        OperandKind::ImageOperands => image_operands(cursor),
        OperandKind::LoopControl => loop_control(cursor),
        OperandKind::Decoration => decoration(cursor),
        OperandKind::SelectionControl => {
            vec![Operand::SelectionControl(
                spirv::SelectionControl::from_bits_retain(cursor.next()),
            )]
        }
        OperandKind::FunctionControl => {
            vec![Operand::FunctionControl(
                spirv::FunctionControl::from_bits_retain(cursor.next()),
            )]
        }
        OperandKind::MemorySemantics => {
            vec![Operand::MemorySemantics(
                spirv::MemorySemantics::from_bits_retain(cursor.next()),
            )]
        }
        OperandKind::FPFastMathMode => {
            vec![Operand::FPFastMathMode(
                spirv::FPFastMathMode::from_bits_retain(cursor.next()),
            )]
        }
        OperandKind::CooperativeMatrixOperands => vec![Operand::CooperativeMatrixOperands(
            spirv::CooperativeMatrixOperands::from_bits_retain(cursor.next()),
        )],
        OperandKind::CooperativeMatrixReduce => vec![Operand::CooperativeMatrixReduce(
            spirv::CooperativeMatrixReduce::from_bits_retain(cursor.next()),
        )],
        OperandKind::StorageClass => vec![Operand::StorageClass(enumerant(cursor))],
        OperandKind::Dim => vec![Operand::Dim(enumerant(cursor))],
        OperandKind::ImageFormat => vec![Operand::ImageFormat(enumerant(cursor))],
        OperandKind::AccessQualifier => vec![Operand::AccessQualifier(enumerant(cursor))],
        OperandKind::BuiltIn => vec![Operand::BuiltIn(enumerant(cursor))],
        OperandKind::Scope => vec![Operand::Scope(enumerant(cursor))],
        OperandKind::GroupOperation => vec![Operand::GroupOperation(enumerant(cursor))],
        OperandKind::Capability => vec![Operand::Capability(enumerant(cursor))],
        OperandKind::AddressingModel => vec![Operand::AddressingModel(enumerant(cursor))],
        OperandKind::MemoryModel => vec![Operand::MemoryModel(enumerant(cursor))],
        OperandKind::ExecutionModel => vec![Operand::ExecutionModel(enumerant(cursor))],
        OperandKind::ExecutionMode => execution_mode(cursor),
        OperandKind::SamplerAddressingMode => {
            vec![Operand::SamplerAddressingMode(enumerant(cursor))]
        }
        OperandKind::SamplerFilterMode => vec![Operand::SamplerFilterMode(enumerant(cursor))],
        OperandKind::FPRoundingMode => vec![Operand::FPRoundingMode(enumerant(cursor))],
        OperandKind::FPDenormMode => vec![Operand::FPDenormMode(enumerant(cursor))],
        OperandKind::PackedVectorFormat => vec![Operand::PackedVectorFormat(enumerant(cursor))],
        OperandKind::CooperativeMatrixLayout => {
            vec![Operand::CooperativeMatrixLayout(enumerant(cursor))]
        }
        OperandKind::CooperativeMatrixUse => vec![Operand::CooperativeMatrixUse(enumerant(cursor))],
        OperandKind::FunctionParameterAttribute => {
            vec![Operand::FunctionParameterAttribute(enumerant(cursor))]
        }
        OperandKind::IdResultType | OperandKind::IdResult => {
            panic!("result operands are consumed by the instruction walker")
        }
        OperandKind::LiteralContextDependentNumber | OperandKind::LiteralSpecConstantOpInteger => {
            panic!("constant literals are emitted by the constant owner")
        }
        OperandKind::LiteralString => panic!("SPIR-V strings are emitted by name owners"),
        _ => panic!("unsupported SPIR-V operand kind {kind:?}"),
    }
}

fn enumerant<T: Enumerant>(cursor: &mut Cursor<'_>) -> T {
    let word = cursor.next();
    T::from_u32(word).unwrap_or_else(|| panic!("SPIR-V value {word}"))
}

trait Enumerant: Sized {
    fn from_u32(word: u32) -> Option<Self>;
}

macro_rules! enumerant {
    ($($ty:ty),* $(,)?) => {$(
        impl Enumerant for $ty {
            fn from_u32(word: u32) -> Option<Self> {
                <$ty>::from_u32(word)
            }
        }
    )*};
}

enumerant!(
    spirv::StorageClass,
    spirv::Dim,
    spirv::ImageFormat,
    spirv::AccessQualifier,
    spirv::BuiltIn,
    spirv::Scope,
    spirv::GroupOperation,
    spirv::Capability,
    spirv::AddressingModel,
    spirv::MemoryModel,
    spirv::ExecutionModel,
    spirv::ExecutionMode,
    spirv::SamplerAddressingMode,
    spirv::SamplerFilterMode,
    spirv::FPRoundingMode,
    spirv::FPDenormMode,
    spirv::PackedVectorFormat,
    spirv::CooperativeMatrixLayout,
    spirv::CooperativeMatrixUse,
    spirv::FunctionParameterAttribute,
    spirv::Decoration,
    spirv::LinkageType,
    spirv::FPOperationMode,
    spirv::HostAccessQualifier,
    spirv::InitializationModeQualifier,
    spirv::LoadCacheControl,
    spirv::StoreCacheControl,
);

fn memory_access(cursor: &mut Cursor<'_>) -> Vec<Operand> {
    let mask = spirv::MemoryAccess::from_bits_retain(cursor.next());
    let mut operands = vec![Operand::MemoryAccess(mask)];
    if mask.contains(spirv::MemoryAccess::ALIGNED) {
        operands.push(Operand::LiteralBit32(cursor.next()));
    }
    if mask.contains(spirv::MemoryAccess::MAKE_POINTER_AVAILABLE) {
        operands.push(Operand::IdScope(cursor.next()));
    }
    if mask.contains(spirv::MemoryAccess::MAKE_POINTER_VISIBLE) {
        operands.push(Operand::IdScope(cursor.next()));
    }
    if mask.contains(spirv::MemoryAccess::ALIAS_SCOPE_INTEL_MASK) {
        operands.push(Operand::IdRef(cursor.next()));
    }
    if mask.contains(spirv::MemoryAccess::NO_ALIAS_INTEL_MASK) {
        operands.push(Operand::IdRef(cursor.next()));
    }
    operands
}

fn image_operands(cursor: &mut Cursor<'_>) -> Vec<Operand> {
    let mask = spirv::ImageOperands::from_bits_retain(cursor.next());
    let mut operands = vec![Operand::ImageOperands(mask)];
    let id = |cursor: &mut Cursor<'_>| Operand::IdRef(cursor.next());
    if mask.contains(spirv::ImageOperands::BIAS) {
        operands.push(id(cursor));
    }
    if mask.contains(spirv::ImageOperands::LOD) {
        operands.push(id(cursor));
    }
    if mask.contains(spirv::ImageOperands::GRAD) {
        operands.push(id(cursor));
        operands.push(id(cursor));
    }
    if mask.contains(spirv::ImageOperands::CONST_OFFSET) {
        operands.push(id(cursor));
    }
    if mask.contains(spirv::ImageOperands::OFFSET) {
        operands.push(id(cursor));
    }
    if mask.contains(spirv::ImageOperands::CONST_OFFSETS) {
        operands.push(id(cursor));
    }
    if mask.contains(spirv::ImageOperands::SAMPLE) {
        operands.push(id(cursor));
    }
    if mask.contains(spirv::ImageOperands::MIN_LOD) {
        operands.push(id(cursor));
    }
    if mask.contains(spirv::ImageOperands::MAKE_TEXEL_AVAILABLE) {
        operands.push(Operand::IdScope(cursor.next()));
    }
    if mask.contains(spirv::ImageOperands::MAKE_TEXEL_VISIBLE) {
        operands.push(Operand::IdScope(cursor.next()));
    }
    if mask.contains(spirv::ImageOperands::OFFSETS) {
        operands.push(id(cursor));
    }
    operands
}

fn loop_control(cursor: &mut Cursor<'_>) -> Vec<Operand> {
    let mask = spirv::LoopControl::from_bits_retain(cursor.next());
    let mut operands = vec![Operand::LoopControl(mask)];
    for flag in [
        spirv::LoopControl::DEPENDENCY_LENGTH,
        spirv::LoopControl::MIN_ITERATIONS,
        spirv::LoopControl::MAX_ITERATIONS,
        spirv::LoopControl::ITERATION_MULTIPLE,
        spirv::LoopControl::PEEL_COUNT,
        spirv::LoopControl::PARTIAL_COUNT,
        spirv::LoopControl::INITIATION_INTERVAL_ALTERA,
        spirv::LoopControl::MAX_CONCURRENCY_ALTERA,
        spirv::LoopControl::DEPENDENCY_ARRAY_ALTERA,
        spirv::LoopControl::SPECULATED_ITERATIONS_ALTERA,
        spirv::LoopControl::LOOP_COUNT_ALTERA,
        spirv::LoopControl::MAX_REINVOCATION_DELAY_ALTERA,
    ] {
        if mask.contains(flag) {
            operands.push(Operand::LiteralBit32(cursor.next()));
        }
    }
    operands
}

fn decoration(cursor: &mut Cursor<'_>) -> Vec<Operand> {
    let decoration = enumerant::<spirv::Decoration>(cursor);
    let mut operands = vec![Operand::Decoration(decoration)];
    operands.extend(decoration_args(decoration, cursor));
    operands
}

fn literal(cursor: &mut Cursor<'_>) -> Operand {
    Operand::LiteralBit32(cursor.next())
}

fn decoration_args(decoration: spirv::Decoration, cursor: &mut Cursor<'_>) -> Vec<Operand> {
    use spirv::Decoration::*;
    match decoration {
        SpecId
        | ArrayStride
        | MatrixStride
        | Stream
        | Location
        | Component
        | Index
        | Binding
        | DescriptorSet
        | Offset
        | XfbBuffer
        | XfbStride
        | InputAttachmentIndex
        | Alignment
        | MaxByteOffset
        | SecondaryViewportRelativeNV
        | MemberOffsetNV
        | BankNV
        | SIMTCallINTEL
        | FuncParamIOKindINTEL
        | GlobalVariableOffsetINTEL
        | NumbanksALTERA
        | BankwidthALTERA
        | MaxPrivateCopiesALTERA
        | MaxReplicatesALTERA
        | BankBitsALTERA
        | ForcePow2DepthALTERA
        | StridesizeALTERA
        | WordsizeALTERA
        | CacheSizeALTERA
        | PrefetchALTERA
        | InitiationIntervalALTERA
        | MaxConcurrencyALTERA
        | PipelineEnableALTERA
        | BufferLocationALTERA
        | IOPipeStorageALTERA
        | FPMaxErrorDecorationINTEL
        | LatencyControlLabelALTERA
        | MMHostInterfaceAddressWidthALTERA
        | MMHostInterfaceDataWidthALTERA
        | MMHostInterfaceLatencyALTERA
        | MMHostInterfaceMaxBurstALTERA
        | MMHostInterfaceWaitRequestALTERA
        | ImplementInRegisterMapALTERA => vec![literal(cursor)],
        BuiltIn => vec![Operand::BuiltIn(enumerant(cursor))],
        UniformId | AlignmentId | MaxByteOffsetId | CounterBuffer | AliasScopeINTEL
        | NoAliasINTEL | ConditionalINTEL => vec![Operand::IdRef(cursor.next())],
        FuncParamAttr => vec![Operand::FunctionParameterAttribute(enumerant(cursor))],
        FPRoundingMode => vec![Operand::FPRoundingMode(enumerant(cursor))],
        FPFastMathMode => vec![Operand::FPFastMathMode(
            spirv::FPFastMathMode::from_bits_retain(cursor.next()),
        )],
        _ => Vec::new(),
    }
}

fn execution_mode(cursor: &mut Cursor<'_>) -> Vec<Operand> {
    let mode = enumerant::<spirv::ExecutionMode>(cursor);
    let mut operands = vec![Operand::ExecutionMode(mode)];
    use spirv::ExecutionMode::*;
    let literals = match mode {
        LocalSize | LocalSizeHint | TileShadingRateQCOM | MaxWorkgroupSizeINTEL => 3,
        LocalSizeId | LocalSizeHintId | StaticNumWorkgroupsAMDX | MaxNumWorkgroupsAMDX => 3,
        SharesInputWithAMDX | FPFastMathDefault => 2,
        Invocations
        | OutputVertices
        | VecTypeHint
        | SubgroupSize
        | SubgroupsPerWorkgroup
        | DenormPreserve
        | DenormFlushToZero
        | SignedZeroInfNanPreserve
        | RoundingModeRTE
        | RoundingModeRTZ
        | OutputPrimitivesEXT => 1,
        SubgroupsPerWorkgroupId | IsApiEntryAMDX | MaxNodeRecursionAMDX | ShaderIndexAMDX => 1,
        _ => 0,
    };
    let id = matches!(
        mode,
        LocalSizeId
            | LocalSizeHintId
            | SubgroupsPerWorkgroupId
            | IsApiEntryAMDX
            | MaxNodeRecursionAMDX
            | StaticNumWorkgroupsAMDX
            | ShaderIndexAMDX
            | MaxNumWorkgroupsAMDX
            | SharesInputWithAMDX
            | FPFastMathDefault
    );
    for _ in 0..literals {
        operands.push(if id {
            Operand::IdRef(cursor.next())
        } else {
            literal(cursor)
        });
    }
    operands
}
