//! Conservative lowering into the assembly interpreter's fixed-layout tables.
//!
//! A failed lowering discards the entire statement, including its guards. In
//! particular, no prefix of an expression is evaluated before a Rust slow path.
use super::abi::{Expression, Instruction, expression as expr, statement as stmt};
use crate::engine::{Binary, Cell, Expr, ExprOp, Op, Program, Target, Unary, ValueExpr};

const MAX_DEPTH: usize = 64;
const MAX_NODES: usize = 4096;

#[derive(Default)]
pub(super) struct Record {
    pub read_globals: Vec<usize>,
    pub read_locals: Vec<usize>,
    pub write_global: Option<usize>,
    pub write_local: Option<usize>,
}

pub(super) struct Plan {
    pub instructions: Vec<Instruction>,
    pub expressions: Vec<Expression>,
    pub records: Vec<Record>,
    pub max_stack: usize,
}

pub(super) fn compile(program: &Program) -> Plan {
    let mut plan = Plan {
        instructions: Vec::with_capacity(program.ops.len()),
        expressions: Vec::new(),
        records: Vec::with_capacity(program.ops.len()),
        max_stack: 1,
    };
    for &op in &program.ops {
        let start = plan.expressions.len();
        let mut lower = Lower {
            program,
            expressions: &mut plan.expressions,
            record: Record::default(),
            depth_nodes: 0,
            stack: 0,
            max_stack: 0,
        };
        match lower.instruction(op) {
            Some(mut instruction) => {
                instruction.expression_start = start;
                instruction.expression_end = lower.expressions.len();
                lower.record.read_globals.sort_unstable();
                lower.record.read_globals.dedup();
                lower.record.read_locals.sort_unstable();
                lower.record.read_locals.dedup();
                plan.max_stack = plan.max_stack.max(lower.max_stack);
                plan.instructions.push(instruction);
                plan.records.push(lower.record);
            }
            None => {
                lower.expressions.truncate(start);
                plan.instructions.push(Instruction::default());
                plan.records.push(Record::default());
            }
        }
    }
    plan
}

/// A scalar's actual Cell type, distinct from its numeric stack representation.
/// Boolean reporters may feed an ExprOp::Value, but must not turn SetValue's
/// boolean assignment into a number assignment.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Scalar {
    Number,
    Boolean,
}

struct Lower<'a> {
    program: &'a Program,
    expressions: &'a mut Vec<Expression>,
    record: Record,
    depth_nodes: usize,
    stack: usize,
    max_stack: usize,
}

