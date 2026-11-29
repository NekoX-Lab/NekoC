//! Hand-written x86-64 interpreter for side-effect-free scalar bytecode.
//!
//! Rust owns the program, values and scheduler. A native call never invokes a
//! host callback: operations which can allocate, yield, fail or re-enter return
//! to the scheduler before they execute. No Rust object layout crosses the ABI.

mod abi;
mod lower;
mod native;

use super::{Engine, Program};
use abi::{Context, statement};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(super) struct State {
    plan: lower::Plan,
    stack: Vec<f64>,
    entries: u64,
    direct_ops: u64,
    expression_ops: u64,
    slow_ops: u64,
    counts: [u64; statement::COUNT],
    fallbacks: BTreeMap<String, u64>,
    profiled: bool,
    required_globals: usize,
    required_locals: usize,
}

impl State {
    pub(super) fn new(program: &Program) -> Self {
        let plan = lower::compile(program);
        let stack = vec![0.0; plan.max_stack.max(1)];
        Self {
            plan,
            stack,
            entries: 0,
            direct_ops: 0,
            expression_ops: 0,
            slow_ops: 0,
            counts: [0; statement::COUNT],
            fallbacks: BTreeMap::new(),
            profiled: false,
            required_globals: program.initial.len(),
            required_locals: program.local_count,
        }
    }

    pub(super) fn enable_profile(&mut self) {
        self.profiled = true;
    }

    pub(super) fn rebuild(&mut self, program: &Program) {
        self.plan = lower::compile(program);
        self.stack.resize(self.plan.max_stack.max(1), 0.0);
        self.required_globals = program.initial.len();
        self.required_locals = program.local_count;
    }

    fn profile(&self) -> Value {
        json!({
            "available": true,
            "enabled": true,
            "entries": self.entries,
            "direct_ops": self.direct_ops,
            "expression_ops": self.expression_ops,
            "slow_ops": self.slow_ops,
            "opcodes": {
                "set_global": self.counts[statement::SET_GLOBAL as usize],
                "change_global": self.counts[statement::CHANGE_GLOBAL as usize],
                "set_local": self.counts[statement::SET_LOCAL as usize],
                "change_local": self.counts[statement::CHANGE_LOCAL as usize],
                "jump": self.counts[statement::JUMP as usize],
                "branch": self.counts[statement::BRANCH as usize],
            },
            "fallbacks": self.fallbacks,
            "scope": "scheduler source instructions; nested synchronous reporter work is delegated",
        })
    }
}

impl Engine {
    pub(super) fn assembly_try(&mut self, index: usize, pc: usize, left: usize) -> Option<usize> {
        let state = self.assembly.as_ref()?;
        if left == 0 || self.oracle_events.is_some() || self.value_error.is_some() {
            return None;
        }
        // Program is public and a host can replace it before switching backends.
        // Never enter a plan built for larger storage against a previously
        // started task's smaller buffers.
        let task = self.tasks.get(index)?;
        if self.slots.len() < state.required_globals || task.locals.len() < state.required_locals {
            return None;
        }
        let mut end = pc;
        // Bound native residency and recheck ownership after every host operation.
        // Stops at branches even when the target stays in this window.
        for at in pc..state.plan.instructions.len().min(pc.saturating_add(64)) {
            let instruction = &state.plan.instructions[at];
            if instruction.kind == statement::SLOW {
                break;
            }
            let record = &state.plan.records[at];
            let global_ok = |slot: usize| self.values.get(slot).is_some_and(Option::is_none);
            let local_ok = |slot: usize| task.local_values.get(slot).is_some_and(Option::is_none);
            if record.read_globals.iter().any(|&slot| !global_ok(slot))
                || record.read_locals.iter().any(|&slot| !local_ok(slot))
                || record.write_global.is_some_and(|slot| !global_ok(slot))
                || record.write_local.is_some_and(|slot| !local_ok(slot))
            {
                break;
            }
            end = at + 1;
            if matches!(instruction.kind, statement::JUMP | statement::BRANCH) {
                break;
            }
        }
        if end == pc {
            return None;
        }
        let state = self.assembly.as_mut().unwrap();
        let mut context = Context {
            instructions: state.plan.instructions.as_ptr(),
            expressions: state.plan.expressions.as_ptr(),
            globals: self.slots.as_mut_ptr(),
            locals: self.tasks[index].locals.as_mut_ptr(),
            stack: state.stack.as_mut_ptr(),
            pc,
            end,
            fuel: left,
            executed: 0,
            expression_ops: 0,
            counts: state.counts.as_mut_ptr(),
            exit: abi::exit::REGION_END,
        };
        // SAFETY: lowering validates operands and stack depth. The window above
        // proves direct writes own unboxed numeric slots. All buffers outlive
        // this call; native code cannot allocate, invoke Rust, or re-enter us.
        unsafe { native::run(&mut context) };
        debug_assert!(context.executed <= left);
        self.tasks[index].pc = context.pc;
        state.entries += 1;
        state.direct_ops += context.executed as u64;
        state.expression_ops += context.expression_ops as u64;
        (context.executed != 0).then_some(context.executed)
    }

