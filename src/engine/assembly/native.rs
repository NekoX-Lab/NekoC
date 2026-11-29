//! SSE2 implementation of the fixed-layout numeric interpreter.
//!
//! The assembly is a leaf: it never calls back into Rust, allocates, or retains
//! pointers after returning. Only the boundary structs in `abi` are inspected.

use super::abi::{Context, Expression, Instruction, exit, expression, statement};
use std::mem::{offset_of, size_of};

// The jump table is indexed by these deliberately contiguous ABI opcodes.
const _: () = {
    assert!(
        statement::SLOW == 0
            && statement::SET_GLOBAL == 1
            && statement::CHANGE_GLOBAL == 2
            && statement::SET_LOCAL == 3
            && statement::CHANGE_LOCAL == 4
            && statement::JUMP == 5
            && statement::BRANCH == 6
            && statement::COUNT == 7
    );
    let kinds = [
        expression::CONSTANT,
        expression::GLOBAL,
        expression::LOCAL,
        expression::ADD,
        expression::SUB,
        expression::MUL,
        expression::DIV,
        expression::EQ,
        expression::NE,
        expression::LT,
        expression::LE,
        expression::GT,
        expression::GE,
        expression::AND,
        expression::OR,
        expression::NEG,
        expression::NOT,
        expression::ABS,
        expression::SQRT,
        expression::TRUTH,
    ];
    let mut index = 0;
    while index < kinds.len() {
        assert!(kinds[index] == index as u64);
        index += 1;
    }
};

core::arch::global_asm!(
    include_str!("x86_64.S"),
    windows = const cfg!(target_os = "windows") as usize,
    context_instructions = const offset_of!(Context, instructions),
    context_expressions = const offset_of!(Context, expressions),
    context_globals = const offset_of!(Context, globals),
    context_locals = const offset_of!(Context, locals),
    context_stack = const offset_of!(Context, stack),
    context_pc = const offset_of!(Context, pc),
    context_end = const offset_of!(Context, end),
    context_fuel = const offset_of!(Context, fuel),
    context_executed = const offset_of!(Context, executed),
    context_expression_ops = const offset_of!(Context, expression_ops),
    context_counts = const offset_of!(Context, counts),
    context_exit = const offset_of!(Context, exit),
    instruction_size = const size_of::<Instruction>(),
    instruction_kind = const offset_of!(Instruction, kind),
    instruction_start = const offset_of!(Instruction, expression_start),
    instruction_end = const offset_of!(Instruction, expression_end),
    instruction_target = const offset_of!(Instruction, target),
    instruction_factor = const offset_of!(Instruction, factor),
    expression_size = const size_of::<Expression>(),
    expression_kind = const offset_of!(Expression, kind),
    expression_payload = const offset_of!(Expression, payload),
    last_statement = const statement::BRANCH,
    last_expression = const expression::TRUTH,
    region_end = const exit::REGION_END,
    fuel = const exit::FUEL,
    control = const exit::CONTROL,
    unsupported = const exit::UNSUPPORTED,
);

unsafe extern "C" {
    fn nekoc_assembly_run(context: *mut Context);
}