impl Lower<'_> {
    fn instruction(&mut self, op: Op) -> Option<Instruction> {
        let mut instruction = Instruction::default();
        match op {
            Op::Set(slot, value) | Op::Change(slot, value, _) => {
                self.global(slot)?;
                self.expression(value, 0)?;
                self.record.write_global = Some(slot);
                instruction.target = slot;
                if let Op::Change(_, _, factor) = op {
                    instruction.kind = stmt::CHANGE_GLOBAL;
                    instruction.factor = factor;
                } else {
                    instruction.kind = stmt::SET_GLOBAL;
                }
            }
            Op::SetLocal(slot, value) | Op::ChangeLocal(slot, value, _) => {
                self.local(slot)?;
                self.expression(value, 0)?;
                self.record.write_local = Some(slot);
                instruction.target = slot;
                if let Op::ChangeLocal(_, _, factor) = op {
                    instruction.kind = stmt::CHANGE_LOCAL;
                    instruction.factor = factor;
                } else {
                    instruction.kind = stmt::SET_LOCAL;
                }
            }
            Op::SetValue(target, value) => {
                if self.value(value, 0)? != Scalar::Number {
                    return None;
                }
                match target {
                    Target::Global(slot) => {
                        self.global(slot)?;
                        self.record.write_global = Some(slot);
                        instruction.kind = stmt::SET_GLOBAL;
                        instruction.target = slot;
                    }
                    Target::Local(slot) => {
                        self.local(slot)?;
                        self.record.write_local = Some(slot);
                        instruction.kind = stmt::SET_LOCAL;
                        instruction.target = slot;
                    }
                }
            }
            Op::Branch(value, target) => {
                self.jump_target(target)?;
                self.expression(value, 0)?;
                instruction.kind = stmt::BRANCH;
                instruction.target = target;
            }
            Op::Jump(target) => {
                self.jump_target(target)?;
                instruction.kind = stmt::JUMP;
                instruction.target = target;
                return Some(instruction);
            }
            _ => return None,
        }
        (self.stack == 1).then_some(instruction)
    }

    fn global(&self, slot: usize) -> Option<()> {
        (slot < self.program.initial.len()).then_some(())
    }

    fn local(&self, slot: usize) -> Option<()> {
        (slot < self.program.local_count).then_some(())
    }

    fn jump_target(&self, target: usize) -> Option<()> {
        (target < self.program.ops.len()).then_some(())
    }

    fn enter(&mut self, depth: usize) -> Option<()> {
        if depth >= MAX_DEPTH || self.depth_nodes >= MAX_NODES {
            return None;
        }
        self.depth_nodes += 1;
        Some(())
    }

    fn push(&mut self, kind: u64, payload: u64) {
        self.expressions.push(Expression { kind, payload });
        self.stack += 1;
        self.max_stack = self.max_stack.max(self.stack);
    }

    fn unary(&mut self, kind: u64) -> Option<()> {
        self.stack.checked_sub(1)?;
        self.expressions.push(Expression { kind, payload: 0 });
        Some(())
    }

    fn binary(&mut self, kind: u64) -> Option<()> {
        self.stack.checked_sub(2)?;
        self.expressions.push(Expression { kind, payload: 0 });
        self.stack -= 1;
        Some(())
    }

    fn expression(&mut self, expression: Expr, depth: usize) -> Option<()> {
        self.node(expression.end.checked_sub(1)? as usize, depth)
    }

    fn node(&mut self, at: usize, depth: usize) -> Option<()> {
        self.enter(depth)?;
        match *self.program.expressions.get(at)? {
            ExprOp::Constant(value) => self.push(expr::CONSTANT, value.to_bits()),
            ExprOp::Slot(slot) => {
                self.global(slot)?;
                // ExprOp reads the numeric mirror even for boxed variables.
                self.push(expr::GLOBAL, slot as u64);
            }
            ExprOp::Local(slot) => {
                self.local(slot)?;
                self.push(expr::LOCAL, slot as u64);
            }
            ExprOp::Binary(op) => {
                let kind = binary_kind(op)?;
                let right = at.checked_sub(1)?;
                let left = (*self.program.expression_starts.get(right)? as usize).checked_sub(1)?;
                self.node(left, depth + 1)?;
                self.node(right, depth + 1)?;
                self.binary(kind)?;
            }
            ExprOp::Unary(op) => {
                let kind = match op {
                    Unary::Neg => expr::NEG,
                    Unary::Not => expr::NOT,
                    Unary::Abs => expr::ABS,
                    Unary::Sqrt => expr::SQRT,
                    _ => return None,
                };
                self.node(at.checked_sub(1)?, depth + 1)?;
                self.unary(kind)?;
            }
            ExprOp::Value(value) => {
                self.value(value, depth + 1)?;
            }
            ExprOp::Truth(value) => {
                self.value(value, depth + 1)?;
                self.unary(expr::TRUTH)?;
            }
            _ => return None,
        }
        Some(())
    }

    fn value(&mut self, at: usize, depth: usize) -> Option<Scalar> {
        self.enter(depth)?;
        match *self.program.values.get(at)? {
            ValueExpr::Number(value) => {
                self.expression(value, depth + 1)?;
                Some(Scalar::Number)
            }
            ValueExpr::Constant(constant) => match self.program.constants.get(constant)? {
                Cell::Number(value) => {
                    self.push(expr::CONSTANT, value.to_bits());
                    Some(Scalar::Number)
                }
                Cell::Bool(value) => {
                    self.push(expr::CONSTANT, f64::from(u8::from(*value)).to_bits());
                    Some(Scalar::Boolean)
                }
                _ => None,
            },
            ValueExpr::Global(slot) => {
                self.global(slot)?;
                // Unlike ExprOp::Slot, this clones/coerces the actual Cell.
                // The caller must prove it is an unboxed Number for this run.
                self.record.read_globals.push(slot);
                self.push(expr::GLOBAL, slot as u64);
                Some(Scalar::Number)
            }
            ValueExpr::Local(slot) => {
                self.local(slot)?;
                self.record.read_locals.push(slot);
                self.push(expr::LOCAL, slot as u64);
                Some(Scalar::Number)
            }
            ValueExpr::Not(value) | ValueExpr::Boolean(value) => {
                self.value(value, depth + 1)?;
                let kind = if matches!(self.program.values[at], ValueExpr::Not(_)) {
                    expr::NOT
                } else {
                    expr::TRUTH
                };
                self.unary(kind)?;
                Some(Scalar::Boolean)
            }
            ValueExpr::Compare(left, right, op) => {
                // Value comparisons have typed equality (and KN/K4 NaN equality),
                // unlike ExprOp's IEEE comparisons. Only numeric order is shared.
                let kind = match op {
                    Binary::Lt => expr::LT,
                    Binary::Le => expr::LE,
                    Binary::Gt => expr::GT,
                    Binary::Ge => expr::GE,
                    _ => return None,
                };
                self.value(left, depth + 1)?;
                self.value(right, depth + 1)?;
                self.binary(kind)?;
                Some(Scalar::Boolean)
            }
            // K4 arithmetic has decimal rounding; Logic returns an operand, not
            // a boolean. Conversion, dynamic data, and all effectful reporters
            // retain their original evaluator rather than approximating it.
            _ => None,
        }
    }
}