    pub(super) fn assembly_record_slow(&mut self, pc: usize) {
        let Some(state) = self.assembly.as_mut() else {
            return;
        };
        state.slow_ops += 1;
        if !state.profiled {
            return;
        }
        let instruction = state
            .plan
            .instructions
            .get(pc)
            .map_or(statement::SLOW, |instruction| instruction.kind);
        let reason = if self.oracle_events.is_some() {
            "trace"
        } else if instruction != statement::SLOW {
            "boxed-slot"
        } else {
            "host-operation"
        };
        let op = format!("{:?}", self.program.ops[pc]);
        let name = op.split(['(', ' ', '{']).next().unwrap_or("unknown");
        *state
            .fallbacks
            .entry(format!("{reason}/{name}"))
            .or_default() += 1;
    }

    pub(super) fn assembly_profile_inner(&self) -> Value {
        self.assembly
            .as_deref()
            .map_or_else(|| json!({"available":true,"enabled":false}), State::profile)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{ExecutionBackend, Expr, ExprOp, Op, Script, ScriptEvent, Task};

    fn program() -> Program {
        let document = crate::studio::document::Document::blank();
        let mut program = Program::compile(document.value()).unwrap();
        program.initial = vec![0.0];
        program.initial_values = vec![None];
        program.local_count = 1;
        program.expressions = vec![ExprOp::Constant(7.0)];
        program.expression_starts = vec![0];
        program.ops = vec![
            Op::Set(0, Expr { end: 1 }),
            Op::SetLocal(0, Expr { end: 1 }),
            Op::Halt,
        ];
        program
    }

    fn engine_with_task() -> Engine {
        let mut engine = Engine::new(program());
        let script = Script {
            start: 0,
            hat: "assembly-storage-test".into(),
            actor: 0,
            event: ScriptEvent::Start,
        };
        engine.tasks.push(Task::new(1, &script, &engine.program));
        engine
    }

    fn assert_not_entered(engine: &Engine) {
        let state = engine.assembly.as_ref().unwrap();
        assert_eq!(state.entries, 0);
        assert_eq!(state.direct_ops, 0);
        assert_eq!(state.expression_ops, 0);
        assert!(state.counts.iter().all(|&count| count == 0));
        assert_eq!(engine.tasks[0].pc, 0);
        assert_eq!(engine.slots, [0.0]);
        assert_eq!(engine.tasks[0].locals, [0.0]);
    }

    #[test]
    fn replacement_program_cannot_read_beyond_existing_global_storage() {
        let mut engine = engine_with_task();
        let mut replacement = program();
        replacement.initial.push(123.0);
        replacement.initial_values.push(None);
        // The destination is valid and unboxed. ExprOp::Slot intentionally has
        // no boxed-read guard, so this exercises the storage-size guard itself.
        replacement.expressions[0] = ExprOp::Slot(1);
        engine.program = replacement;
        engine
            .set_execution_backend(ExecutionBackend::Assembly)
            .unwrap();
        let state = engine.assembly.as_ref().unwrap();
        assert_eq!(state.plan.instructions[0].kind, statement::SET_GLOBAL);
        assert!(state.plan.records[0].read_globals.is_empty());
        assert_eq!(state.required_globals, 2);
        assert_eq!(engine.slots.len(), 1);
        assert_eq!(engine.assembly_try(0, 0, 2), None);
        assert_not_entered(&engine);
    }

    #[test]
    fn replacement_program_cannot_read_beyond_existing_local_storage() {
        let mut engine = engine_with_task();
        let mut replacement = program();
        replacement.local_count = 2;
        // As above, the raw numeric mirror read has no boxed-read guard.
        replacement.expressions[0] = ExprOp::Local(1);
        engine.program = replacement;
        engine
            .set_execution_backend(ExecutionBackend::Assembly)
            .unwrap();
        let state = engine.assembly.as_ref().unwrap();
        assert_eq!(state.plan.instructions[0].kind, statement::SET_GLOBAL);
        assert!(state.plan.records[0].read_locals.is_empty());
        assert_eq!(state.required_locals, 2);
        assert_eq!(engine.tasks[0].locals.len(), 1);
        assert_eq!(engine.assembly_try(0, 0, 2), None);
        assert_not_entered(&engine);
    }

    #[test]
    fn matching_storage_still_executes_both_numeric_writes() {
        let mut engine = engine_with_task();
        engine
            .set_execution_backend(ExecutionBackend::Assembly)
            .unwrap();
        assert_eq!(engine.assembly_try(0, 0, 2), Some(2));
        assert_eq!(engine.slots, [7.0]);
        assert_eq!(engine.tasks[0].locals, [7.0]);
        assert_eq!(engine.tasks[0].pc, 2);
        assert!(engine.values[0].is_none());
        assert!(engine.tasks[0].local_values[0].is_none());
        let state = engine.assembly.as_ref().unwrap();
        assert_eq!(state.entries, 1);
        assert_eq!(state.direct_ops, 2);
        assert_eq!(state.counts[statement::SET_GLOBAL as usize], 1);
        assert_eq!(state.counts[statement::SET_LOCAL as usize], 1);
    }

    #[test]
    fn start_rebuilds_replacement_program_and_preserves_profile() {
        for extra_instruction in [false, true] {
            let mut engine = engine_with_task();
            engine
                .set_execution_backend(ExecutionBackend::Assembly)
                .unwrap();
            engine.enable_assembly_profile();
            assert_eq!(engine.assembly_try(0, 0, 2), Some(2));
            engine.assembly_record_slow(2);
            let before = engine.assembly_profile();

            let mut replacement = program();
            replacement.expressions[0] = ExprOp::Constant(42.0);
            if extra_instruction {
                replacement.expressions.extend([
                    ExprOp::Constant(3.0),
                    ExprOp::Binary(crate::engine::Binary::Add),
                ]);
                replacement.expression_starts = vec![0, 1, 0];
                replacement.initial.push(5.0);
                replacement.initial_values.push(None);
                replacement.local_count = 2;
                replacement
                    .ops
                    .insert(2, Op::Change(1, Expr { end: 3 }, 1.0));
            }
            replacement.scripts = vec![Script {
                start: 0,
                hat: "assembly-replacement-test".into(),
                actor: 0,
                event: ScriptEvent::Start,
            }];
            engine.program = replacement;
            engine.start();
            assert_eq!(engine.assembly_profile(), before);
            assert_eq!(engine.execution_backend(), ExecutionBackend::Assembly);

            let state = engine.assembly.as_ref().unwrap();
            assert_eq!(state.plan.instructions.len(), engine.program.ops.len());
            assert_eq!(state.required_globals, engine.program.initial.len());
            assert_eq!(state.required_locals, engine.program.local_count);
            assert_eq!(state.stack.len(), if extra_instruction { 2 } else { 1 });
            let direct_ops = if extra_instruction { 3 } else { 2 };
            assert_eq!(engine.assembly_try(0, 0, direct_ops), Some(direct_ops));
            assert_eq!(engine.slots[0], 42.0);
            assert_eq!(engine.tasks[0].locals[0], 42.0);
            if extra_instruction {
                assert_eq!(engine.slots[1], 50.0);
            }
            let after = engine.assembly_profile();
            assert_eq!(
                after["direct_ops"].as_u64().unwrap(),
                before["direct_ops"].as_u64().unwrap() + direct_ops as u64
            );
            assert_eq!(after["slow_ops"], before["slow_ops"]);
            assert_eq!(after["fallbacks"], before["fallbacks"]);
        }
    }

    #[test]
    fn profiling_a_new_program_pc_tolerates_the_previous_shorter_plan() {
        let mut engine = engine_with_task();
        engine
            .set_execution_backend(ExecutionBackend::Assembly)
            .unwrap();
        engine.enable_assembly_profile();
        let pc = engine.program.ops.len();
        engine.program.ops.push(Op::Halt);
        engine.assembly_record_slow(pc);
        let profile = engine.assembly_profile();
        assert_eq!(profile["slow_ops"], 1);
        assert_eq!(profile["fallbacks"]["host-operation/Halt"], 1);
    }

    #[test]
    fn invalid_task_or_pc_does_not_enter_native_code() {
        let mut engine = engine_with_task();
        engine
            .set_execution_backend(ExecutionBackend::Assembly)
            .unwrap();
        assert_eq!(engine.assembly_try(usize::MAX, 0, 1), None);
        assert_eq!(engine.assembly_try(0, usize::MAX, 1), None);
        assert_eq!(engine.assembly_try(0, 0, 0), None);
        assert_not_entered(&engine);
    }
}
