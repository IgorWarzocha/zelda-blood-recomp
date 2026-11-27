//! Exact three-input truth tables lowered to small Boolean expressions.
use super::*;
use rspirv2::operand::IdRef;
use std::sync::OnceLock;

#[derive(Clone, Copy)]
enum Operation {
    And,
    Or,
    Xor,
}

#[derive(Clone, Copy)]
enum Expression {
    Constant(bool),
    Input(usize),
    Not(u8),
    Binary(Operation, u8, u8),
}

#[derive(Clone, Copy)]
struct Plan {
    cost: u8,
    expression: Expression,
}

fn plans() -> &'static [Plan; 256] {
    static PLANS: OnceLock<[Plan; 256]> = OnceLock::new();
    PLANS.get_or_init(|| {
        let mut plans = [Plan {
            cost: u8::MAX,
            expression: Expression::Constant(false),
        }; 256];
        // LUT bit (a << 2 | b << 1 | c) is the result for that input tuple.
        for (table, expression) in [
            (0, Expression::Constant(false)),
            (255, Expression::Constant(true)),
            (0xf0, Expression::Input(0)),
            (0xcc, Expression::Input(1)),
            (0xaa, Expression::Input(2)),
        ] {
            plans[table] = Plan {
                cost: 0,
                expression,
            };
        }
        // This is compiler planning, not shader execution. Relax the finite
        // truth-function space once per process. Every child has lower cost
        // than its parent, so the resulting expression graph is acyclic.
        loop {
            let mut changed = false;
            for left in 0..256 {
                let left_cost = plans[left].cost;
                if left_cost == u8::MAX {
                    continue;
                }
                let cost = left_cost + 1;
                let inverse = left ^ 255;
                if cost < plans[inverse].cost {
                    plans[inverse] = Plan {
                        cost,
                        expression: Expression::Not(left as u8),
                    };
                    changed = true;
                }
                for right in left..256 {
                    let cost = left_cost
                        .saturating_add(plans[right].cost)
                        .saturating_add(1);
                    for (table, operation) in [
                        (left & right, Operation::And),
                        (left | right, Operation::Or),
                        (left ^ right, Operation::Xor),
                    ] {
                        if cost < plans[table].cost {
                            plans[table] = Plan {
                                cost,
                                expression: Expression::Binary(operation, left as u8, right as u8),
                            };
                            changed = true;
                        }
                    }
                }
            }
            if !changed {
                break;
            }
        }
        plans
    })
}

impl Gen {
    pub(in crate::emit) fn logic3(&mut self, inputs: [u32; 3], table: u8, boolean: bool) -> u32 {
        self.logic3_expression(&inputs, table, boolean, &mut [None; 256])
    }

    fn logic3_expression(
        &mut self,
        inputs: &[u32; 3],
        table: u8,
        boolean: bool,
        values: &mut [Option<u32>; 256],
    ) -> u32 {
        if let Some(value) = values[table as usize] {
            return value;
        }
        let ty = if boolean { self.bool_ty } else { self.uint_ty };
        let value = match plans()[table as usize].expression {
            Expression::Constant(value) => match (boolean, value) {
                (true, true) => self.true_id,
                (true, false) => self.false_id,
                (false, true) => self.uconst(u32::MAX),
                (false, false) => self.zero,
            },
            Expression::Input(index) => inputs[index],
            Expression::Not(input) => {
                let input = self.logic3_expression(inputs, input, boolean, values);
                if boolean {
                    spv_unary!(self.module, OpLogicalNot, ty, input)
                } else {
                    spv_result!(self.module, OpNot, ty, operand: IdRef::from(input))
                }
            }
            Expression::Binary(operation, left, right) => {
                let left = self.logic3_expression(inputs, left, boolean, values);
                let right = self.logic3_expression(inputs, right, boolean, values);
                match (boolean, operation) {
                    (true, Operation::And) => {
                        spv_binary!(self.module, OpLogicalAnd, ty, left, right)
                    }
                    (true, Operation::Or) => spv_binary!(self.module, OpLogicalOr, ty, left, right),
                    (true, Operation::Xor) => {
                        spv_binary!(self.module, OpLogicalNotEqual, ty, left, right)
                    }
                    (false, Operation::And) => {
                        spv_binary!(self.module, OpBitwiseAnd, ty, left, right)
                    }
                    (false, Operation::Or) => {
                        spv_binary!(self.module, OpBitwiseOr, ty, left, right)
                    }
                    (false, Operation::Xor) => {
                        spv_binary!(self.module, OpBitwiseXor, ty, left, right)
                    }
                }
            }
        };
        values[table as usize] = Some(value);
        value
    }
}