fn binary_kind(op: Binary) -> Option<u64> {
    Some(match op {
        Binary::Add => expr::ADD,
        Binary::Sub => expr::SUB,
        Binary::Mul => expr::MUL,
        Binary::Div => expr::DIV,
        Binary::Eq => expr::EQ,
        Binary::Ne => expr::NE,
        Binary::Lt => expr::LT,
        Binary::Le => expr::LE,
        Binary::Gt => expr::GT,
        Binary::Ge => expr::GE,
        Binary::And => expr::AND,
        Binary::Or => expr::OR,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn program() -> Program {
        let document = crate::studio::document::Document::blank();
        let mut program = Program::compile(document.value()).unwrap();
        program.initial = vec![0.0; 2];
        program.initial_values = vec![None; 2];
        program.local_count = 2;
        program.constants = vec![Cell::Number(3.0), Cell::Bool(true)];
        program.ops.clear();
        program.expressions.clear();
        program.values.clear();
        program
    }

    fn set_expressions(program: &mut Program, expressions: Vec<ExprOp>) -> Expr {
        program.expression_starts = crate::engine::expression_starts(&expressions).unwrap();
        let result = Expr {
            end: expressions.len() as u32,
        };
        program.expressions = expressions;
        result
    }

    #[test]
    fn postfix_order_stack_and_statement_metadata_are_preserved() {
        let mut program = program();
        let value = set_expressions(
            &mut program,
            vec![
                ExprOp::Slot(1),
                ExprOp::Constant(2.0),
                ExprOp::Local(1),
                ExprOp::Binary(Binary::Mul),
                ExprOp::Binary(Binary::Sub),
            ],
        );
        program.ops = vec![
            Op::Set(0, value),
            Op::Change(0, value, -1.0),
            Op::SetLocal(0, value),
            Op::ChangeLocal(0, value, 2.0),
            Op::Branch(value, 0),
            Op::Jump(1),
        ];
        let plan = compile(&program);
        assert_eq!(plan.instructions.len(), program.ops.len());
        assert_eq!(plan.records.len(), program.ops.len());
        assert_eq!(plan.max_stack, 3);
        assert_eq!(
            plan.instructions
                .iter()
                .map(|op| op.kind)
                .collect::<Vec<_>>(),
            [
                stmt::SET_GLOBAL,
                stmt::CHANGE_GLOBAL,
                stmt::SET_LOCAL,
                stmt::CHANGE_LOCAL,
                stmt::BRANCH,
                stmt::JUMP,
            ]
        );
        assert_eq!(plan.instructions[1].factor, -1.0);
        assert_eq!(plan.instructions[3].factor, 2.0);
        assert_eq!(plan.records[0].write_global, Some(0));
        assert_eq!(plan.records[2].write_local, Some(0));
        assert!(plan.records.iter().all(|r| r.read_globals.is_empty()));
        assert!(plan.records.iter().all(|r| r.read_locals.is_empty()));
        assert_eq!(
            plan.expressions[..5]
                .iter()
                .map(|op| op.kind)
                .collect::<Vec<_>>(),
            [
                expr::GLOBAL,
                expr::CONSTANT,
                expr::LOCAL,
                expr::MUL,
                expr::SUB
            ]
        );
        assert_eq!(plan.expressions[1].payload, 2.0f64.to_bits());
    }

    #[test]
    fn typed_reads_require_guards_but_numeric_mirrors_do_not() {
        let mut program = program();
        program.values = vec![ValueExpr::Global(1), ValueExpr::Local(1)];
        let value = set_expressions(
            &mut program,
            vec![
                ExprOp::Value(0),
                ExprOp::Value(1),
                ExprOp::Binary(Binary::Add),
                ExprOp::Value(0),
                ExprOp::Binary(Binary::Add),
            ],
        );
        program.ops = vec![Op::Set(0, value)];
        let plan = compile(&program);
        assert_eq!(plan.instructions[0].kind, stmt::SET_GLOBAL);
        assert_eq!(plan.records[0].read_globals, [1]);
        assert_eq!(plan.records[0].read_locals, [1]);
    }

    #[test]
    fn set_value_keeps_boolean_cells_on_the_slow_path() {
        let mut program = program();
        let value = set_expressions(&mut program, vec![ExprOp::Constant(0.0)]);
        program.values = vec![
            ValueExpr::Constant(1),
            ValueExpr::Boolean(0),
            ValueExpr::Not(0),
            ValueExpr::Number(value),
            ValueExpr::Global(1),
        ];
        program.ops = vec![
            Op::SetValue(Target::Global(0), 0),
            Op::SetValue(Target::Global(0), 1),
            Op::SetValue(Target::Local(0), 2),
            Op::SetValue(Target::Local(0), 3),
            Op::SetValue(Target::Global(0), 4),
        ];
        let plan = compile(&program);
        assert_eq!(
            plan.instructions
                .iter()
                .map(|op| op.kind)
                .collect::<Vec<_>>(),
            [
                stmt::SLOW,
                stmt::SLOW,
                stmt::SLOW,
                stmt::SET_LOCAL,
                stmt::SET_GLOBAL
            ]
        );
        assert_eq!(plan.expressions.len(), 2);
        assert_eq!(plan.records[4].read_globals, [1]);
    }

    #[test]
    fn unsupported_descendants_roll_back_expressions_and_guards() {
        let mut program = program();
        program.values = vec![ValueExpr::Global(1)];
        let value = set_expressions(
            &mut program,
            vec![
                ExprOp::Value(0),
                ExprOp::Constant(0.0),
                ExprOp::Constant(1.0),
                ExprOp::Random,
                ExprOp::Binary(Binary::Add),
            ],
        );
        program.ops = vec![Op::Set(0, value), Op::SetValue(Target::Global(0), 0)];
        let plan = compile(&program);
        assert_eq!(plan.instructions[0].kind, stmt::SLOW);
        assert!(plan.records[0].read_globals.is_empty());
        assert_eq!(plan.records[0].write_global, None);
        assert_eq!(plan.instructions[1].expression_start, 0);
        assert_eq!(plan.expressions.len(), 1);
        assert_eq!(plan.records[1].read_globals, [1]);
    }

    #[test]
    fn typed_equality_decimal_arithmetic_and_operand_logic_are_not_ieee_ops() {
        let mut program = program();
        program.values = vec![
            ValueExpr::Constant(0),
            ValueExpr::Compare(0, 0, Binary::Eq),
            ValueExpr::Compare(0, 0, Binary::Ne),
            ValueExpr::Kitten4Add(0, 0),
            ValueExpr::Kitten4Arithmetic(0, 0, Binary::K4Sub),
            ValueExpr::Logic(0, 0, true),
        ];
        program.expressions = (1..6).map(ExprOp::Value).collect();
        program.expression_starts = (0..5).collect();
        program.ops = (1..=5).map(|end| Op::Set(0, Expr { end })).collect();
        let plan = compile(&program);
        assert!(plan.instructions.iter().all(|op| op.kind == stmt::SLOW));
        assert!(plan.expressions.is_empty());
    }

    #[test]
    fn deep_or_cyclic_graphs_decline_without_recursing_unboundedly() {
        let mut program = program();
        program.values = vec![ValueExpr::Boolean(0)];
        let value = set_expressions(&mut program, vec![ExprOp::Truth(0)]);
        program.ops = vec![Op::Set(0, value)];
        let cyclic = compile(&program);
        assert_eq!(cyclic.instructions[0].kind, stmt::SLOW);
        assert!(cyclic.expressions.is_empty());

        program.values = vec![ValueExpr::Constant(0)];
        for previous in 0..1000 {
            program.values.push(ValueExpr::Boolean(previous));
        }
        program.expressions[0] = ExprOp::Truth(1000);
        let deep = compile(&program);
        assert_eq!(deep.instructions[0].kind, stmt::SLOW);
        assert!(deep.expressions.is_empty());
    }

    #[test]
    fn all_numeric_abi_operations_have_explicit_lowering() {
        let mut program = program();
        for (op, expected) in [
            (Binary::Add, expr::ADD),
            (Binary::Sub, expr::SUB),
            (Binary::Mul, expr::MUL),
            (Binary::Div, expr::DIV),
            (Binary::Eq, expr::EQ),
            (Binary::Ne, expr::NE),
            (Binary::Lt, expr::LT),
            (Binary::Le, expr::LE),
            (Binary::Gt, expr::GT),
            (Binary::Ge, expr::GE),
            (Binary::And, expr::AND),
            (Binary::Or, expr::OR),
        ] {
            let value = set_expressions(
                &mut program,
                vec![
                    ExprOp::Constant(-0.0),
                    ExprOp::Constant(f64::NAN),
                    ExprOp::Binary(op),
                ],
            );
            program.ops = vec![Op::Set(0, value)];
            let plan = compile(&program);
            assert_eq!(plan.expressions.last().unwrap().kind, expected);
            assert_eq!(plan.expressions[0].payload, (-0.0f64).to_bits());
            assert_eq!(plan.instructions[0].kind, stmt::SET_GLOBAL);
        }
        for (op, expected) in [
            (Unary::Neg, expr::NEG),
            (Unary::Not, expr::NOT),
            (Unary::Abs, expr::ABS),
            (Unary::Sqrt, expr::SQRT),
        ] {
            let value =
                set_expressions(&mut program, vec![ExprOp::Constant(3.0), ExprOp::Unary(op)]);
            program.ops = vec![Op::Set(0, value)];
            let plan = compile(&program);
            assert_eq!(plan.expressions.last().unwrap().kind, expected);
        }
        program.values = vec![ValueExpr::Constant(1)];
        let value = set_expressions(&mut program, vec![ExprOp::Truth(0)]);
        program.ops = vec![Op::Set(0, value)];
        assert_eq!(
            compile(&program).expressions.last().unwrap().kind,
            expr::TRUTH
        );
    }

    #[test]
    fn expanded_shared_values_have_a_per_statement_size_limit() {
        let mut program = program();
        program.values = vec![ValueExpr::Constant(0)];
        for previous in 0..16 {
            program
                .values
                .push(ValueExpr::Compare(previous, previous, Binary::Lt));
        }
        let value = set_expressions(&mut program, vec![ExprOp::Value(16)]);
        program.ops = vec![Op::Set(0, value)];
        let plan = compile(&program);
        assert_eq!(plan.instructions[0].kind, stmt::SLOW);
        assert!(plan.expressions.is_empty());
    }
}
