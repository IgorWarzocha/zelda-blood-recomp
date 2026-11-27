// The producer supplies generated instruction and operand types. Result IDs
// are allocated only after the producer has evaluated its operands.
macro_rules! spv_result {
    ($module:expr, $op:ident, $ty:expr $(, $field:ident: $value:expr)* $(,)?) => {{
        let id_result_type = rspirv2::operand::IdResultType::from($ty);
        let ($($field,)*) = ($($value,)*);
        let module = &mut $module;
        let id_result = rspirv2::operand::IdResult(module.id());
        module.emit(rspirv2::core::inst::$op {
            id_result_type,
            id_result,
            $($field,)*
        }).0
    }};
}

macro_rules! spv_binary {
    ($module:expr, $op:ident, $ty:expr, $left:expr, $right:expr $(,)?) => {
        spv_result!($module, $op, $ty,
            operand_1: rspirv2::operand::IdRef::from($left),
            operand_2: rspirv2::operand::IdRef::from($right),
        )
    };
}

macro_rules! spv_unary {
    ($module:expr, $op:ident, $ty:expr, $operand:expr $(,)?) => {
        spv_result!($module, $op, $ty, operand: rspirv2::operand::IdRef::from($operand))
    };
}

macro_rules! spv_shift {
    ($module:expr, $op:ident, $ty:expr, $base:expr, $shift:expr $(,)?) => {
        spv_result!($module, $op, $ty,
            base: rspirv2::operand::IdRef::from($base),
            shift: rspirv2::operand::IdRef::from($shift),
        )
    };
}