/// Execute a validated, bounded numeric instruction window.
///
/// # Safety
/// All pointers must remain valid for the complete run. Instructions and postfix
/// expressions must be validated, including indexes and stack depths; writable
/// arrays and counters must not alias the instruction tables or context. No Rust
/// references to mutated elements may be used during the call.
pub(super) unsafe fn run(context: &mut Context) {
    // SAFETY: the caller establishes the fixed-layout interpreter contract.
    unsafe { nekoc_assembly_run(context) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn execute(
        instructions: &[Instruction],
        expressions: &[Expression],
        globals: &mut [f64],
        locals: &mut [f64],
        pc: usize,
        end: usize,
        fuel: usize,
    ) -> (Context, [u64; statement::COUNT]) {
        let mut stack = vec![0.0; expressions.len().max(1)];
        let mut counts = [0; statement::COUNT];
        let mut context = Context {
            instructions: instructions.as_ptr(),
            expressions: expressions.as_ptr(),
            globals: globals.as_mut_ptr(),
            locals: locals.as_mut_ptr(),
            stack: stack.as_mut_ptr(),
            pc,
            end,
            fuel,
            executed: 0,
            expression_ops: 0,
            counts: counts.as_mut_ptr(),
            exit: usize::MAX,
        };
        // SAFETY: every test constructs in-range tables and reserves more than
        // enough postfix stack space. The returned pointers are never used.
        unsafe { run(&mut context) };
        (context, counts)
    }

    fn constant(value: f64) -> Expression {
        Expression {
            kind: expression::CONSTANT,
            payload: value.to_bits(),
        }
    }

    fn truth(value: f64) -> bool {
        value != 0.0 && !value.is_nan()
    }

    fn equal_float(actual: f64, expected: f64, label: &str) {
        if expected.is_nan() {
            assert!(actual.is_nan(), "{label}: {actual:?} != NaN");
        } else {
            assert_eq!(actual.to_bits(), expected.to_bits(), "{label}");
        }
    }

    #[test]
    fn postfix_sse2_matches_rust_including_nonfinite_and_signed_zero() {
        let values = [
            0.0,
            -0.0,
            1.0,
            -1.0,
            f64::MIN_POSITIVE,
            f64::from_bits(1),
            f64::MAX,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NAN,
            f64::from_bits(0xfff8_0000_0000_0123),
        ];
        for left in values {
            for right in values {
                let expected = [
                    left + right,
                    left - right,
                    left * right,
                    left / right,
                    (left == right) as u8 as f64,
                    (left != right) as u8 as f64,
                    (left < right) as u8 as f64,
                    (left <= right) as u8 as f64,
                    (left > right) as u8 as f64,
                    (left >= right) as u8 as f64,
                    (truth(left) && truth(right)) as u8 as f64,
                    (truth(left) || truth(right)) as u8 as f64,
                ];
                for (index, expected) in expected.into_iter().enumerate() {
                    let kind = expression::ADD + index as u64;
                    let expressions = [
                        constant(left),
                        constant(right),
                        Expression { kind, payload: 0 },
                    ];
                    let instructions = [Instruction {
                        kind: statement::SET_GLOBAL,
                        expression_end: expressions.len(),
                        ..Instruction::default()
                    }];
                    let mut globals = [123.0];
                    let (context, counts) =
                        execute(&instructions, &expressions, &mut globals, &mut [], 0, 1, 10);
                    equal_float(
                        globals[0],
                        expected,
                        &format!("binary {kind}: {left:?}, {right:?}"),
                    );
                    assert_eq!(
                        (
                            context.pc,
                            context.fuel,
                            context.executed,
                            context.expression_ops,
                            context.exit
                        ),
                        (1, 9, 1, 3, exit::REGION_END)
                    );
                    assert_eq!(counts, [0, 1, 0, 0, 0, 0, 0]);
                }
            }
            let expected = [
                -left,
                (!truth(left)) as u8 as f64,
                left.abs(),
                left.sqrt(),
                truth(left) as u8 as f64,
            ];
            for (index, expected) in expected.into_iter().enumerate() {
                let kind = expression::NEG + index as u64;
                let expressions = [constant(left), Expression { kind, payload: 0 }];
                let instructions = [Instruction {
                    kind: statement::SET_GLOBAL,
                    expression_end: 2,
                    ..Instruction::default()
                }];
                let mut globals = [123.0];
                let (context, _) =
                    execute(&instructions, &expressions, &mut globals, &mut [], 0, 1, 1);
                equal_float(globals[0], expected, &format!("unary {kind}: {left:?}"));
                assert_eq!(context.expression_ops, 2);
                if matches!(kind, expression::NEG | expression::ABS) {
                    assert_eq!(globals[0].to_bits(), expected.to_bits(), "NaN sign/payload");
                }
            }
        }
    }

    #[test]
    fn statements_preserve_operand_order_bounds_and_counts() {
        let expressions = [
            constant(2.0),
            Expression {
                kind: expression::GLOBAL,
                payload: 0,
            },
            constant(3.0),
            Expression {
                kind: expression::MUL,
                payload: 0,
            },
            Expression {
                kind: expression::LOCAL,
                payload: 0,
            },
        ];
        let instructions = [
            Instruction {
                kind: statement::SET_GLOBAL,
                expression_end: 1,
                ..Instruction::default()
            },
            Instruction {
                kind: statement::SET_LOCAL,
                expression_start: 1,
                expression_end: 4,
                ..Instruction::default()
            },
            Instruction {
                kind: statement::CHANGE_GLOBAL,
                expression_start: 4,
                expression_end: 5,
                factor: -0.5,
                ..Instruction::default()
            },
            Instruction {
                kind: statement::CHANGE_LOCAL,
                expression_end: 1,
                factor: 4.0,
                ..Instruction::default()
            },
        ];
        let mut globals = [99.0];
        let mut locals = [99.0];
        let (context, counts) = execute(
            &instructions,
            &expressions,
            &mut globals,
            &mut locals,
            0,
            4,
            4,
        );
        assert_eq!(globals, [-1.0]);
        assert_eq!(locals, [14.0]);
        assert_eq!(
            (
                context.pc,
                context.fuel,
                context.executed,
                context.expression_ops,
                context.exit
            ),
            (4, 0, 4, 6, exit::REGION_END)
        );
        assert_eq!(counts, [0, 1, 1, 1, 1, 0, 0]);

        let (context, counts) = execute(
            &instructions,
            &expressions,
            &mut globals,
            &mut locals,
            1,
            4,
            0,
        );
        assert_eq!(
            (
                context.pc,
                context.executed,
                context.expression_ops,
                context.exit
            ),
            (1, 0, 0, exit::FUEL)
        );
        assert_eq!(counts, [0; statement::COUNT]);
        let (context, _) = execute(
            &instructions,
            &expressions,
            &mut globals,
            &mut locals,
            1,
            2,
            10,
        );
        assert_eq!(
            (context.pc, context.executed, context.exit),
            (2, 1, exit::REGION_END)
        );

        // (old + expression) * factor, or fused/reassociated math, differs here.
        let mut globals = [1.0];
        let expressions = [constant(f64::MAX)];
        let instructions = [Instruction {
            kind: statement::CHANGE_GLOBAL,
            expression_end: 1,
            factor: 0.0,
            ..Instruction::default()
        }];
        execute(&instructions, &expressions, &mut globals, &mut [], 0, 1, 1);
        assert_eq!(globals, [1.0]);
    }

    #[test]
    fn control_and_unsupported_exits_are_exact() {
        for value in [0.0, -0.0, f64::NAN, 1.0, -1.0, f64::INFINITY] {
            let instructions = [Instruction {
                kind: statement::BRANCH,
                expression_end: 1,
                target: 99,
                ..Instruction::default()
            }];
            let (context, counts) =
                execute(&instructions, &[constant(value)], &mut [], &mut [], 0, 1, 8);
            assert_eq!(
                (
                    context.pc,
                    context.fuel,
                    context.executed,
                    context.expression_ops,
                    context.exit
                ),
                (if truth(value) { 1 } else { 99 }, 7, 1, 1, exit::CONTROL)
            );
            assert_eq!(counts[statement::BRANCH as usize], 1);
        }
        let instructions = [Instruction {
            kind: statement::JUMP,
            target: 0,
            ..Instruction::default()
        }];
        let (context, counts) = execute(&instructions, &[], &mut [], &mut [], 0, 1, 8);
        assert_eq!(
            (
                context.pc,
                context.executed,
                context.expression_ops,
                context.exit
            ),
            (0, 1, 0, exit::CONTROL)
        );
        assert_eq!(counts[statement::JUMP as usize], 1);
        for kind in [statement::SLOW, 7, u64::MAX] {
            let instructions = [Instruction {
                kind,
                ..Instruction::default()
            }];
            let (context, counts) = execute(&instructions, &[], &mut [], &mut [], 0, 1, 8);
            assert_eq!(
                (
                    context.pc,
                    context.fuel,
                    context.executed,
                    context.expression_ops,
                    context.exit
                ),
                (0, 8, 0, 0, exit::UNSUPPORTED)
            );
            assert_eq!(counts, [0; statement::COUNT]);
        }
        let (context, _) = execute(&[], &[], &mut [], &mut [], 5, 0, 0);
        assert_eq!((context.pc, context.exit), (5, exit::REGION_END));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn preserves_windows_rsi_rdi_and_full_nonvolatile_xmm_registers() {
        let instructions = [Instruction {
            kind: statement::SET_GLOBAL,
            expression_end: 1,
            ..Instruction::default()
        }];
        let expressions = [constant(42.0)];
        let mut globals = [0.0];
        let mut stack = [0.0];
        let mut counts = [0; statement::COUNT];
        let mut context = Context {
            instructions: instructions.as_ptr(),
            expressions: expressions.as_ptr(),
            globals: globals.as_mut_ptr(),
            locals: std::ptr::null_mut(),
            stack: stack.as_mut_ptr(),
            pc: 0,
            end: 1,
            fuel: 1,
            executed: 0,
            expression_ops: 0,
            counts: counts.as_mut_ptr(),
            exit: usize::MAX,
        };
        // Distinct low/high lanes detect partial preservation and register swaps.
        let patterns: [[u64; 2]; 10] = std::array::from_fn(|index| {
            [
                0x0123_4567_89ab_cdef ^ index as u64,
                0xfedc_ba98_7654_3210 ^ ((index as u64) << 32),
            ]
        });
        let damaged: usize;
        // SAFETY: save and restore every nonvolatile register altered by this
        // block. The 208-byte frame reserves shadow space, ten XMM saves and
        // the pattern pointer, and keeps the stack aligned for the native call.
        // Both inputs and the Context buffers remain live for the entire block.
        unsafe {
            core::arch::asm!(
                "push rsi",
                "push rdi",
                "sub rsp,208",
                "mov qword ptr [rsp+192],r8",
                "movdqu xmmword ptr [rsp+32],xmm6",
                "movdqu xmmword ptr [rsp+48],xmm7",
                "movdqu xmmword ptr [rsp+64],xmm8",
                "movdqu xmmword ptr [rsp+80],xmm9",
                "movdqu xmmword ptr [rsp+96],xmm10",
                "movdqu xmmword ptr [rsp+112],xmm11",
                "movdqu xmmword ptr [rsp+128],xmm12",
                "movdqu xmmword ptr [rsp+144],xmm13",
                "movdqu xmmword ptr [rsp+160],xmm14",
                "movdqu xmmword ptr [rsp+176],xmm15",
                "movdqu xmm6,xmmword ptr [r8+0]",
                "movdqu xmm7,xmmword ptr [r8+16]",
                "movdqu xmm8,xmmword ptr [r8+32]",
                "movdqu xmm9,xmmword ptr [r8+48]",
                "movdqu xmm10,xmmword ptr [r8+64]",
                "movdqu xmm11,xmmword ptr [r8+80]",
                "movdqu xmm12,xmmword ptr [r8+96]",
                "movdqu xmm13,xmmword ptr [r8+112]",
                "movdqu xmm14,xmmword ptr [r8+128]",
                "movdqu xmm15,xmmword ptr [r8+144]",
                "mov rsi,0x12345",
                "mov rdi,0x6789a",
                "call {entry}",
                "mov r8,qword ptr [rsp+192]",
                "xor eax,eax",
                "cmp rsi,0x12345",
                "jne 2f",
                "cmp rdi,0x6789a",
                "jne 2f",
                "movdqu xmm0,xmmword ptr [r8+0]",
                "pcmpeqb xmm0,xmm6",
                "pmovmskb edx,xmm0",
                "cmp edx,65535",
                "jne 2f",
                "movdqu xmm0,xmmword ptr [r8+16]",
                "pcmpeqb xmm0,xmm7",
                "pmovmskb edx,xmm0",
                "cmp edx,65535",
                "jne 2f",
                "movdqu xmm0,xmmword ptr [r8+32]",
                "pcmpeqb xmm0,xmm8",
                "pmovmskb edx,xmm0",
                "cmp edx,65535",
                "jne 2f",
                "movdqu xmm0,xmmword ptr [r8+48]",
                "pcmpeqb xmm0,xmm9",
                "pmovmskb edx,xmm0",
                "cmp edx,65535",
                "jne 2f",
                "movdqu xmm0,xmmword ptr [r8+64]",
                "pcmpeqb xmm0,xmm10",
                "pmovmskb edx,xmm0",
                "cmp edx,65535",
                "jne 2f",
                "movdqu xmm0,xmmword ptr [r8+80]",
                "pcmpeqb xmm0,xmm11",
                "pmovmskb edx,xmm0",
                "cmp edx,65535",
                "jne 2f",
                "movdqu xmm0,xmmword ptr [r8+96]",
                "pcmpeqb xmm0,xmm12",
                "pmovmskb edx,xmm0",
                "cmp edx,65535",
                "jne 2f",
                "movdqu xmm0,xmmword ptr [r8+112]",
                "pcmpeqb xmm0,xmm13",
                "pmovmskb edx,xmm0",
                "cmp edx,65535",
                "jne 2f",
                "movdqu xmm0,xmmword ptr [r8+128]",
                "pcmpeqb xmm0,xmm14",
                "pmovmskb edx,xmm0",
                "cmp edx,65535",
                "jne 2f",
                "movdqu xmm0,xmmword ptr [r8+144]",
                "pcmpeqb xmm0,xmm15",
                "pmovmskb edx,xmm0",
                "cmp edx,65535",
                "jne 2f",
                "jmp 3f",
                "2:",
                "mov eax,1",
                "3:",
                "movdqu xmm6,xmmword ptr [rsp+32]",
                "movdqu xmm7,xmmword ptr [rsp+48]",
                "movdqu xmm8,xmmword ptr [rsp+64]",
                "movdqu xmm9,xmmword ptr [rsp+80]",
                "movdqu xmm10,xmmword ptr [rsp+96]",
                "movdqu xmm11,xmmword ptr [rsp+112]",
                "movdqu xmm12,xmmword ptr [rsp+128]",
                "movdqu xmm13,xmmword ptr [rsp+144]",
                "movdqu xmm14,xmmword ptr [rsp+160]",
                "movdqu xmm15,xmmword ptr [rsp+176]",
                "add rsp,208",
                "pop rdi",
                "pop rsi",
                entry = sym nekoc_assembly_run,
                in("rcx") &mut context,
                in("r8") patterns.as_ptr(),
                lateout("rax") damaged,
                clobber_abi("C"),
            );
        }
        assert_eq!(damaged, 0);
        assert_eq!(globals, [42.0]);
        assert_eq!((context.executed, context.expression_ops), (1, 1));
    }

    #[test]
    fn preserves_callee_saved_registers() {
        let instructions = [Instruction {
            kind: statement::SET_GLOBAL,
            expression_end: 1,
            ..Instruction::default()
        }];
        let expressions = [constant(42.0)];
        let mut globals = [0.0];
        let mut stack = [0.0];
        let mut counts = [0; statement::COUNT];
        let mut context = Context {
            instructions: instructions.as_ptr(),
            expressions: expressions.as_ptr(),
            globals: globals.as_mut_ptr(),
            locals: std::ptr::null_mut(),
            stack: stack.as_mut_ptr(),
            pc: 0,
            end: 1,
            fuel: 1,
            executed: 0,
            expression_ops: 0,
            counts: counts.as_mut_ptr(),
            exit: usize::MAX,
        };
        let damaged: usize;
        macro_rules! check_registers {
            ($argument:tt) => {
                // SAFETY: restore every register we seed before leaving this
                // block; reserve the Win64 shadow space and keep call alignment.
                // Context contains valid, live arrays for this one instruction.
                unsafe {
                    core::arch::asm!(
                        "push rbx",
                        "push r12",
                        "push r13",
                        "push r14",
                        "push r15",
                        "sub rsp,40",
                        "mov rbx,11",
                        "mov r12,12",
                        "mov r13,13",
                        "mov r14,14",
                        "mov r15,15",
                        "call {entry}",
                        "xor eax,eax",
                        "cmp rbx,11",
                        "jne 2f",
                        "cmp r12,12",
                        "jne 2f",
                        "cmp r13,13",
                        "jne 2f",
                        "cmp r14,14",
                        "jne 2f",
                        "cmp r15,15",
                        "jne 2f",
                        "jmp 3f",
                        "2:",
                        "mov eax,1",
                        "3:",
                        "add rsp,40",
                        "pop r15",
                        "pop r14",
                        "pop r13",
                        "pop r12",
                        "pop rbx",
                        entry = sym nekoc_assembly_run,
                        in($argument) &mut context,
                        lateout("rax") damaged,
                        clobber_abi("C"),
                    );
                }
            };
        }
        #[cfg(target_os = "windows")]
        check_registers!("rcx");
        #[cfg(target_os = "linux")]
        check_registers!("rdi");
        assert_eq!(damaged, 0);
        assert_eq!(globals, [42.0]);
        assert_eq!((context.executed, context.expression_ops), (1, 1));
    }
}
