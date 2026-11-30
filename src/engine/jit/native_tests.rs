use super::super::{CallFrame, Program, RangeState, Script, ScriptEvent};
use super::*;

#[test]
fn native_context_offsets_match_both_diagnostic_and_normal_builds() {
    assert_eq!(
        std::mem::offset_of!(NativeContext, slots),
        OFF_SLOTS as usize
    );
    assert_eq!(
        std::mem::offset_of!(NativeContext, locals),
        OFF_LOCALS as usize
    );
    assert_eq!(
        std::mem::offset_of!(NativeContext, values),
        OFF_VALUES as usize
    );
    assert_eq!(
        std::mem::offset_of!(NativeContext, local_values),
        OFF_LOCAL_VALUES as usize
    );
    assert_eq!(std::mem::offset_of!(NativeContext, fuel), OFF_FUEL as usize);
}

fn engine(ops: Vec<Op>) -> Engine {
    let project = crate::studio::document::Document::blank().value().clone();
    let mut program = Program::compile(&project).unwrap();
    program.initial = vec![0.0; 3];
    program.initial_values = vec![None; 3];
    program.local_count = 1;
    program.values = vec![ValueExpr::Constant(0), ValueExpr::Global(0)];
    program.constants = vec![Cell::Number(2.0)];
    program.expressions = vec![ExprOp::Constant(1.0)];
    program.expression_starts = vec![0];
    program.sources = vec!["native-test".into(); ops.len()];
    program.ops = ops;
    program.scripts = vec![Script {
        hat: "test".into(),
        actor: 1,
        event: ScriptEvent::Start,
        start: 0,
    }];
    let mut engine = Engine::new(program);
    engine.start();
    engine.current_task = 0;
    engine.enable_jit_profile();
    engine
}

fn scratch_regions() -> Vec<Op> {
    vec![
        Op::Set(0, Expr { end: 1 }),
        Op::Halt,
        Op::SetLocal(0, Expr { end: 1 }),
        Op::Halt,
        Op::Change(1, Expr { end: 1 }, 1.0),
        Op::Jump(4),
    ]
}

mod signature_reuse {
    use super::*;
    use cranelift_codegen::ir::{ArgumentPurpose, InstructionData, Opcode, SigRef, ValueDef};

    #[derive(Clone, Copy)]
    struct HelperCall<'a> {
        address: usize,
        params: &'a [types::Type],
        ret: Option<types::Type>,
        conv: CallConv,
        effectful: bool,
    }

    fn signature(params: &[types::Type], ret: Option<types::Type>, conv: CallConv) -> Signature {
        let mut sig = Signature::new(conv);
        sig.params.extend(params.iter().copied().map(AbiParam::new));
        sig.returns.extend(ret.map(AbiParam::new));
        sig
    }

    // Emit the real Gen call path. Synthetic addresses allow different ABIs in
    // IR-only tests; these functions are verified, never compiled or executed.
    fn emit_calls(
        context: &mut cranelift_codegen::Context,
        frontend: &mut FunctionBuilderContext,
        engine: &Engine,
        seeds: &[Signature],
        calls: &[HelperCall<'_>],
    ) -> Vec<SigRef> {
        context.func.signature.clear(CallConv::SystemV);
        let mut builder = FunctionBuilder::new(&mut context.func, frontend);
        for sig in seeds {
            builder.import_signature(sig.clone());
        }
        let entry = builder.create_block();
        builder.switch_to_block(entry);
        let pointer = builder.ins().iconst(types::I64, 0);
        let number = builder.ins().f64const(0.0);
        let empty = BTreeSet::new();
        let mut refs = Vec::new();
        {
            let mut generator = Gen {
                b: &mut builder,
                engine,
                ctx: pointer,
                conv: CallConv::SystemV,
                native_floor: false,
                slots: pointer,
                locals: pointer,
                boxed_slots: &empty,
                boxed_locals: &empty,
                values: pointer,
                local_values: pointer,
                none: 0,
                returns: &[],
                actor_numbers: Vec::new(),
                unboxed_slots: Vec::new(),
            };
            for call in calls {
                generator.conv = call.conv;
                generator.actor_numbers.push(((0, 0), number));
                generator.unboxed_slots.push((false, 0));
                let args: Vec<_> = call
                    .params
                    .iter()
                    .map(|&ty| match ty {
                        types::F64 => generator.b.ins().f64const(1.5),
                        types::I64 => generator.b.ins().iconst(types::I64, 7),
                        _ => panic!("unsupported test argument: {ty}"),
                    })
                    .collect();
                let result = if call.effectful {
                    generator.call(call.address, call.params, call.ret, &args)
                } else {
                    generator.call_actor_readonly(call.address, call.params, call.ret, &args)
                };
                assert_eq!(generator.actor_numbers.is_empty(), call.effectful);
                assert_eq!(generator.unboxed_slots.is_empty(), call.effectful);
                generator.invalidate_guards();
                let inst = generator.b.func.layout.last_inst(entry).unwrap();
                let sig_ref = generator.b.func.dfg.call_signature(inst).unwrap();
                assert_eq!(
                    generator.b.func.dfg.signatures[sig_ref],
                    signature(call.params, call.ret, call.conv)
                );
                assert_eq!(
                    result.map(|value| generator.b.func.dfg.value_type(value)),
                    call.ret
                );
                let InstructionData::CallIndirect { args: actual, .. } =
                    &generator.b.func.dfg.insts[inst]
                else {
                    panic!("expected indirect call");
                };
                let actual = actual.as_slice(&generator.b.func.dfg.value_lists);
                assert_eq!(&actual[1..], args.as_slice());
                let ValueDef::Result(callee, _) = generator.b.func.dfg.value_def(actual[0]) else {
                    panic!("expected callee constant");
                };
                assert!(
                    matches!(generator.b.func.dfg.insts[callee], InstructionData::UnaryImm { opcode: Opcode::Iconst, imm } if imm.bits() == call.address as i64)
                );
                refs.push(sig_ref);
            }
            generator.b.ins().return_(&[]);
        }
        builder.seal_all_blocks();
        builder.finalize();
        let actual_calls = context
            .func
            .layout
            .blocks()
            .flat_map(|block| context.func.layout.block_insts(block))
            .filter(|&inst| context.func.dfg.insts[inst].opcode() == Opcode::CallIndirect)
            .count();
        assert_eq!(actual_calls, calls.len());
        cranelift_codegen::verify_function(
            &context.func,
            &settings::Flags::new(settings::builder()),
        )
        .unwrap();
        refs
    }

    #[test]
    fn gen_calls_reuse_complete_signatures_and_preserve_each_call() {
        let e = engine(vec![Op::Halt]);
        let normal = HelperCall {
            address: 0x1000,
            params: &[types::F64],
            ret: Some(types::F64),
            conv: CallConv::SystemV,
            effectful: false,
        };
        let calls = [
            normal,
            HelperCall {
                address: 0x2000,
                ..normal
            },
            HelperCall {
                params: &[types::I64],
                ..normal
            },
            HelperCall {
                params: &[types::I64, types::F64],
                ..normal
            },
            HelperCall {
                params: &[types::F64, types::I64],
                ..normal
            },
            HelperCall {
                params: &[types::I64],
                ret: None,
                ..normal
            },
            HelperCall {
                params: &[types::I64],
                ret: Some(types::I64),
                ..normal
            },
            HelperCall {
                params: &[],
                ret: None,
                ..normal
            },
            HelperCall {
                params: &[],
                ..normal
            },
            HelperCall {
                params: &[types::I64],
                conv: CallConv::Fast,
                ..normal
            },
            HelperCall {
                params: &[types::I64],
                effectful: true,
                ..normal
            },
        ];
        let mut context = cranelift_codegen::Context::new();
        let refs = emit_calls(
            &mut context,
            &mut FunctionBuilderContext::new(),
            &e,
            &[],
            &calls,
        );
        assert_eq!(context.func.dfg.signatures.len(), 9);
        assert_eq!(refs.len(), calls.len());
        assert_eq!(refs[0], refs[1], "callee address is not part of the ABI");
        assert_eq!(
            refs[2], refs[10],
            "effectful calls still share ABI after invalidating guards"
        );
        for (a, b) in [(0, 2), (3, 4), (2, 5), (2, 6), (7, 8), (2, 9)] {
            assert_ne!(refs[a], refs[b]);
        }
    }

    #[test]
    fn gen_calls_reject_preimported_abi_flags_and_return_shape() {
        let e = engine(vec![Op::Halt]);
        let base = signature(&[types::I64], Some(types::I64), CallConv::SystemV);
        let mut seeds = Vec::new();
        for param in [
            AbiParam::new(types::I64).uext(),
            AbiParam::new(types::I64).sext(),
            AbiParam::special(types::I64, ArgumentPurpose::VMContext),
        ] {
            let mut sig = base.clone();
            sig.params[0] = param;
            seeds.push(sig);
        }
        for ret in [
            AbiParam::new(types::I64).uext(),
            AbiParam::new(types::I64).sext(),
            AbiParam::special(types::I64, ArgumentPurpose::VMContext),
        ] {
            let mut sig = base.clone();
            sig.returns[0] = ret;
            seeds.push(sig);
        }
        let mut different_conv = base.clone();
        different_conv.call_conv = CallConv::Fast;
        seeds.push(different_conv);
        let mut multi_return = base.clone();
        multi_return.returns.push(AbiParam::new(types::I64));
        seeds.push(multi_return);
        for purpose in [
            ArgumentPurpose::StructReturn,
            ArgumentPurpose::StructArgument(8),
            ArgumentPurpose::StructArgument(16),
        ] {
            let mut sig = signature(&[types::I64], None, CallConv::SystemV);
            sig.params[0] = AbiParam::special(types::I64, purpose);
            seeds.push(sig);
        }
        assert_ne!(seeds[seeds.len() - 2], seeds[seeds.len() - 1]);
        let normal = HelperCall {
            address: 0x1000,
            params: &[types::I64],
            ret: Some(types::I64),
            conv: CallConv::SystemV,
            effectful: false,
        };
        let void = HelperCall {
            ret: None,
            ..normal
        };
        let mut context = cranelift_codegen::Context::new();
        let refs = emit_calls(
            &mut context,
            &mut FunctionBuilderContext::new(),
            &e,
            &seeds,
            &[normal, void, normal, void],
        );
        assert_eq!(context.func.dfg.signatures.len(), seeds.len() + 2);
        assert_eq!(refs[0], refs[2]);
        assert_eq!(refs[1], refs[3]);
        assert_ne!(refs[0], refs[1]);
        for sig_ref in refs {
            assert!(!seeds.contains(&context.func.dfg.signatures[sig_ref]));
        }
    }

    #[test]
    fn gen_signature_reuse_only_reads_the_current_function_after_clear() {
        let e = engine(vec![Op::Halt]);
        let call = HelperCall {
            address: 0x1000,
            params: &[types::F64],
            ret: Some(types::F64),
            conv: CallConv::SystemV,
            effectful: false,
        };
        let mut context = cranelift_codegen::Context::new();
        let mut frontend = FunctionBuilderContext::new();
        {
            let refs = emit_calls(&mut context, &mut frontend, &e, &[], &[call, call]);
            assert_eq!(refs[0], refs[1]);
            assert_eq!(context.func.dfg.signatures.len(), 1);
        }
        context.clear();
        // Reoccupy the old sig0 with an incompatible ABI. A stale side cache
        // would now return an in-range entity of the wrong type.
        let seeds = [signature(&[types::I64], None, CallConv::SystemV)];
        let refs = emit_calls(&mut context, &mut frontend, &e, &seeds, &[call, call]);
        assert_eq!(refs[0], refs[1]);
        assert_eq!(context.func.dfg.signatures.len(), 2);
        assert_eq!(
            context.func.dfg.signatures[refs[0]],
            signature(call.params, call.ret, call.conv)
        );
        let mut fresh = cranelift_codegen::Context::new();
        emit_calls(
            &mut fresh,
            &mut FunctionBuilderContext::new(),
            &e,
            &seeds,
            &[call, call],
        );
        assert_eq!(
            context.func.display().to_string(),
            fresh.func.display().to_string()
        );
    }

    #[test]
    fn generated_floor_and_ceil_share_abi_and_keep_native_results() {
        let mut e = engine(vec![
            Op::Set(0, Expr { end: 2 }),
            Op::SetLocal(0, Expr { end: 4 }),
            Op::Halt,
        ]);
        e.program.expressions = vec![
            ExprOp::Slot(1),
            ExprOp::Unary(Unary::Floor),
            ExprOp::Slot(1),
            ExprOp::Unary(Unary::Ceil),
        ];
        e.program.expression_starts = vec![0, 0, 2, 2];
        let conv = e
            .jit
            .as_ref()
            .unwrap()
            .module
            .as_ref()
            .unwrap()
            .isa()
            .default_call_conv();
        let built = build_region(&e, 0, conv).unwrap();
        let expected = signature(&[types::F64], Some(types::F64), conv);
        assert_eq!(
            built
                .context
                .func
                .dfg
                .signatures
                .values()
                .filter(|sig| **sig == expected)
                .count(),
            1
        );
        assert_eq!(calls_to(&built, h_floor as *const () as usize), 1);
        assert_eq!(calls_to(&built, h_ceil as *const () as usize), 1);
        e.jit_compile(0);
        for value in [-1.5, -0.0, 0.0, 1.5, f64::INFINITY, f64::NEG_INFINITY] {
            e.slots[1] = value;
            assert_eq!(e.jit_run(0, 0, 1, 2), Some(2));
            assert_eq!(e.slots[0].to_bits(), value.floor().to_bits());
            assert_eq!(e.tasks[0].locals[0].to_bits(), value.ceil().to_bits());
        }
    }
}

const ALL_UNARY: [Unary; 30] = [
    Unary::Neg,
    Unary::Abs,
    Unary::Sqrt,
    Unary::Floor,
    Unary::Ceil,
    Unary::Round,
    Unary::Round2,
    Unary::Sin,
    Unary::Cos,
    Unary::Tan,
    Unary::Asin,
    Unary::Acos,
    Unary::Atan,
    Unary::RSin,
    Unary::RCos,
    Unary::RTan,
    Unary::RAsin,
    Unary::RAcos,
    Unary::RAtan,
    Unary::Not,
    Unary::Ln,
    Unary::Log,
    Unary::Exp,
    Unary::Pow10,
    Unary::Even,
    Unary::Odd,
    Unary::Prime,
    Unary::Whole,
    Unary::Positive,
    Unary::Negative,
];

const UNARY_INPUTS: [f64; 16] = [
    f64::NEG_INFINITY,
    -180.0,
    -90.0,
    -1.0,
    -0.0,
    0.0,
    f64::from_bits(1),
    0.5,
    1.0,
    2.0,
    4.0,
    45.0,
    90.0,
    180.0,
    f64::INFINITY,
    f64::NAN,
];

#[test]
fn static_unary_preserves_every_variant_and_helper_result() {
    for op in ALL_UNARY {
        let static_op = static_unary(op);
        assert_eq!(format!("{static_op:?}"), format!("{op:?}"));
        // A temporary box supplies the old representation, without leaking it.
        let boxed = Box::new(op);
        for value in UNARY_INPUTS {
            let value = std::hint::black_box(value);
            let expected = h_unary(std::hint::black_box(&*boxed as *const Unary as u64), value);
            let actual = h_unary(
                std::hint::black_box(static_op as *const Unary as u64),
                value,
            );
            assert!(
                actual.to_bits() == expected.to_bits() || actual.is_nan() && expected.is_nan(),
                "{op:?}({value:?}): {actual:?} != {expected:?}"
            );
        }
    }
}

#[test]
fn native_unary_regions_keep_static_arguments_after_scratch_reuse() {
    for op in ALL_UNARY {
        let mut e = engine(vec![
            Op::Set(0, Expr { end: 2 }),
            Op::Halt,
            Op::SetLocal(0, Expr { end: 2 }),
            Op::Halt,
        ]);
        e.program.expressions = vec![ExprOp::Slot(1), ExprOp::Unary(op)];
        e.program.expression_starts = vec![0, 0];
        e.jit_compile(0);
        e.jit_compile(2);
        for value in UNARY_INPUTS {
            e.slots[1] = value;
            assert_eq!(e.jit_run(0, 0, 1, 1), Some(1));
            let expected = op.apply(value);
            let actual = e.slots[0];
            assert!(
                actual.to_bits() == expected.to_bits() || actual.is_nan() && expected.is_nan(),
                "{op:?}({value:?}): {actual:?} != {expected:?}"
            );
        }
    }
}

#[test]
fn jit_lifetime_repeated_load_drop_and_disable_preserve_another_engine() {
    let mut survivor = engine(vec![Op::Set(0, Expr { end: 1 }), Op::Halt]);
    survivor.jit_compile(0);
    let code = survivor.jit.as_ref().unwrap().regions[0]
        .as_ref()
        .unwrap()
        .code as usize;
    for iteration in 0..32 {
        let mut temporary = engine(vec![Op::Set(0, Expr { end: 1 }), Op::Halt]);
        if iteration % 4 != 0 {
            temporary.jit_compile(0);
            assert_eq!(temporary.jit_run(0, 0, 1, 1), Some(1));
            assert_eq!(temporary.slots[0], 1.0);
        }
        if iteration % 2 == 0 {
            temporary.disable_jit();
            temporary.disable_jit();
            assert!(temporary.jit.is_none());
            temporary.use_virtual_clock();
            temporary.start();
            temporary
                .advance(0.0, 8, std::time::Duration::ZERO)
                .unwrap();
            assert_eq!(temporary.slots[0], 1.0);
        }
        drop(temporary);
        survivor.start();
        survivor.current_task = 0;
        assert_eq!(survivor.jit_run(0, 0, 1, 1), Some(1));
        assert_eq!(survivor.slots[0], 1.0);
        assert_eq!(
            survivor.jit.as_ref().unwrap().regions[0]
                .as_ref()
                .unwrap()
                .code as usize,
            code
        );
    }
}

#[test]
fn jit_lifetime_reporter_restart_returns_before_reusing_its_module() {
    let mut e = engine(vec![
        Op::AppendList(ListRef::Global(0), 2),
        Op::Set(1, Expr { end: 2 }),
        Op::Halt,
        Op::Restart,
        Op::ReturnValue(0),
    ]);
    e.program.values.push(ValueExpr::CallReturn(0, 0));
    e.program.expressions.push(ExprOp::Constant(99.0));
    e.program.expression_starts.push(1);
    e.program.call_arguments = vec![vec![]];
    e.program.procedure_entries = vec![3];
    e.program.initial_lists = vec![vec![]];
    e.program.list_names = vec!["out".into()];
    e.use_virtual_clock();
    e.start();
    e.current_task = 0;
    e.jit_compile(0);
    let code = e.jit.as_ref().unwrap().regions[0].as_ref().unwrap().code as usize;
    for _ in 0..2 {
        // The reporter sets restart inside a terminal helper. Generated fuel
        // accounting and return still execute before this call completes.
        assert_eq!(e.jit_run(0, 0, 1, 100), Some(1));
        assert!(e.restart);
        assert_eq!(e.tasks[0].pc, 1);
        assert_eq!(e.slots[1], 0.0);
        assert!(matches!(e.lists[0].borrow()[0], Cell::Number(2.0)));
        assert!(e.tasks[0].calls.is_empty());
        assert_eq!(e.reporter_depth, 0);
        assert_eq!(
            e.jit.as_ref().unwrap().regions[0].as_ref().unwrap().code as usize,
            code
        );
        let frame = e
            .advance(1.0 / 60.0, 100, std::time::Duration::ZERO)
            .unwrap();
        e.recycle_lines(frame.lines);
        assert!(!e.restart);
        assert!(e.lists[0].borrow().is_empty());
        assert_eq!(
            e.jit.as_ref().unwrap().regions[0].as_ref().unwrap().code as usize,
            code
        );
        e.current_task = 0;
    }
    e.disable_jit();
    assert!(e.jit.is_none());
    e.disable_jit();
}

#[cfg(windows)]
mod windows_mapping {
    use super::*;

    // Win32 MEMORY_BASIC_INFORMATION, including PartitionId on 64-bit Windows.
    // Kept local to this OS probe instead of adding a production dependency.
    #[repr(C)]
    struct MemoryBasicInformation {
        base_address: *mut std::ffi::c_void,
        allocation_base: *mut std::ffi::c_void,
        allocation_protect: u32,
        #[cfg(target_pointer_width = "64")]
        partition_id: u16,
        region_size: usize,
        state: u32,
        protect: u32,
        kind: u32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        #[link_name = "VirtualQuery"]
        fn virtual_query(
            address: *const std::ffi::c_void,
            information: *mut MemoryBasicInformation,
            length: usize,
        ) -> usize;
    }

    fn state(address: usize) -> u32 {
        let mut information = std::mem::MaybeUninit::<MemoryBasicInformation>::zeroed();
        let size = std::mem::size_of::<MemoryBasicInformation>();
        // SAFETY: the aligned stack buffer has the documented Win32 layout and
        // size. VirtualQuery inspects an address without dereferencing its code.
        let written = unsafe { virtual_query(address as *const _, information.as_mut_ptr(), size) };
        assert_eq!(
            written,
            size,
            "VirtualQuery: {}",
            std::io::Error::last_os_error()
        );
        // SAFETY: the buffer was zeroed and VirtualQuery filled the full struct.
        unsafe { information.assume_init() }.state
    }

    #[test]
    #[ignore = "local OS mapping probe; run alone with --exact --ignored --test-threads=1"]
    fn jit_lifetime_finalized_mappings_are_unmapped_after_owner_teardown() {
        const MEM_COMMIT: u32 = 0x1000;
        const MEM_FREE: u32 = 0x10000;
        let mut survivor = engine(scratch_regions());
        survivor.jit_compile(0);
        let survivor_code = survivor.jit.as_ref().unwrap().regions[0]
            .as_ref()
            .unwrap()
            .code as usize;
        for iteration in 0..16 {
            let mut temporary = engine(scratch_regions());
            for pc in [0, 2, 4] {
                temporary.jit_compile(pc);
            }
            let addresses = [0, 2, 4].map(|pc| {
                temporary.jit.as_ref().unwrap().regions[pc]
                    .as_ref()
                    .unwrap()
                    .code as usize
            });
            for address in &addresses {
                assert_eq!(state(*address), MEM_COMMIT);
            }
            temporary.start();
            temporary.current_task = 0;
            assert_eq!(temporary.jit_run(0, 0, 1, 1), Some(1));
            assert_eq!(temporary.jit_run(0, 2, 1, 1), Some(1));
            assert_eq!(temporary.jit_run(0, 4, 1, 2), Some(2));
            if iteration % 2 == 0 {
                temporary.disable_jit();
            } else {
                drop(temporary);
            }
            // Query immediately: no new JIT allocation may reuse these virtual
            // addresses. Never call or dereference a retired entry.
            for address in addresses {
                assert_eq!(state(address), MEM_FREE);
            }
            assert_eq!(state(survivor_code), MEM_COMMIT);
            survivor.start();
            survivor.current_task = 0;
            assert_eq!(survivor.jit_run(0, 0, 1, 1), Some(1));
            assert_eq!(survivor.slots[0], 1.0);
        }
        survivor.disable_jit();
        assert_eq!(state(survivor_code), MEM_FREE);
    }
}

#[test]
fn compile_scratch_clears_state_and_matches_fresh_region_ir() {
    let mut e = engine(scratch_regions());
    let mut jit = e.jit.take().unwrap();
    let conv = jit.module.as_ref().unwrap().isa().default_call_conv();
    let mut workspace = None;
    for pc in [0, 2, 4, 0] {
        let fresh = build_region(&e, pc, conv).unwrap();
        let analysis = analysis::Analysis::new(&e);
        let result = jit.with_compile_scratch(|_, _, scratch| {
            // Exercise stale ABI shape as well as ordinary empty-after-clear
            // reuse: none of these parameter/return entries may survive.
            scratch.context.func.signature.call_conv = CallConv::Fast;
            scratch.context.func.signature.params.extend([
                AbiParam::new(types::F32),
                AbiParam::new(types::F64),
                AbiParam::new(types::I32),
            ]);
            scratch
                .context
                .func
                .signature
                .returns
                .extend([AbiParam::new(types::F32), AbiParam::new(types::F64)]);
            let actual = build_region_into(
                &e,
                pc,
                conv,
                false,
                &mut scratch.context,
                &mut scratch.frontend,
                &analysis,
            )?;
            assert_eq!(
                scratch.context.func.display().to_string(),
                fresh.context.func.display().to_string()
            );
            assert_eq!(actual.entries, fresh.entries);
            assert_eq!(actual.written_slots, fresh.written_slots);
            assert_eq!(actual.written_locals, fresh.written_locals);
            scratch.context.want_disasm = true;
            Some(())
        });
        assert!(result.is_some());
        let scratch = jit.scratch.as_deref().unwrap();
        let address = scratch as *const CompileScratch;
        assert_eq!(*workspace.get_or_insert(address), address);
        assert_eq!(scratch.context.func.dfg.num_insts(), 0);
        assert_eq!(scratch.context.func.dfg.num_values(), 0);
        assert_eq!(scratch.context.func.dfg.num_blocks(), 0);
        assert!(scratch.context.func.signature.params.is_empty());
        assert!(scratch.context.func.signature.returns.is_empty());
        assert_eq!(scratch.context.func.signature.call_conv, conv);
        assert!(scratch.context.compiled_code().is_none());
        assert!(!scratch.context.want_disasm);
    }
}

#[test]
fn compiled_regions_keep_code_after_scratch_reuse_restart_and_another_engine() {
    let mut e = engine(scratch_regions());
    assert!(e.jit.as_ref().unwrap().scratch.is_none());
    for pc in [0, 2, 4] {
        e.jit_compile(pc);
        assert!(e.jit.as_ref().unwrap().scratch.is_some());
    }
    let code = e.jit.as_ref().unwrap().regions[0].as_ref().unwrap().code as usize;
    let workspace = e.jit.as_ref().unwrap().scratch.as_deref().unwrap() as *const CompileScratch;
    for _ in 0..2 {
        assert_eq!(e.jit_run(0, 0, 1, 1), Some(1));
        assert_eq!(e.slots[0], 1.0);
        assert_eq!(e.jit_run(0, 2, 1, 1), Some(1));
        assert_eq!(e.tasks[0].locals[0], 1.0);
        assert_eq!(e.jit_run(0, 4, 1, 2), Some(2));
        assert_eq!(e.slots[1], 1.0);
        e.start();
        e.current_task = 0;
        assert_eq!(e.slots[0], 0.0);
        assert_eq!(e.slots[1], 0.0);
        assert_eq!(
            e.jit.as_ref().unwrap().regions[0].as_ref().unwrap().code as usize,
            code
        );
        assert_eq!(
            e.jit.as_ref().unwrap().scratch.as_deref().unwrap() as *const CompileScratch,
            workspace
        );
    }
    let mut other = engine(scratch_regions());
    assert!(other.jit.as_ref().unwrap().scratch.is_none());
    other.jit_compile(0);
    assert_ne!(
        other.jit.as_ref().unwrap().scratch.as_deref().unwrap() as *const CompileScratch,
        workspace
    );
    assert_eq!(other.jit_run(0, 0, 1, 1), Some(1));
    assert_eq!(e.slots[0], 0.0);
}

#[test]
fn unsupported_hot_entries_leave_compilation_scratch_untouched() {
    let mut cold = engine(vec![Op::Halt]);
    cold.jit_compile(0);
    assert!(cold.jit.as_ref().unwrap().scratch.is_none());

    let mut warm = engine(scratch_regions());
    warm.jit_compile(0);
    let scratch = warm.jit.as_ref().unwrap().scratch.as_deref().unwrap() as *const CompileScratch;
    warm.jit_compile(1);
    assert_eq!(
        warm.jit.as_ref().unwrap().scratch.as_deref().unwrap() as *const CompileScratch,
        scratch
    );
    assert_eq!(warm.jit_run(0, 0, 1, 1), Some(1));
}

#[test]
fn compile_scratch_reject_and_panic_recover_without_replacing_native_module() {
    let mut e = engine(scratch_regions());
    e.jit_compile(0);
    let code = e.jit.as_ref().unwrap().regions[0].as_ref().unwrap().code as usize;
    for panic in [false, true] {
        let mut jit = e.jit.take().unwrap();
        let module = jit.module.as_ref().unwrap() as *const JITModule;
        let reached_panic = std::cell::Cell::new(false);
        let mut rejected_signature = false;
        let result: Option<()> = jit.with_compile_scratch(|module, _, scratch| {
            // Leave a non-finalized frontend. Reusing only Context would keep
            // stale SSA/block state here, even if its IR were cleared.
            {
                let mut builder =
                    FunctionBuilder::new(&mut scratch.context.func, &mut scratch.frontend);
                builder.create_block();
            }
            if panic {
                reached_panic.set(true);
                panic!("simulated interrupted region build");
            }
            let signature = module.make_signature();
            module
                .declare_function("scratch-rejected-signature", Linkage::Local, &signature)
                .ok()?;
            let mut different = signature;
            different.params.push(AbiParam::new(types::I64));
            rejected_signature = module
                .declare_function("scratch-rejected-signature", Linkage::Local, &different)
                .is_err();
            None
        });
        assert!(result.is_none());
        // These checks must remain outside the recovery catch: an unintended
        // assertion panic must not masquerade as the expected module error.
        assert_eq!(reached_panic.get(), panic);
        assert_eq!(rejected_signature, !panic);
        assert!(jit.scratch.is_none());
        assert_eq!(jit.module.as_ref().unwrap() as *const JITModule, module);
        e.jit = Some(jit);
        e.jit_compile(2);
        assert!(e.jit.as_ref().unwrap().scratch.is_some());
        assert_eq!(
            e.jit.as_ref().unwrap().regions[0].as_ref().unwrap().code as usize,
            code
        );
        assert_eq!(e.jit_run(0, 0, 1, 1), Some(1));
        assert_eq!(e.jit_run(0, 2, 1, 1), Some(1));
        assert_eq!(e.tasks[0].locals[0], 1.0);
    }
}

#[test]
fn oversized_compilation_scratch_is_not_retained_even_after_ir_shrinks() {
    let mut e = engine(scratch_regions());
    let mut jit = e.jit.take().unwrap();
    let result = jit.with_compile_scratch(|module, _, scratch| {
        scratch.context.func.signature = module.make_signature();
        let mut builder = FunctionBuilder::new(&mut scratch.context.func, &mut scratch.frontend);
        let block = builder.create_block();
        builder.switch_to_block(block);
        for value in 0..=SCRATCH_INSTRUCTIONS {
            builder.ins().iconst(types::I64, value as i64);
        }
        builder.ins().return_(&[]);
        builder.seal_all_blocks();
        builder.finalize();
        scratch.small_before_codegen = scratch.within_retention_limits();
        assert!(!scratch.small_before_codegen);
        // A later codegen pass that shrinks IR cannot erase the frontend peak.
        module.clear_context(&mut scratch.context);
        assert!(scratch.within_retention_limits());
        Some(())
    });
    assert!(result.is_some());
    assert!(jit.scratch.is_none());
    e.jit = Some(jit);
    e.jit_compile(0);
    assert!(e.jit.as_ref().unwrap().scratch.is_some());
    assert_eq!(e.jit_run(0, 0, 1, 1), Some(1));
}

#[test]
fn call_return_conversion_arguments_are_native_and_restore_stacks() {
    let mut e = engine(vec![Op::Call(0, 0), Op::Halt, Op::ReturnValue(3)]);
    e.program
        .values
        .extend([ValueExpr::Boolean(0), ValueExpr::Parameter(0)]);
    e.program.call_arguments = vec![vec![2]];
    e.program.procedure_entries = vec![2];
    e.tasks[0].parameters = vec![Cell::Text("caller".into())];
    e.tasks[0].loops = vec![7];
    e.jit_compile(0);
    assert_eq!(e.jit_run(0, 0, 1, 1), Some(1));
    assert_eq!(e.tasks[0].pc, 2);
    assert!(matches!(e.tasks[0].parameters[0], Cell::Bool(true)));
    e.tasks[0].loops.push(9);
    e.tasks[0].ranges.push(RangeState {
        value: 1.0,
        end: 3.0,
        step: 1.0,
    });
    e.jit_compile(2);
    assert_eq!(e.jit_run(0, 2, 1, 1), Some(1));
    assert_eq!(e.tasks[0].pc, 1);
    assert_eq!(e.tasks[0].loops, [7]);
    assert!(e.tasks[0].ranges.is_empty());
    assert!(matches!(e.tasks[0].parameters[0], Cell::Text(_)));
    assert!(matches!(e.tasks[0].returned, Some(Cell::Bool(true))));
    assert_eq!(e.jit_profile()["delegated_ops"], 0);
}

#[test]
fn conversion_purity_traverses_every_descendant() {
    let mut e = engine(vec![Op::Halt]);
    for conversion in [
        ValueExpr::Boolean(0),
        ValueExpr::Encode64(0),
        ValueExpr::Decode64(0),
        ValueExpr::ParseFloat(0),
        ValueExpr::IsNumber(0, true),
        ValueExpr::ParseInt(0, 0),
    ] {
        e.program.values.push(conversion);
        let v = e.program.values.len() - 1;
        assert!(e.jit_pure_value(v));
        e.program.values[0] = ValueExpr::CallReturn(0, 0);
        assert!(!e.jit_pure_value(v));
        e.program.values[0] = ValueExpr::Constant(0);
    }
}

#[test]
fn kitten4_change_guards_keep_typed_fallback_and_following_numeric_writes() {
    for target in [Target::Global(0), Target::Local(0)] {
        let mut e = engine(vec![
            Op::Kitten4Change(target, 0, false),
            Op::SetValue(target, 0),
            Op::Halt,
        ]);
        e.program.semantics = RuntimeSemantics::Kitten4;
        e.jit_compile(0);
        assert_eq!(e.jit_run(0, 0, 1, 2), Some(2));
        assert_eq!(e.jit_profile()["delegated_ops"], 0);
        e.assign(target, Cell::Text("x".into()));
        // Force one-instruction fuel chunk to inspect the typed change alone.
        e.program.ops[1] = Op::Halt;
        e.jit_compile(0);
        assert_eq!(e.jit_run(0, 0, 1, 1), Some(1));
        let cell = match target {
            Target::Global(s) => e.global_value(s),
            Target::Local(s) => e.local_value(s),
        };
        assert!(matches!(cell, Cell::Text(ref s) if &**s == "x2"));
        assert_eq!(e.tasks[0].pc, 1);
    }
}

#[test]
fn guarded_numeric_writes_skip_error_helpers_but_check_throwing_expression_inputs() {
    use cranelift_codegen::ir::{InstructionData, Opcode, ValueDef};

    let error_checks = |built: &BuiltRegion| {
        let f = &built.context.func;
        f.layout
            .blocks()
            .flat_map(|block| f.layout.block_insts(block))
            .filter(|&inst| {
                let InstructionData::CallIndirect { args, .. } = &f.dfg.insts[inst] else {
                    return false;
                };
                let ValueDef::Result(callee, _) = f.dfg.value_def(args.as_slice(&f.dfg.value_lists)[0]) else {
                    return false;
                };
                matches!(f.dfg.insts[callee], InstructionData::UnaryImm { opcode: Opcode::Iconst, imm }
                    if imm.bits() == h_error as *const () as usize as i64)
            })
            .count()
    };
    for target in [Target::Global(2), Target::Local(0)] {
        for change in [None, Some(false), Some(true)] {
            for failing in [false, true] {
                let op = match change {
                    None => Op::SetValue(target, 8),
                    Some(decrease) => Op::Kitten4Change(target, 8, decrease),
                };
                let mut e = engine(vec![op, Op::Halt]);
                e.program.semantics = RuntimeSemantics::Kitten4;
                e.assign(Target::Global(0), Cell::Number(9.0));
                e.assign(Target::Local(0), Cell::Number(7.0));
                e.tasks[0].parameters = vec![Cell::Number(3.0)];
                e.program.values.extend([
                    ValueExpr::Parameter(0),
                    ValueExpr::Local(0),
                    ValueExpr::Number(Expr {
                        end: if failing { 2 } else { 1 },
                    }),
                    ValueExpr::Kitten4Add(0, 1),
                    ValueExpr::Kitten4Arithmetic(2, 3, Binary::K4Mul),
                    ValueExpr::Kitten4Add(4, 6),
                    ValueExpr::Kitten4Arithmetic(5, 7, Binary::K4Div),
                ]);
                if failing {
                    e.program.expressions = vec![
                        ExprOp::Constant(f64::NAN),
                        ExprOp::ListItem(ListRef::Global(0), false),
                    ];
                    e.program.expression_starts = vec![0, 0];
                    e.lists = vec![Default::default()];
                }
                let conv = e
                    .jit
                    .as_ref()
                    .unwrap()
                    .module
                    .as_ref()
                    .unwrap()
                    .isa()
                    .default_call_conv();
                let built = build_region(&e, 0, conv).unwrap();
                assert_eq!(error_checks(&built), usize::from(failing));
                e.jit_compile(0);
                assert_eq!(e.jit_run(0, 0, 1, 1), Some(1));
                assert_eq!(e.tasks[0].pc, 1);
                assert_eq!(e.jit_error.is_some(), failing);
                assert_eq!(e.jit_profile()["delegated_ops"], 0);
                let initial = if matches!(target, Target::Local(_)) {
                    7.0
                } else {
                    0.0
                };
                let expected = if failing {
                    initial
                } else {
                    match change {
                        None => 0.5,
                        Some(false) => initial + 0.5,
                        Some(true) => initial - 0.5,
                    }
                };
                let actual = match target {
                    Target::Global(slot) => e.slots[slot],
                    Target::Local(slot) => e.tasks[0].locals[slot],
                };
                assert_eq!(actual, expected);
                assert!(e.value_error.is_none());
            }
        }
    }
}

#[test]
fn pending_diagnostics_defer_native_numeric_writes_to_the_interpreter() {
    for semantics in [RuntimeSemantics::KnCurrent, RuntimeSemantics::Kitten4] {
        for target in [Target::Global(0), Target::Local(0)] {
            for change in [None, Some(false), Some(true)] {
                let op = match change {
                    None => Op::SetValue(target, 0),
                    Some(decrease) => Op::Kitten4Change(target, 0, decrease),
                };
                let mut e = engine(vec![op, Op::SetValue(Target::Global(1), 0), Op::Halt]);
                e.program.semantics = semantics;
                e.program.sources[0] = "pending-entry".into();
                e.assign(target, Cell::Number(7.0));
                e.value_error = Some("pending-numeric-error".into());
                e.jit_compile(0);
                assert!(e.jit.as_ref().unwrap().regions[0].is_some());
                assert_eq!(e.jit_run(0, 0, 1, 100), None);
                assert_eq!(e.tasks[0].pc, 0);
                assert_eq!(e.jit_profile()["native_ops"], 0);
                assert!(e.value_error.is_some());
                assert!(e.jit_error.is_none());
                // The scheduler still owns the ordinary preincrement. The
                // interpreter consumes the diagnostic at this instruction.
                e.tasks[0].pc = 1;
                let message = e.exec(0, 0, op, 1).unwrap_err().to_string();
                assert!(message.starts_with("pending-numeric-error"), "{message}");
                assert!(message.ends_with("at block pending-entry"), "{message}");
                assert_eq!(e.tasks[0].pc, 1);
                assert!(!e.tasks[0].done);
                assert!(e.value_error.is_none());
                let actual = match target {
                    Target::Global(slot) => e.slots[slot],
                    Target::Local(slot) => e.tasks[0].locals[slot],
                };
                assert_eq!(actual, 7.0);
                assert_eq!(e.slots[1], 0.0);
            }
        }
    }
}

#[test]
fn repeated_numeric_operands_share_one_type_guard_and_keep_typed_fallback() {
    let mut e = engine(vec![Op::SetValue(Target::Global(1), 3), Op::Halt]);
    e.program.semantics = RuntimeSemantics::Kitten4;
    e.program
        .values
        .extend([ValueExpr::Kitten4Add(1, 1), ValueExpr::Kitten4Add(2, 2)]);
    let conv = e
        .jit
        .as_ref()
        .unwrap()
        .module
        .as_ref()
        .unwrap()
        .isa()
        .default_call_conv();
    let built = build_region(&e, 0, conv).unwrap();
    let f = &built.context.func;
    let tags = f
        .layout
        .blocks()
        .flat_map(|block| f.layout.block_insts(block))
        .filter(|&inst| {
            f.dfg.insts[inst].opcode() == cranelift_codegen::ir::Opcode::Load
                && f.dfg
                    .inst_results(inst)
                    .first()
                    .is_some_and(|&v| f.dfg.value_type(v) == types::I8)
        })
        .count();
    // One input tag and one destination tag for dropping an old boxed value.
    assert_eq!(tags, 2);
    e.jit_compile(0);
    for (input, expected, delegated) in [
        (Cell::Number(2.0), Cell::Number(8.0), 0),
        (Cell::Text("x".into()), Cell::Text("xxxx".into()), 1),
        (Cell::Number(3.0), Cell::Number(12.0), 1),
    ] {
        e.assign(Target::Global(0), input);
        assert_eq!(e.jit_run(0, 0, 1, 1), Some(1));
        assert_eq!(format!("{:?}", e.global_value(1)), format!("{expected:?}"));
        assert_eq!(e.jit_profile()["delegated_ops"], delegated);
        assert!(e.jit_error.is_none());
    }
}

fn calls_to(region: &BuiltRegion, address: usize) -> usize {
    use cranelift_codegen::ir::{InstructionData, Opcode, ValueDef};
    let f = &region.context.func;
    f.layout
        .blocks()
        .flat_map(|block| f.layout.block_insts(block))
        .filter(|&inst| {
            let InstructionData::CallIndirect { args, .. } = &f.dfg.insts[inst] else {
                return false;
            };
            let ValueDef::Result(callee, _) = f.dfg.value_def(args.as_slice(&f.dfg.value_lists)[0])
            else {
                return false;
            };
            matches!(f.dfg.insts[callee], InstructionData::UnaryImm { opcode: Opcode::Iconst, imm }
                if imm.bits() == address as i64)
        })
        .count()
}

fn tag_loads(region: &BuiltRegion) -> usize {
    use cranelift_codegen::ir::Opcode;
    let f = &region.context.func;
    f.layout
        .blocks()
        .flat_map(|block| f.layout.block_insts(block))
        .filter(|&inst| {
            f.dfg.insts[inst].opcode() == Opcode::Load
                && f.dfg
                    .inst_results(inst)
                    .first()
                    .is_some_and(|&v| f.dfg.value_type(v) == types::I8)
        })
        .count()
}

fn target_cell(e: &Engine, target: Target) -> Cell {
    match target {
        Target::Global(slot) => e.global_value(slot),
        Target::Local(slot) => e.local_value(slot),
    }
}

#[test]
fn guarded_numeric_self_writes_reuse_tags_and_match_typed_interpreter_fallback() {
    for target in [Target::Global(0), Target::Local(0)] {
        for same_source in [false, true] {
            let source = if same_source {
                match target {
                    Target::Global(slot) => ValueExpr::Global(slot),
                    Target::Local(slot) => ValueExpr::Local(slot),
                }
            } else {
                ValueExpr::Global(1)
            };
            let make = || {
                let mut e = engine(vec![Op::SetValue(target, 3), Op::Halt]);
                e.program.semantics = RuntimeSemantics::Kitten4;
                e.program
                    .values
                    .extend([source, ValueExpr::Kitten4Add(2, 0)]);
                e.assign(Target::Global(1), Cell::Number(3.0));
                e
            };
            let mut e = make();
            let conv = e
                .jit
                .as_ref()
                .unwrap()
                .module
                .as_ref()
                .unwrap()
                .isa()
                .default_call_conv();
            let built = build_region(&e, 0, conv).unwrap();
            // The guarded destination needs only its input tag. An unrelated
            // source still needs a separate destination tag and drop helper.
            assert_eq!(tag_loads(&built), if same_source { 1 } else { 2 });
            let clear = match target {
                Target::Global(_) => h_clear_slot as *const () as usize,
                Target::Local(_) => h_clear_local as *const () as usize,
            };
            assert_eq!(calls_to(&built, clear), usize::from(!same_source));
            e.jit_compile(0);
            for input in [
                Cell::Number(7.0),
                Cell::Text("old".into()),
                Cell::Bool(true),
                Cell::Null,
            ] {
                let mut reference = make();
                reference.disable_jit();
                reference.assign(target, input.clone());
                e.assign(target, input);
                reference.tasks[0].pc = 1;
                reference.exec(0, 0, reference.program.ops[0], 1).unwrap();
                assert_eq!(e.jit_run(0, 0, 1, 1), Some(1));
                assert_eq!(
                    format!("{:?}", target_cell(&e, target)),
                    format!("{:?}", target_cell(&reference, target))
                );
                assert_eq!(e.tasks[0].pc, reference.tasks[0].pc);
                assert!(e.jit_error.is_none());
            }
        }
    }
}

#[test]
fn unguarded_boxed_destinations_drop_old_cells_after_numeric_writes() {
    use std::{cell::RefCell, rc::Rc};
    for target in [Target::Global(0), Target::Local(0)] {
        let make = || {
            let mut e = engine(vec![Op::SetValue(target, 3), Op::Halt]);
            e.program.semantics = RuntimeSemantics::Kitten4;
            e.program
                .values
                .extend([ValueExpr::Global(1), ValueExpr::Kitten4Add(2, 0)]);
            e.assign(Target::Global(1), Cell::Number(3.0));
            e
        };
        let old = Rc::new(RefCell::new(vec![Cell::Number(99.0)]));
        let mut e = make();
        let mut reference = make();
        reference.disable_jit();
        e.assign(target, Cell::List(old.clone()));
        reference.assign(target, Cell::List(old.clone()));
        assert_eq!(Rc::strong_count(&old), 3);
        e.jit_compile(0);
        assert_eq!(e.jit_run(0, 0, 1, 1), Some(1));
        assert_eq!(Rc::strong_count(&old), 2);
        reference.tasks[0].pc = 1;
        reference.exec(0, 0, reference.program.ops[0], 1).unwrap();
        assert_eq!(Rc::strong_count(&old), 1);
        assert_eq!(
            format!("{:?}", target_cell(&e, target)),
            format!("{:?}", target_cell(&reference, target))
        );
        assert_eq!(e.tasks[0].pc, reference.tasks[0].pc);
        assert!(e.jit_error.is_none());
    }
}

#[test]
fn boxed_slot_facts_are_discarded_at_calls_nested_guard_merges_and_op_boundaries() {
    for target in [Target::Global(0), Target::Local(0)] {
        for throwing in [false, true] {
            let make = || {
                let mut e = engine(vec![Op::SetValue(target, 4), Op::Halt]);
                e.program.semantics = RuntimeSemantics::Kitten4;
                e.program.values[1] = match target {
                    Target::Global(slot) => ValueExpr::Global(slot),
                    Target::Local(slot) => ValueExpr::Local(slot),
                };
                e.program.values.extend([
                    ValueExpr::Number(Expr {
                        end: if throwing { 2 } else { 1 },
                    }),
                    e.program.values[1],
                    ValueExpr::Kitten4Add(2, 3),
                ]);
                if throwing {
                    e.program.expressions = vec![
                        ExprOp::Constant(f64::NAN),
                        ExprOp::ListItem(ListRef::Global(0), false),
                    ];
                    e.program.expression_starts = vec![0, 0];
                    e.lists = vec![Default::default()];
                } else {
                    // The nested expression has its own numeric/typed guard
                    // merge. Its facts must not escape to the outer write.
                    e.program.expressions = vec![ExprOp::Value(1)];
                    e.program.expression_starts = vec![0];
                }
                e
            };
            let mut e = make();
            let conv = e
                .jit
                .as_ref()
                .unwrap()
                .module
                .as_ref()
                .unwrap()
                .isa()
                .default_call_conv();
            let built = build_region(&e, 0, conv).unwrap();
            assert_eq!(tag_loads(&built), if throwing { 2 } else { 3 });
            e.jit_compile(0);
            for input in [Cell::Number(7.0), Cell::Text("old".into()), Cell::Null] {
                let mut reference = make();
                reference.disable_jit();
                e.assign(target, input.clone());
                reference.assign(target, input.clone());
                reference.tasks[0].pc = 1;
                let expected_error = reference
                    .exec(0, 0, reference.program.ops[0], 1)
                    .err()
                    .map(|e| e.to_string());
                assert_eq!(e.jit_run(0, 0, 1, 1), Some(1));
                assert_eq!(e.jit_error.take().map(|e| e.to_string()), expected_error);
                assert_eq!(
                    format!("{:?}", target_cell(&e, target)),
                    format!("{:?}", target_cell(&reference, target))
                );
                if throwing {
                    assert_eq!(
                        format!("{:?}", target_cell(&e, target)),
                        format!("{input:?}")
                    );
                }
                assert_eq!(e.tasks[0].pc, reference.tasks[0].pc);
                assert!(e.value_error.is_none());
            }
        }

        // A previous op's successful destination guard cannot suppress dropping
        // a boxed value installed by the intervening typed slow operation.
        let old = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let mut e = engine(vec![
            Op::SetValue(target, 2),
            Op::SetValue(target, 3),
            Op::SetValue(target, 0),
            Op::Halt,
        ]);
        e.program.semantics = RuntimeSemantics::Kitten4;
        e.program.values[1] = match target {
            Target::Global(slot) => ValueExpr::Global(slot),
            Target::Local(slot) => ValueExpr::Local(slot),
        };
        e.program.constants.push(Cell::List(old.clone()));
        e.program
            .values
            .extend([ValueExpr::Kitten4Add(1, 0), ValueExpr::Constant(1)]);
        e.jit_compile(0);
        assert_eq!(e.jit_run(0, 0, 1, 100), Some(3));
        assert!(matches!(target_cell(&e, target), Cell::Number(2.0)));
        assert_eq!(std::rc::Rc::strong_count(&old), 2);
        assert!(e.jit_error.is_none());
    }
}

#[test]
fn guarded_actor_number_loads_preserve_bits_and_recheck_type_and_scope() {
    let mut e = engine(vec![Op::SetValue(Target::Global(0), 2), Op::Halt]);
    e.program.semantics = RuntimeSemantics::Kitten4;
    e.program.actor_variable_names = vec!["private".into()];
    e.program
        .values
        .push(ValueExpr::ActorVariable(usize::MAX, 0, None));
    e.sprites[1].variables.insert(0, Cell::Number(3.0));
    let conv = e
        .jit
        .as_ref()
        .unwrap()
        .module
        .as_ref()
        .unwrap()
        .isa()
        .default_call_conv();
    let built = build_region(&e, 0, conv).unwrap();
    assert_eq!(
        calls_to(&built, h_actor_number_pointer as *const () as usize),
        1
    );
    assert_eq!(calls_to(&built, h_actor_number as *const () as usize), 0);
    assert_eq!(calls_to(&built, h_error as *const () as usize), 0);
    e.jit_compile(0);
    for value in [-0.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 3.25] {
        e.sprites[1].variables.insert(0, Cell::Number(value));
        assert_eq!(e.jit_run(0, 0, 1, 1), Some(1));
        assert_eq!(e.slots[0].to_bits(), value.to_bits());
        assert!(e.jit_error.is_none());
    }
    for value in [Cell::Text("typed".into()), Cell::Bool(true), Cell::Null] {
        let mut reference = engine(vec![Op::SetValue(Target::Global(0), 2), Op::Halt]);
        reference.disable_jit();
        reference.program.semantics = RuntimeSemantics::Kitten4;
        reference.program.actor_variable_names = vec!["private".into()];
        reference
            .program
            .values
            .push(ValueExpr::ActorVariable(usize::MAX, 0, None));
        reference.sprites[1].variables.insert(0, value.clone());
        reference.tasks[0].pc = 1;
        reference
            .exec(0, 0, Op::SetValue(Target::Global(0), 2), 1)
            .unwrap();
        e.sprites[1].variables.insert(0, value.clone());
        assert_eq!(e.jit_run(0, 0, 1, 1), Some(1));
        assert_eq!(
            format!("{:?}", e.global_value(0)),
            format!("{:?}", reference.global_value(0))
        );
        // The numeric mirror is a separate representation: Null stays Null,
        // while arithmetic reads its zero mirror.
        assert!(
            e.slots[0].to_bits() == reference.slots[0].to_bits()
                || e.slots[0].is_nan() && reference.slots[0].is_nan()
        );
        assert_eq!(e.tasks[0].pc, reference.tasks[0].pc);
        assert!(e.jit_error.is_none());
    }
    for dead in [false, true] {
        e.assign(Target::Global(0), Cell::Number(123.0));
        e.sprites[1].variables.insert(0, Cell::Number(3.0));
        if dead {
            e.sprites[1].alive = false;
        } else {
            e.sprites[1].variables.clear();
        }
        assert_eq!(e.jit_run(0, 0, 1, 1), Some(1));
        assert_eq!(e.tasks[0].pc, 1);
        assert_eq!(e.slots[0], 123.0);
        assert!(
            e.jit_error
                .take()
                .unwrap()
                .to_string()
                .contains("entity_variable_operation_out_of_scope: private")
        );
    }
}

#[test]
fn guarded_actor_reads_deduplicate_sources_and_resolve_current_clone_each_run() {
    let mut e = engine(vec![Op::SetValue(Target::Global(2), 6), Op::Halt]);
    e.program.semantics = RuntimeSemantics::Kitten4;
    e.program.actor_variable_names = vec!["private".into()];
    e.program.values.extend([
        ValueExpr::ActorVariable(usize::MAX, 0, None),
        ValueExpr::ActorVariable(1, 0, None),
        ValueExpr::Kitten4Add(2, 2),
        ValueExpr::Kitten4Add(3, 3),
        ValueExpr::Kitten4Add(4, 5),
    ]);
    e.sprites[1].variables.insert(0, Cell::Number(3.0));
    let conv = e
        .jit
        .as_ref()
        .unwrap()
        .module
        .as_ref()
        .unwrap()
        .isa()
        .default_call_conv();
    let built = build_region(&e, 0, conv).unwrap();
    assert_eq!(
        calls_to(&built, h_actor_number_pointer as *const () as usize),
        2
    );
    assert_eq!(calls_to(&built, h_actor_number as *const () as usize), 0);
    assert_eq!(calls_to(&built, h_error as *const () as usize), 0);
    e.jit_compile(0);
    assert_eq!(e.jit_run(0, 0, 1, 1), Some(1));
    assert_eq!(e.slots[2], 12.0);
    e.clone_sprite(1, None).unwrap();
    let clone = e.sprites.len() - 1;
    e.sprites[clone].variables.insert(0, Cell::Number(11.0));
    e.tasks[0].actor = clone;
    assert_eq!(e.jit_run(0, 0, clone, 1), Some(1));
    assert_eq!(e.slots[2], 28.0);
    assert!(e.jit_error.is_none());
}

#[test]
fn guarded_actor_numbers_are_invalidated_by_writes_and_guard_merges() {
    let mut e = engine(vec![
        Op::SetValue(Target::Global(0), 2),
        Op::Kitten4ChangeActor(0, 0, false),
        Op::SetValue(Target::Global(1), 2),
        Op::SetActorVariable(0, 0),
        Op::SetValue(Target::Global(2), 2),
        Op::Halt,
    ]);
    e.program.semantics = RuntimeSemantics::Kitten4;
    e.program.actor_variable_names = vec!["private".into()];
    e.program
        .values
        .push(ValueExpr::ActorVariable(usize::MAX, 0, None));
    e.sprites[1].variables.insert(0, Cell::Number(3.0));
    e.jit_compile(0);
    assert_eq!(e.jit_run(0, 0, 1, 100), Some(5));
    assert_eq!(e.slots, [3.0, 5.0, 2.0]);
    assert!(e.jit_error.is_none());

    // The left operand creates a guarded numeric/boxed merge. Its slow helper
    // must not leave a right operand using an SSA value from only one branch.
    let mut e = engine(vec![Op::SetValue(Target::Global(2), 4), Op::Halt]);
    e.program.semantics = RuntimeSemantics::Kitten4;
    e.program.actor_variable_names = vec!["private".into()];
    e.program.values.extend([
        ValueExpr::ActorVariable(usize::MAX, 0, None),
        ValueExpr::Number(Expr { end: 1 }),
        ValueExpr::Kitten4Add(3, 2),
    ]);
    e.program.expressions = vec![ExprOp::Value(1)];
    e.program.expression_starts = vec![0];
    e.sprites[1].variables.insert(0, Cell::Number(5.0));
    e.jit_compile(0);
    for (input, expected) in [(Cell::Text("4".into()), 9.0), (Cell::Number(7.0), 12.0)] {
        e.assign(Target::Global(0), input);
        assert_eq!(e.jit_run(0, 0, 1, 1), Some(1));
        assert_eq!(e.slots[2], expected);
        assert!(e.jit_error.is_none());
    }
}

#[test]
fn actor_guard_cache_does_not_hide_throwing_numeric_inputs() {
    let mut e = engine(vec![Op::SetValue(Target::Global(2), 4), Op::Halt]);
    e.program.semantics = RuntimeSemantics::Kitten4;
    e.program.actor_variable_names = vec!["private".into()];
    e.program.values.extend([
        ValueExpr::ActorVariable(usize::MAX, 0, None),
        ValueExpr::Number(Expr { end: 2 }),
        ValueExpr::Kitten4Add(3, 2),
    ]);
    e.program.expressions = vec![
        ExprOp::Constant(f64::NAN),
        ExprOp::ListItem(ListRef::Global(0), false),
    ];
    e.program.expression_starts = vec![0, 0];
    e.lists = vec![Default::default()];
    e.sprites[1].variables.insert(0, Cell::Number(5.0));
    e.slots[2] = 123.0;
    e.jit_compile(0);
    assert_eq!(e.jit_run(0, 0, 1, 1), Some(1));
    assert_eq!(e.tasks[0].pc, 1);
    assert_eq!(e.slots[2], 123.0);
    assert!(
        e.jit_error
            .take()
            .unwrap()
            .to_string()
            .contains("invalid non-finite list index")
    );
}

#[test]
fn append_all_list_refs_preserve_cells_and_check_cycles_without_exec() {
    for k4 in [false, true] {
        for list in [
            ListRef::Global(0),
            ListRef::Variable(0),
            ListRef::Local(0),
            ListRef::Expression(1),
        ] {
            let mut e = engine(vec![Op::AppendList(list, 0), Op::Halt]);
            if k4 {
                e.program.semantics = RuntimeSemantics::Kitten4;
            }
            let values = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
            e.lists = vec![values.clone()];
            e.assign(Target::Global(0), Cell::List(values.clone()));
            e.assign(Target::Local(0), Cell::List(values.clone()));
            e.jit_compile(0);
            assert_eq!(e.jit_run(0, 0, 1, 1), Some(1));
            assert!(matches!(values.borrow()[0], Cell::Number(2.0)));
            e.program.constants[0] = Cell::Bool(true);
            e.jit_compile(0);
            assert_eq!(e.jit_run(0, 0, 1, 1), Some(1));
            assert!(matches!(values.borrow()[1], Cell::Bool(true)));
            e.program.constants[0] = Cell::List(values.clone());
            e.jit_compile(0);
            assert_eq!(e.jit_run(0, 0, 1, 1), Some(1));
            assert_eq!(e.tasks[0].pc, 1);
            assert_eq!(values.borrow().len(), 2);
            assert_eq!(
                e.jit_error.take().unwrap().to_string(),
                "cyclic list [actor Sprite (nekoc-default-actor)] at block native-test"
            );
            assert_eq!(e.jit_profile()["delegated_ops"], 0);
        }
    }
}

#[test]
fn native_boundaries_charge_one_op_yield_once_and_refund_later_ops() {
    for op in [Op::Next(0, true), Op::RangeNext(0, true), Op::WarpIteration] {
        let mut e = engine(vec![op, Op::Set(2, Expr { end: 1 }), Op::Halt]);
        e.program.semantics = RuntimeSemantics::Kitten4;
        e.tasks[0].loops = vec![1];
        e.tasks[0].ranges = vec![RangeState {
            value: 1.0,
            end: 1.0,
            step: 1.0,
        }];
        e.warp_iterations = 10_001;
        e.jit_compile(0);
        assert_eq!(e.jit_run(0, 0, 1, 10), Some(1));
        assert!(e.jit_yield);
        assert_eq!(e.tasks[0].pc, 1);
        assert_eq!(e.slots[2], 0.0);
        assert_eq!(e.jit_profile()["delegated_ops"], 0);
    }
}

#[test]
fn kn_native_boundaries_share_the_interpreter_slice_and_refund_the_successor() {
    for op in [
        Op::Next(0, false),
        Op::RangeNext(0, false),
        Op::WarpIteration,
    ] {
        for final_iteration in [false, true] {
            let mut e = engine(vec![op, Op::Set(2, Expr { end: 1 }), Op::Halt]);
            e.program.semantics = RuntimeSemantics::KnCurrent;
            e.use_virtual_clock();
            e.tasks[0].loops = vec![if final_iteration { 1 } else { 2 }];
            e.tasks[0].ranges = vec![RangeState {
                value: 1.0,
                end: if final_iteration { 1.0 } else { 2.0 },
                step: 1.0,
            }];
            for _ in 0..=super::super::kn_warp::ITERATION_LIMIT {
                assert!(!e.warp_iteration_yields());
            }
            e.jit_compile(0);
            assert_eq!(e.jit_run(0, 0, 1, 10), Some(1));
            assert!(e.jit_yield);
            assert_eq!(
                e.tasks[0].pc,
                usize::from(final_iteration || matches!(op, Op::WarpIteration))
            );
            assert_eq!(e.slots[2], 0.0);
            assert_eq!(e.jit_profile()["delegated_ops"], 0);
        }
    }
}

#[test]
fn kn_expired_wall_slice_yields_in_both_gateways_without_consuming_successors() {
    for native in [false, true] {
        for op in [
            Op::Next(0, false),
            Op::RangeNext(0, false),
            Op::WarpIteration,
        ] {
            let mut e = engine(vec![op, Op::Set(2, Expr { end: 1 }), Op::Halt]);
            e.program.semantics = RuntimeSemantics::KnCurrent;
            e.tasks[0].loops = vec![1];
            e.tasks[0].ranges = vec![RangeState {
                value: 1.0,
                end: 1.0,
                step: 1.0,
            }];
            e.jit_compile(0);
            e.kn_warp.expire_for_test();
            if native {
                assert_eq!(e.jit_run(0, 0, 1, 10), Some(1));
                assert!(e.jit_yield);
            } else {
                e.tasks[0].pc = 1;
                assert!(!e.exec(0, 0, op, 1).unwrap());
            }
            assert_eq!(e.tasks[0].pc, 1);
            assert_eq!(e.slots[2], 0.0);
            // The completed tail must not be replayed when resuming.
            e.kn_warp.reset();
            e.jit_compile(1);
            assert_eq!(e.jit_run(0, 1, 1, 1), Some(1));
            assert_eq!(e.slots[2], 1.0);
        }
    }
}

#[test]
fn kn_sampled_wall_slice_is_shared_when_native_and_interpreted_tails_alternate() {
    for op in [
        Op::Next(0, false),
        Op::RangeNext(0, false),
        Op::WarpIteration,
    ] {
        for final_iteration in [false, true] {
            for native_on_even in [false, true] {
                // Keep this a one-op region so one unit of fuel can execute a
                // non-yielding boundary without reserving fuel for a numeric successor.
                let mut e = engine(vec![op, Op::Halt]);
                e.program.semantics = RuntimeSemantics::KnCurrent;
                e.kn_warp.warm_sampling_for_test();
                e.kn_warp.expire_for_test();
                // Warmup scheduled the next read 32 tails away. Moving between JIT
                // and interpreter must NOT restart either that interval or the slice.
                for tail in 1..=32 {
                    e.tasks[0].loops = vec![if final_iteration { 1 } else { 2 }];
                    e.tasks[0].ranges = vec![RangeState {
                        value: 1.0,
                        end: if final_iteration { 1.0 } else { 2.0 },
                        step: 1.0,
                    }];
                    let yielding = if (tail % 2 == 0) == native_on_even {
                        e.jit_compile(0);
                        e.jit_yield = false;
                        assert_eq!(e.jit_run(0, 0, 1, 1), Some(1));
                        e.jit_yield
                    } else {
                        e.tasks[0].pc = 1;
                        !e.exec(0, 0, op, 1).unwrap()
                    };
                    assert_eq!(yielding, tail == 32);
                    assert_eq!(e.slots[2], 0.0);
                    assert_eq!(
                        e.tasks[0].pc,
                        usize::from(final_iteration || matches!(op, Op::WarpIteration))
                    );
                }
                assert_eq!(e.jit_profile()["delegated_ops"], 0);
            }
        }
    }
}

#[test]
fn hot_call_change_append_and_branch_really_run_without_generic_delegation() {
    let mut e = engine(vec![
        Op::Call(0, 0),
        Op::Jump(0),
        Op::Kitten4Change(Target::Global(1), 0, false),
        Op::AppendList(ListRef::Global(0), 0),
        Op::Branch(Expr { end: 1 }, 5),
        Op::Return,
    ]);
    e.program.semantics = RuntimeSemantics::Kitten4;
    e.program.values.push(ValueExpr::Boolean(0));
    e.program.expressions = vec![ExprOp::Truth(2)];
    e.program.call_arguments = vec![vec![2]];
    e.program.procedure_entries = vec![2];
    e.lists = vec![Default::default()];
    for _ in 0..HOT_THRESHOLD - 1 {
        assert_eq!(e.jit_try(0, 0, 1, 100), None);
    }
    assert_eq!(e.jit_try(0, 0, 1, 600), Some(600));
    assert_eq!(e.tasks[0].pc, 0);
    assert_eq!(e.slots[1], 200.0);
    assert_eq!(e.lists[0].borrow().len(), 100);
    assert_eq!(e.jit_profile()["delegated_ops"], 0);
    assert_eq!(e.jit_profile()["regions"], 1);
}

#[test]
fn native_invalid_return_and_stack_limit_match_pc_and_fuel() {
    let mut e = engine(vec![Op::Return, Op::Halt]);
    e.jit_compile(0);
    assert_eq!(e.jit_run(0, 0, 1, 10), Some(1));
    assert_eq!(e.tasks[0].pc, 1);
    assert_eq!(
        e.jit_error.take().unwrap().to_string(),
        "invalid procedure return [actor Sprite (nekoc-default-actor)] at block native-test"
    );
    e.program.ops[0] = Op::Call(0, 0);
    e.program.call_arguments = vec![vec![]];
    e.program.procedure_entries = vec![1];
    e.tasks[0].calls = vec![
        CallFrame {
            pc: 1,
            parameters: vec![],
            loops: 0,
            ranges: 0
        };
        10_000
    ];
    e.jit_compile(0);
    assert_eq!(e.jit_run(0, 0, 1, 10), Some(1));
    assert_eq!(e.tasks[0].pc, 1);
    assert_eq!(
        e.jit_error.take().unwrap().to_string(),
        "procedure stack limit [actor Sprite (nekoc-default-actor)] at block native-test"
    );
}

#[test]
fn output_limit_does_not_execute_native_helpers_or_charge_fuel() {
    for op in [
        Op::Call(0, 0),
        Op::Return,
        Op::AppendList(ListRef::Global(0), 0),
    ] {
        let mut e = engine(vec![op, Op::Halt]);
        e.program.call_arguments = vec![vec![]];
        e.program.procedure_entries = vec![1];
        e.lists = vec![Default::default()];
        e.jit_compile(0);
        e.audio_commands
            .resize_with(1024, || super::super::AudioCommand {
                audio: Cell::Null,
                play: false,
                wait: None,
                property: None,
            });
        assert_eq!(e.jit_run(0, 0, 1, 100), None);
        assert_eq!(e.tasks[0].pc, 0);
        assert_eq!(e.jit_profile()["native_ops"], 0);
        assert!(e.jit_error.is_none());
    }
}

#[test]
fn dedicated_helpers_preserve_error_side_effects_and_instruction_precedence() {
    // Parameter evaluation raises a value error, but the call frame and callee
    // pc are already installed before exec's trailing error check.
    let mut e = engine(vec![Op::Call(0, 0), Op::Halt, Op::Return]);
    e.program.actor_variable_names = vec!["missing".into()];
    e.program
        .values
        .push(ValueExpr::ActorVariable(usize::MAX, 0, None));
    e.program.call_arguments = vec![vec![2]];
    e.program.procedure_entries = vec![2];
    e.jit_compile(0);
    assert_eq!(e.jit_run(0, 0, 1, 10), Some(1));
    assert_eq!(e.tasks[0].pc, 2);
    assert_eq!(e.tasks[0].calls.len(), 1);
    assert_eq!(
        e.jit_error.take().unwrap().to_string(),
        "entity_variable_operation_out_of_scope: missing [actor Sprite (nekoc-default-actor)] at block native-test"
    );
    // The explicit stack-limit error precedes exec's trailing value-error check.
    e.tasks[0].calls.resize(
        10_000,
        CallFrame {
            pc: 1,
            parameters: vec![],
            loops: 0,
            ranges: 0,
        },
    );
    assert_eq!(e.jit_run(0, 0, 1, 10), Some(1));
    assert_eq!(e.tasks[0].pc, 1);
    assert_eq!(
        e.jit_error.take().unwrap().to_string(),
        "procedure stack limit [actor Sprite (nekoc-default-actor)] at block native-test"
    );
    assert!(e.value_error.is_none());

    let mut e = engine(vec![Op::AppendList(ListRef::Global(0), 2), Op::Halt]);
    e.program.actor_variable_names = vec!["missing".into()];
    e.program
        .values
        .push(ValueExpr::ActorVariable(usize::MAX, 0, None));
    e.lists = vec![Default::default()];
    e.jit_compile(0);
    assert_eq!(e.jit_run(0, 0, 1, 10), Some(1));
    // The failed reporter's Null is appended before raising the expression error.
    assert!(matches!(e.lists[0].borrow()[0], Cell::Null));
    assert_eq!(e.tasks[0].pc, 1);
    assert_eq!(
        e.jit_error.take().unwrap().to_string(),
        "entity_variable_operation_out_of_scope: missing [actor Sprite (nekoc-default-actor)] at block native-test"
    );
    assert_eq!(e.jit_profile()["delegated_ops"], 0);
}

#[test]
fn reentrant_call_branch_and_append_are_terminal_even_with_native_successors() {
    for op in [
        Op::Call(1, 0),
        Op::Branch(Expr { end: 1 }, 2),
        Op::AppendList(ListRef::Global(0), 2),
        Op::SetValue(Target::Global(2), 2),
    ] {
        let mut e = engine(vec![
            op,
            Op::Set(1, Expr { end: 2 }),
            Op::Halt,
            Op::ReturnValue(0),
            Op::Return,
        ]);
        e.program.values.push(ValueExpr::CallReturn(0, 1));
        e.program.expressions = vec![ExprOp::Truth(2), ExprOp::Constant(99.0)];
        e.program.expression_starts = vec![0, 1];
        e.program.call_arguments = vec![vec![2], vec![]];
        e.program.procedure_entries = vec![3, 4];
        e.lists = vec![Default::default()];
        assert!(e.jit_reentrant(op));
        e.jit_compile(0);
        assert_eq!(e.jit_run(0, 0, 1, 100), Some(1));
        assert_eq!(e.slots[1], 0.0, "tail helper must not run successor");
        assert_eq!(
            e.tasks[0].pc,
            if matches!(op, Op::Call(..)) { 4 } else { 1 }
        );
        assert_eq!(
            e.jit_profile()["delegated_ops"],
            if matches!(op, Op::SetValue(..)) { 1 } else { 0 }
        );
    }
}

#[test]
fn reentrant_tail_refreshes_tasks_and_guards_after_reporter_spawns_and_boxes() {
    let mut e = engine(vec![
        Op::Set(0, Expr { end: 1 }),
        Op::AppendList(ListRef::Global(0), 2),
        Op::Halt,
        Op::SetValue(Target::Global(0), 3),
        Op::Broadcast(3, None, false),
        Op::ReturnValue(0),
    ]);
    e.program.constants.push(Cell::Text("boxed".into()));
    e.program
        .values
        .extend([ValueExpr::CallReturn(0, 0), ValueExpr::Constant(1)]);
    e.program.call_arguments = vec![vec![]];
    e.program.procedure_entries = vec![3];
    e.lists = vec![Default::default()];
    // Many listeners force tasks Vec growth while native cached local pointers
    // are live. call_reporter executes them only after the outer instruction.
    for _ in 0..128 {
        e.program.scripts.push(Script {
            hat: "listener".into(),
            actor: 1,
            event: ScriptEvent::Broadcast(3, false),
            start: 2,
        });
    }
    e.tasks.shrink_to_fit();
    let old_capacity = e.tasks.capacity();
    e.jit_compile(0);
    assert_eq!(e.jit_run(0, 0, 1, 100), Some(2));
    assert_eq!(e.tasks[0].pc, 2);
    assert!(e.tasks.capacity() > old_capacity);
    assert!(matches!(e.global_value(0), Cell::Text(ref s) if &**s == "boxed"));
    assert!(matches!(e.lists[0].borrow()[0], Cell::Number(2.0)));
    assert_eq!(
        e.jit_run(0, 0, 1, 100),
        None,
        "tail's typed write must not exempt earlier numeric write from entry guard"
    );
    e.disable_jit();
    assert!(e.jit.is_none());
}

#[test]
fn reentrant_tail_preserves_error_fuel_pc_and_reporter_done_state() {
    for stop in [false, true] {
        let mut e = engine(vec![
            Op::Branch(Expr { end: 1 }, 2),
            Op::Set(1, Expr { end: 2 }),
            Op::Halt,
            if stop {
                Op::Stop(1)
            } else {
                Op::ReturnValue(3)
            },
        ]);
        e.program.values.extend([
            ValueExpr::CallReturn(0, 0),
            ValueExpr::ActorVariable(usize::MAX, 0, None),
        ]);
        e.program.actor_variable_names = vec!["missing".into()];
        e.program.expressions = vec![ExprOp::Truth(2), ExprOp::Constant(99.0)];
        e.program.expression_starts = vec![0, 1];
        e.program.call_arguments = vec![vec![]];
        e.program.procedure_entries = vec![3];
        e.jit_compile(0);
        assert_eq!(e.jit_run(0, 0, 1, 100), Some(1));
        assert_eq!(e.tasks[0].pc, 2);
        assert_eq!(e.slots[1], 0.0);
        assert_eq!(e.tasks[0].done, stop);
        if !stop {
            assert!(
                e.jit_error
                    .take()
                    .unwrap()
                    .to_string()
                    .contains("missing [actor Sprite (nekoc-default-actor)] at block native-test")
            );
        }
        e.disable_jit();
        assert!(e.jit.is_none());
    }
}

#[test]
fn compiled_control_flow_shares_leader_entries_without_recompiling() {
    let mut e = engine(vec![
        Op::Branch(Expr { end: 1 }, 3),
        Op::Set(0, Expr { end: 1 }),
        Op::Jump(3),
        Op::Change(1, Expr { end: 1 }, 1.0),
        Op::Jump(0),
    ]);
    e.jit_compile(0);
    let jit = e.jit.as_ref().unwrap();
    for pc in [0, 1, 3] {
        assert!(jit.regions[pc].is_some(), "missing leader {pc}");
        assert_eq!(
            jit.regions[pc].as_ref().unwrap().code as usize,
            jit.regions[0].as_ref().unwrap().code as usize
        );
    }
    assert_eq!(e.jit_profile()["regions"], 1);
    // Entry at a non-original leader charges only the instructions it executes.
    assert_eq!(e.jit_try(0, 3, 1, 2), Some(2));
    assert_eq!(e.tasks[0].pc, 0);
    assert_eq!(e.slots[0], 0.0);
    assert_eq!(e.slots[1], 1.0);
    assert_eq!(e.jit_profile()["regions"], 1);
    assert_eq!(e.jit_try(0, 1, 1, 1), None);
    assert_eq!(
        e.slots[0], 0.0,
        "insufficient chunk fuel cannot run a prefix"
    );
    assert_eq!(e.jit_try(0, 1, 1, 2), Some(2));
    assert_eq!(e.tasks[0].pc, 3);
    assert_eq!(e.slots[0], 1.0);
    let code = e.jit.as_ref().unwrap().regions[0].as_ref().unwrap().code as usize;
    e.start();
    e.current_task = 0;
    for pc in [0, 1, 3] {
        assert_eq!(
            e.jit.as_ref().unwrap().regions[pc].as_ref().unwrap().code as usize,
            code
        );
    }
    assert_eq!(e.jit_try(0, 3, 1, 2), Some(2));
    assert_eq!(e.slots[1], 1.0);
    e.disable_jit();
    assert!(e.jit.is_none());
}

#[test]
fn shared_leader_entry_keeps_boxed_write_guards() {
    let mut e = engine(vec![
        Op::Branch(Expr { end: 1 }, 2),
        Op::Jump(2),
        Op::Change(0, Expr { end: 1 }, 1.0),
        Op::Halt,
    ]);
    e.jit_compile(0);
    assert!(e.jit.as_ref().unwrap().regions[2].is_some());
    e.assign(Target::Global(0), Cell::Text("keep".into()));
    assert_eq!(e.jit_try(0, 2, 1, 10), None);
    assert!(matches!(e.global_value(0), Cell::Text(ref s) if &**s == "keep"));
    assert_eq!(e.jit_profile()["native_ops"], 0);
}

#[test]
fn shared_return_entries_restore_the_actual_callers_frame() {
    let mut e = engine(vec![
        Op::Call(0, 0),
        Op::Jump(0),
        Op::Change(1, Expr { end: 1 }, 1.0),
        Op::Return,
    ]);
    e.program.call_arguments = vec![vec![]];
    e.program.procedure_entries = vec![2];
    e.jit_compile(0);
    assert!(e.jit.as_ref().unwrap().regions[2].is_some());
    // Stop after the call and resume via its shared callee entry.
    assert_eq!(e.jit_run(0, 0, 1, 1), Some(1));
    assert_eq!(e.tasks[0].calls.len(), 1);
    assert_eq!(e.tasks[0].pc, 2);
    assert_eq!(e.jit_try(0, 2, 1, 2), Some(2));
    assert!(e.tasks[0].calls.is_empty());
    assert_eq!(e.tasks[0].pc, 1);
    assert_eq!(e.slots[1], 1.0);
    assert_eq!(e.jit_profile()["regions"], 1);
}

#[test]
fn shared_entry_reentrant_tail_does_not_expose_uncharged_successors() {
    let mut e = engine(vec![
        Op::Branch(Expr { end: 1 }, 2),
        Op::Jump(2),
        Op::AppendList(ListRef::Global(0), 2),
        Op::Set(1, Expr { end: 1 }),
        Op::Halt,
        Op::ReturnValue(0),
    ]);
    e.program.values.push(ValueExpr::CallReturn(0, 0));
    e.program.call_arguments = vec![vec![]];
    e.program.procedure_entries = vec![5];
    e.lists = vec![Default::default()];
    e.jit_compile(0);
    assert!(e.jit.as_ref().unwrap().regions[2].is_some());
    assert!(e.jit.as_ref().unwrap().regions[3].is_none());
    assert_eq!(e.jit_try(0, 2, 1, 100), Some(1));
    assert_eq!(e.tasks[0].pc, 3);
    assert_eq!(e.slots[1], 0.0);
    assert!(matches!(e.lists[0].borrow()[0], Cell::Number(2.0)));
}

#[test]
fn inline_parameters_refresh_after_calls_and_returns_and_keep_typed_fallback() {
    let mut e = engine(vec![
        Op::Call(0, 0),
        Op::SetValue(Target::Global(0), 2),
        Op::Halt,
        Op::SetValue(Target::Global(1), 2),
        Op::Return,
    ]);
    e.program.values.push(ValueExpr::Parameter(0));
    e.program.call_arguments = vec![vec![0]];
    e.program.procedure_entries = vec![3];
    e.tasks[0].parameters = vec![Cell::Number(7.0)];
    e.jit_compile(0);
    assert_eq!(e.jit_run(0, 0, 1, 100), Some(4));
    assert_eq!(e.slots[0], 7.0);
    assert_eq!(e.slots[1], 2.0);
    for value in [Cell::Text("typed".into()), Cell::Bool(true), Cell::Null] {
        e.tasks[0].parameters = vec![value.clone()];
        assert_eq!(e.jit_run(0, 1, 1, 100), Some(1));
        let expected = if matches!(value, Cell::Null) {
            Cell::Number(0.0)
        } else {
            value
        };
        assert_eq!(variant(e.global_value(0)), variant(expected));
    }
    e.tasks[0].parameters.clear();
    assert_eq!(e.jit_run(0, 1, 1, 100), Some(1));
    assert!(matches!(e.global_value(0), Cell::Number(n) if n.is_nan()));
}

#[test]
fn inline_parameter_nonzero_slots_preserve_bits_and_recheck_length_and_type() {
    for slot in [1, 7] {
        let mut e = engine(vec![Op::SetValue(Target::Global(0), 2), Op::Halt]);
        e.program.values.push(ValueExpr::Parameter(slot));
        e.jit_compile(0);
        for number in [-0.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 123.5] {
            e.tasks[0].parameters = vec![Cell::Null; slot + 1];
            e.tasks[0].parameters[slot] = Cell::Number(number);
            assert_eq!(e.jit_run(0, 0, 1, 100), Some(1));
            assert_eq!(e.slots[0].to_bits(), number.to_bits());
        }
        for value in [
            Cell::Text("typed".into()),
            Cell::Bool(true),
            Cell::Null,
            Cell::List(Default::default()),
            Cell::Object(Default::default()),
            Cell::Undefined,
            Cell::Midi(std::rc::Rc::new(Cell::Number(3.0))),
        ] {
            e.tasks[0].parameters[slot] = value.clone();
            assert_eq!(e.jit_run(0, 0, 1, 100), Some(1));
            let expected = if matches!(value, Cell::Null | Cell::Undefined) {
                Cell::Number(0.0)
            } else {
                value
            };
            assert_eq!(variant(e.global_value(0)), variant(expected));
        }
        for len in [slot, 0, slot + 1, slot] {
            e.tasks[0].parameters = vec![Cell::Number(9.0); len];
            assert_eq!(e.jit_run(0, 0, 1, 100), Some(1));
            assert!(if len > slot {
                e.slots[0] == 9.0
            } else {
                e.slots[0].is_nan()
            });
        }
    }
}

#[test]
fn inline_parameters_refresh_twice_in_one_native_run() {
    let mut e = engine(vec![
        Op::Call(0, 0),
        Op::SetValue(Target::Global(0), 2),
        Op::Halt,
        Op::Call(1, 1),
        Op::SetValue(Target::Global(1), 2),
        Op::Return,
        Op::SetValue(Target::Global(2), 2),
        Op::Return,
    ]);
    e.program
        .values
        .extend([ValueExpr::Parameter(1), ValueExpr::Constant(1)]);
    e.program.constants.push(Cell::Number(11.0));
    e.program.call_arguments = vec![vec![0, 0], vec![0, 3, 0, 0]];
    e.program.procedure_entries = vec![3, 6];
    e.tasks[0].parameters = vec![Cell::Number(0.0), Cell::Number(7.0)];
    e.jit_compile(0);
    assert_eq!(e.jit_run(0, 0, 1, 100), Some(7));
    assert_eq!(e.slots, [7.0, 2.0, 11.0]);
    assert!(e.tasks[0].calls.is_empty());
}

#[test]
fn region_capacity_does_not_publish_an_uncompiled_leader() {
    let mut ops = vec![Op::Jump(1)];
    ops.extend(std::iter::repeat_n(
        Op::Set(0, Expr { end: 1 }),
        MAX_REGION_OPS,
    ));
    ops.push(Op::Halt);
    let mut e = engine(ops);
    e.jit_compile(0);
    assert!(e.jit.as_ref().unwrap().regions[1].is_some());
    assert!(e.jit.as_ref().unwrap().regions[MAX_REGION_OPS].is_none());
    assert_eq!(
        e.jit_run(0, 1, 1, MAX_REGION_OPS + 10),
        Some(MAX_REGION_OPS - 1)
    );
    assert_eq!(e.tasks[0].pc, MAX_REGION_OPS);
    assert_eq!(e.slots[0], 1.0);
}

#[test]
fn numeric_writes_observe_a_pending_error_from_an_early_returning_helper() {
    for change in [false, true] {
        for native in [false, true] {
            let mut e = engine(vec![
                Op::Move(Expr { end: 2 }),
                if change {
                    Op::Kitten4Change(Target::Global(0), 0, false)
                } else {
                    Op::SetValue(Target::Global(0), 0)
                },
                Op::SetValue(Target::Global(1), 0),
                Op::Halt,
            ]);
            e.program.semantics = RuntimeSemantics::Kitten4;
            e.program.expressions = vec![
                ExprOp::Constant(f64::NAN),
                ExprOp::ListItem(ListRef::Global(0), false),
            ];
            e.program.expression_starts = vec![0, 0];
            e.lists = vec![Default::default()];
            // The error belongs to Move's input, not the following assignment.
            // Official LmbJ/compile_domain_functions evaluates inputs before invocation;
            // the official text_indexOf probes also preserve the assignment sentinel.
            let error = if native {
                e.jit_compile(0);
                assert_eq!(e.jit_run(0, 0, 1, 100), Some(1));
                e.jit_error.take().unwrap()
            } else {
                e.tasks[0].pc = 1;
                e.exec(0, 0, e.program.ops[0], 1).unwrap_err()
            };
            assert!(error.to_string().contains("invalid non-finite list index"));
            assert_eq!(e.slots[0], 0.0);
            assert_eq!(e.slots[1], 0.0);
            assert_eq!(e.tasks[0].pc, 1);
            assert!(e.value_error.is_none());
        }
    }
}

#[test]
fn failed_assignment_inputs_preserve_numeric_and_typed_targets_in_both_tiers() {
    for target in [Target::Global(0), Target::Local(0)] {
        for initial in [Cell::Number(7.0), Cell::Text("sentinel".into())] {
            for mode in 0..3 {
                for change in [None, Some(false), Some(true)] {
                    for native in [false, true] {
                        let op = match change {
                            None if mode == 2 => match target {
                                Target::Global(slot) => Op::Set(slot, Expr { end: 2 }),
                                Target::Local(slot) => Op::SetLocal(slot, Expr { end: 2 }),
                            },
                            None => Op::SetValue(target, 2),
                            Some(decrease) => Op::Kitten4Change(target, 2, decrease),
                        };
                        let mut e = engine(vec![op, Op::SetValue(Target::Global(1), 0), Op::Halt]);
                        e.program.semantics = RuntimeSemantics::Kitten4;
                        e.program.expressions = vec![
                            ExprOp::Constant(f64::NAN),
                            ExprOp::ListItem(ListRef::Global(0), false),
                        ];
                        e.program.expression_starts = vec![0, 0];
                        e.program.values.push(if mode != 0 {
                            ValueExpr::Number(Expr { end: 2 })
                        } else {
                            ValueExpr::Item(ListRef::Global(0), Some(Expr { end: 1 }))
                        });
                        e.lists = vec![Default::default()];
                        e.assign(target, initial.clone());
                        let error = if native {
                            e.jit_compile(0);
                            let ran = e.jit_run(0, 0, 1, 100);
                            if mode == 2 && change.is_none() && matches!(initial, Cell::Text(_)) {
                                // Numeric Set/SetLocal rejects boxed targets at
                                // entry; the scheduler must run the interpreter.
                                assert_eq!(ran, None);
                                e.tasks[0].pc = 1;
                                e.exec(0, 0, op, 1).unwrap_err()
                            } else {
                                assert_eq!(ran, Some(1));
                                e.jit_error.take().unwrap()
                            }
                        } else {
                            // The scheduler advances PC before invoking exec.
                            e.tasks[0].pc = 1;
                            e.exec(0, 0, op, 1).unwrap_err()
                        };
                        assert!(error.to_string().contains("invalid non-finite list index"));
                        let actual = match target {
                            Target::Global(slot) => e.global_value(slot),
                            Target::Local(slot) => e.local_value(slot),
                        };
                        assert_eq!(format!("{actual:?}"), format!("{initial:?}"));
                        assert_eq!(e.slots[1], 0.0);
                        assert_eq!(e.tasks[0].pc, 1);
                        assert!(e.value_error.is_none());
                    }
                }
            }
        }
    }
}

#[test]
fn kitten4_private_change_keeps_typed_rules_errors_and_numeric_native_path() {
    for decrease in [false, true] {
        for initial in [
            Cell::Number(0.3),
            Cell::Text("0.3".into()),
            Cell::List(Default::default()),
            Cell::Null,
        ] {
            for failing in [false, true] {
                let mut states = vec![];
                for native in [false, true] {
                    let mut e = engine(vec![Op::Kitten4ChangeActor(0, 0, decrease), Op::Halt]);
                    e.set_random_seed(1);
                    e.program.semantics = RuntimeSemantics::Kitten4;
                    e.program.actor_variable_names = vec!["private".into()];
                    e.sprites[1].variables.insert(0, initial.clone());
                    e.program.constants[0] = Cell::Number(0.1);
                    if failing {
                        e.program.expressions = vec![
                            ExprOp::Constant(f64::NAN),
                            ExprOp::ListItem(ListRef::Global(0), false),
                        ];
                        e.program.expression_starts = vec![0, 0];
                        e.program.values[0] = ValueExpr::Number(Expr { end: 2 });
                        e.lists = vec![Default::default()];
                    }
                    let error = if native {
                        e.jit_compile(0);
                        assert_eq!(e.jit_run(0, 0, 1, 1), Some(1));
                        if !failing && matches!(initial, Cell::Number(_)) {
                            assert_eq!(e.jit_profile()["delegated_ops"], 0);
                            assert!(e.jit_profile()["native_ops"].as_u64().unwrap() > 0);
                        }
                        e.jit_error.take()
                    } else {
                        e.tasks[0].pc = 1;
                        e.exec(0, 0, e.program.ops[0], 1).err()
                    };
                    assert_eq!(error.is_some(), failing);
                    let actual = e.read_actor_variable(1, 0);
                    let expected = if failing {
                        initial.clone()
                    } else {
                        match &initial {
                            Cell::Number(_) => Cell::Number(if decrease { 0.2 } else { 0.4 }),
                            Cell::Text(_) if decrease => Cell::Number(0.2),
                            Cell::Text(_) => Cell::Text("0.30.1".into()),
                            _ => initial.clone(),
                        }
                    };
                    assert_eq!(format!("{actual:?}"), format!("{expected:?}"));
                    states.push(serde_json::json!([
                        error.map(|e| e.to_string()),
                        e.jit_debug_snapshot()
                    ]));
                }
                assert_eq!(states[0], states[1]);
            }
        }
    }
}

#[test]
fn terminal_only_entry_stops_paying_native_trampoline_after_real_sample() {
    let mut e = engine(vec![
        Op::AppendList(ListRef::Global(0), 2),
        Op::Halt,
        Op::ReturnValue(0),
    ]);
    e.program.values.push(ValueExpr::CallReturn(0, 0));
    e.program.call_arguments = vec![vec![]];
    e.program.procedure_entries = vec![2];
    e.lists = vec![Default::default()];
    e.jit_compile(0);
    for _ in 0..TERMINAL_SAMPLE {
        assert_eq!(e.jit_try(0, 0, 1, 100), Some(1));
    }
    assert_eq!(e.jit_profile()["native_ops"], u64::from(TERMINAL_SAMPLE));
    assert_eq!(e.jit_try(0, 0, 1, 100), None);
    e.jit_record_interpreted(0);
    assert_eq!(e.jit_profile()["interpreted_ops"], 1);
    assert_eq!(
        e.jit_profile()["fallback_reasons"]["unprofitable-terminal-entry"],
        1
    );
    assert_eq!(e.lists[0].borrow().len(), usize::from(TERMINAL_SAMPLE));
    // A different entry may still execute useful instructions before the tail.
    e.program.ops[1] = Op::Jump(0);
    e.jit_compile(1);
    assert_eq!(e.jit_try(0, 1, 1, 100), Some(2));
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
mod floor_native {
    //! Actual Gen lowering with independent legacy-helper and symbol-route checks.
    use super::*;
    use cranelift_codegen::ir::{InstructionData, Opcode};
    use cranelift_codegen::isa::{OwnedTargetIsa, TargetIsa};

    std::thread_local! {
        static FLOOR_COUNTS: std::cell::Cell<(u64, u64)> = const { std::cell::Cell::new((0, 0)) };
    }

    // Counts both the native path's NaN helper and the direct non-native fallback.
    extern "C" fn legacy_nan_probe(value: f64) -> f64 {
        FLOOR_COUNTS.with(|counts| {
            let (legacy, symbol) = counts.get();
            counts.set((legacy + 1, symbol));
        });
        h_floor(value)
    }

    extern "C" fn floor_symbol_probe(value: f64) -> f64 {
        FLOOR_COUNTS.with(|counts| {
            let (legacy, symbol) = counts.get();
            counts.set((legacy, symbol + 1));
        });
        // Never delegate to legacy_nan_probe: the two routes must be distinguishable.
        value.floor()
    }

    struct RestoreNanHelper(Option<usize>);

    impl Drop for RestoreNanHelper {
        fn drop(&mut self) {
            FLOOR_NAN_HELPER.with(|helper| helper.set(self.0));
        }
    }

    fn host_isa() -> OwnedTargetIsa {
        let mut flags = settings::builder();
        flags.set("opt_level", "none").unwrap();
        cranelift_native::builder()
            .unwrap()
            .finish(settings::Flags::new(flags))
            .unwrap()
    }

    #[cfg(target_arch = "x86_64")]
    fn controlled_x64_isa(sse41: bool) -> OwnedTargetIsa {
        let mut flags = settings::builder();
        flags.set("opt_level", "none").unwrap();
        let mut builder = cranelift_native::builder_with_options(false).unwrap();
        builder
            .set("has_sse41", if sse41 { "true" } else { "false" })
            .unwrap();
        builder.set("has_avx", "false").unwrap();
        let isa = builder.finish(settings::Flags::new(flags)).unwrap();
        assert_eq!(isa.has_round(), sse41);
        assert_eq!(isa_flag(isa.as_ref(), "has_sse41"), sse41);
        assert!(!isa_flag(isa.as_ref(), "has_avx"));
        isa
    }

    #[cfg(target_arch = "x86_64")]
    fn isa_flag(isa: &dyn TargetIsa, name: &str) -> bool {
        isa.isa_flags()
            .into_iter()
            .find(|flag| flag.name == name)
            .unwrap()
            .as_bool()
            .unwrap()
    }

    fn owner(module: JITModule, ops: usize) -> Box<Jit> {
        Box::new(Jit {
            module: Some(module),
            scratch: None,
            regions: (0..ops).map(|_| None).collect(),
            hot: vec![0; ops],
            terminal_runs: vec![0; ops],
            next_name: 0,
            compiles_left: COMPILES_PER_FRAME,
            timing: None,
        })
    }

    fn floor_context(
        engine: &Engine,
        isa: &dyn TargetIsa,
        legacy: bool,
        probes: bool,
    ) -> cranelift_codegen::Context {
        let conv = isa.default_call_conv();
        let native_floor = isa.has_round();
        let replacement = probes.then_some(legacy_nan_probe as *const () as usize);
        let previous = FLOOR_NAN_HELPER.with(|helper| helper.replace(replacement));
        let _restore = RestoreNanHelper(previous);
        let mut context = cranelift_codegen::Context::new();
        context.func.signature = Signature::new(conv);
        context
            .func
            .signature
            .params
            .push(AbiParam::new(types::I64));
        context
            .func
            .signature
            .returns
            .push(AbiParam::new(types::I64));
        let mut frontend = FunctionBuilderContext::new();
        {
            let mut builder = FunctionBuilder::new(&mut context.func, &mut frontend);
            let entry = builder.create_block();
            builder.append_block_params_for_function_params(entry);
            builder.switch_to_block(entry);
            let raw = builder.block_params(entry)[0];
            let input = builder.ins().bitcast(types::F64, MemFlags::new(), raw);
            let pointer = builder.ins().iconst(types::I64, 0);
            let empty = BTreeSet::new();
            {
                let mut generator = Gen {
                    b: &mut builder,
                    engine,
                    ctx: pointer,
                    conv,
                    native_floor,
                    slots: pointer,
                    locals: pointer,
                    boxed_slots: &empty,
                    boxed_locals: &empty,
                    values: pointer,
                    local_values: pointer,
                    none: 0,
                    returns: &[],
                    actor_numbers: vec![((0, 0), input)],
                    unboxed_slots: vec![(false, 0)],
                };
                let result = if legacy {
                    // Frozen old arm, rather than another candidate matcher/emitter.
                    generator.call1(h_floor as *const () as usize, input)
                } else {
                    generator.unary(Unary::Floor, input)
                };
                assert_eq!(generator.actor_numbers, [((0, 0), input)]);
                assert_eq!(generator.unboxed_slots, [(false, 0)]);
                let bits = generator
                    .b
                    .ins()
                    .bitcast(types::I64, MemFlags::new(), result);
                generator.b.ins().return_(&[bits]);
            }
            let instructions: Vec<_> = builder
                .func
                .layout
                .blocks()
                .flat_map(|block| builder.func.layout.block_insts(block))
                .collect();
            let calls: Vec<_> = instructions
                .iter()
                .copied()
                .filter(|&inst| builder.func.dfg.insts[inst].opcode() == Opcode::CallIndirect)
                .collect();
            assert_eq!(calls.len(), 1);
            let InstructionData::CallIndirect { args, .. } = &builder.func.dfg.insts[calls[0]]
            else {
                unreachable!()
            };
            assert_eq!(
                args.as_slice(&builder.func.dfg.value_lists)[1],
                input,
                "helper must receive untouched a"
            );
            {
                let expected_native = usize::from(!legacy && native_floor);
                assert_eq!(
                    instructions
                        .iter()
                        .filter(|&&inst| builder.func.dfg.insts[inst].opcode() == Opcode::Floor)
                        .count(),
                    expected_native
                );
                assert_eq!(
                    instructions
                        .iter()
                        .filter(|&&inst| builder.func.dfg.insts[inst].opcode() == Opcode::Brif)
                        .count(),
                    expected_native
                );
                assert!(
                    !instructions
                        .iter()
                        .any(|&inst| builder.func.dfg.insts[inst].opcode() == Opcode::Select)
                );
            }
            builder.seal_all_blocks();
            builder.finalize();
        }
        cranelift_codegen::verify_function(
            &context.func,
            &settings::Flags::new(settings::builder()),
        )
        .unwrap();
        context
    }

    type BitsFloor = unsafe extern "C" fn(u64) -> u64;

    struct FloorProgram {
        // Retains the real round4 quiescent module owner until all calls return.
        _owner: Box<Jit>,
        candidate: BitsFloor,
        legacy: BitsFloor,
        native_floor: bool,
    }

    impl FloorProgram {
        fn candidate(&self, bits: u64) -> u64 {
            // SAFETY: host-generated I64->I64 C ABI; _owner remains live for this call.
            unsafe { (self.candidate)(bits) }
        }

        fn legacy(&self, bits: u64) -> u64 {
            // SAFETY: same signature/owner condition as candidate.
            unsafe { (self.legacy)(bits) }
        }
    }

    fn compile_floor(
        owner: &mut Jit,
        engine: &Engine,
        name: &str,
        legacy: bool,
        probes: bool,
    ) -> BitsFloor {
        let module = owner.module.as_mut().unwrap();
        let mut context = floor_context(engine, module.isa(), legacy, probes);
        let id = module
            .declare_function(name, Linkage::Local, &context.func.signature)
            .unwrap();
        module.define_function(id, &mut context).unwrap();
        module.finalize_definitions().unwrap();
        let address = module.get_finalized_function(id);
        module.clear_context(&mut context);
        // SAFETY: this host Function was defined with exactly I64->I64 and C ABI.
        // The caller keeps owner alive; no function pointer is exposed outside tests.
        unsafe { std::mem::transmute::<*const u8, BitsFloor>(address) }
    }

    fn program(isa: OwnedTargetIsa, probes: bool) -> FloorProgram {
        let native_floor = isa.has_round();
        assert_eq!(
            isa.flags().libcall_call_conv(),
            settings::LibcallCallConv::IsaDefault
        );
        #[cfg(windows)]
        assert_eq!(isa.default_call_conv(), CallConv::WindowsFastcall);
        let mut builder = JITBuilder::with_isa(isa, default_libcall_names());
        let symbol = if probes {
            floor_symbol_probe as *const () as *const u8
        } else {
            h_floor as *const () as *const u8
        };
        builder.symbol("floor", symbol);
        builder.symbol_lookup_fn(Box::new(|name| {
            assert_ne!(name, "floor", "floor escaped the explicit symbol table");
            None
        }));
        let mut owner = owner(JITModule::new(builder), 0);
        let e = engine(vec![Op::Halt]);
        let candidate = compile_floor(&mut owner, &e, "floor_candidate", false, probes);
        let legacy = compile_floor(&mut owner, &e, "floor_legacy", true, false);
        FloorProgram {
            _owner: owner,
            candidate,
            legacy,
            native_floor,
        }
    }

    fn inputs() -> Vec<u64> {
        let mut bits = vec![
            0x7ff0_0000_0000_0001,
            0xfff0_0000_0000_0001,
            0x7ff8_0000_0000_0000,
            0xfff8_0000_0000_0000,
            0x7ff8_1234_5678_9abc,
            0xfff8_1234_5678_9abc,
            0x7fff_ffff_ffff_ffff,
            0xffff_ffff_ffff_ffff,
            0x7ff0_0000_0000_0000,
            0xfff0_0000_0000_0000,
            0,
            0x8000_0000_0000_0000,
            1,
            0x8000_0000_0000_0001,
            0x000f_ffff_ffff_ffff,
            0x800f_ffff_ffff_ffff,
            0x0010_0000_0000_0000,
            0x8010_0000_0000_0000,
            0x7fef_ffff_ffff_ffff,
            0xffef_ffff_ffff_ffff,
        ];
        for value in [
            -1.5_f64,
            -1.0,
            -0.5,
            0.5,
            1.0,
            1.5,
            4_503_599_627_370_496.0,
            9_007_199_254_740_992.0,
        ] {
            let raw = value.to_bits();
            bits.extend([
                raw - 1,
                raw,
                raw + 1,
                (raw - 1) ^ (1 << 63),
                raw ^ (1 << 63),
                (raw + 1) ^ (1 << 63),
            ]);
        }
        let mut state = 0x1234_5678_9abc_def0_u64;
        for _ in 0..1024 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            bits.push(state);
        }
        bits
    }

    fn check_bits(program: &FloorProgram) {
        for bits in inputs() {
            let expected = program.legacy(std::hint::black_box(bits));
            let actual = program.candidate(std::hint::black_box(bits));
            assert_eq!(actual, expected, "input bits {bits:016x}");
        }
    }

    fn check_routes(program: &FloorProgram) {
        for bits in inputs() {
            // Reference runs before reset and uses the real, uncounted old helper.
            let expected_bits = program.legacy(std::hint::black_box(bits));
            let is_nan = f64::from_bits(bits).is_nan();
            FLOOR_COUNTS.with(|counts| counts.set((0, 0)));
            let actual = program.candidate(std::hint::black_box(bits));
            let counts = FLOOR_COUNTS.with(|counts| counts.get());
            assert_eq!(actual, expected_bits, "input bits {bits:016x}");
            let expected_counts = if is_nan || !program.native_floor {
                (1, 0)
            } else {
                (0, 0)
            };
            assert_eq!(counts, expected_counts, "route for {bits:016x}");
        }
    }

    #[test]
    fn floor_actual_gen_matches_legacy_bits_host() {
        check_bits(&program(host_isa(), false));
    }

    #[test]
    fn floor_actual_gen_probe_routes_host() {
        check_routes(&program(host_isa(), true));
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn floor_actual_gen_matches_legacy_bits_sse2() {
        check_bits(&program(controlled_x64_isa(false), false));
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn floor_actual_gen_probe_routes_sse2() {
        check_routes(&program(controlled_x64_isa(false), true));
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn floor_actual_gen_probe_routes_sse41_without_avx() {
        let program = program(controlled_x64_isa(true), true);
        if std::is_x86_feature_detected!("sse4.1") {
            check_routes(&program);
        } else {
            eprintln!("SSE4.1 route compiled/finalized only; execution skipped on this host");
        }
    }

    #[test]
    fn floor_actual_gen_compiles_aarch64() {
        let mut flags = settings::builder();
        flags.set("opt_level", "none").unwrap();
        let isa = cranelift_codegen::isa::lookup("aarch64-linux-android".parse().unwrap())
            .unwrap()
            .finish(settings::Flags::new(flags))
            .unwrap();
        let e = engine(vec![Op::Halt]);
        assert!(isa.has_round(), "AArch64 must retain the native Floor path");
        let mut context = floor_context(&e, isa.as_ref(), false, false);
        let code = context
            .compile(isa.as_ref(), &mut Default::default())
            .unwrap();
        assert!(!code.code_buffer().is_empty());
        // Code formation only: never execute foreign target bytes on the host.
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn floor_region_sse2_uses_direct_helper_without_libcall() {
        let mut e = engine(vec![Op::Set(0, Expr { end: 2 }), Op::Halt]);
        let reference = program(controlled_x64_isa(false), false);
        e.program.expressions = vec![ExprOp::Slot(1), ExprOp::Unary(Unary::Floor)];
        e.program.expression_starts = vec![0, 0];
        let mut builder = JITBuilder::with_isa(controlled_x64_isa(false), default_libcall_names());
        builder.symbol("floor", floor_symbol_probe as *const () as *const u8);
        builder.symbol_lookup_fn(Box::new(|name| panic!("unexpected symbol lookup: {name}")));
        e.jit = Some(owner(JITModule::new(builder), e.program.ops.len()));
        let previous = FLOOR_NAN_HELPER
            .with(|helper| helper.replace(Some(legacy_nan_probe as *const () as usize)));
        let _restore = RestoreNanHelper(previous);
        // Exercise compile -> build_region_into -> Gen capability propagation.
        e.jit_compile(0);
        for bits in inputs() {
            let value = f64::from_bits(bits);
            let expected = reference.legacy(std::hint::black_box(bits));
            e.slots[1] = value;
            FLOOR_COUNTS.with(|counts| counts.set((0, 0)));
            assert_eq!(e.jit_run(0, 0, 1, 1), Some(1));
            assert_eq!(e.slots[0].to_bits(), expected, "region input {bits:016x}");
            assert_eq!(FLOOR_COUNTS.with(|counts| counts.get()), (1, 0));
        }
    }

    #[test]
    fn floor_actual_gen_region_uses_native_context_and_keeps_bits() {
        let mut e = engine(vec![Op::Set(0, Expr { end: 2 }), Op::Halt]);
        let reference = program(host_isa(), false);
        e.program.expressions = vec![ExprOp::Slot(1), ExprOp::Unary(Unary::Floor)];
        e.program.expression_starts = vec![0, 0];
        e.jit_compile(0);
        for bits in inputs() {
            let value = f64::from_bits(bits);
            let expected = reference.legacy(std::hint::black_box(bits));
            e.slots[1] = value;
            assert_eq!(e.jit_run(0, 0, 1, 1), Some(1));
            assert_eq!(e.slots[0].to_bits(), expected, "region input {bits:016x}");
        }
    }
    // UNAPPLIED: insert as a child of the existing native_tests::floor_native
    // module to reuse its verified ISA builders and quiescent Jit owner helper.
    // This module tests Whole; no Floor emitter is used as the candidate/oracle.
    mod whole_candidate {
        use super::*;

        fn whole_context(
            engine: &Engine,
            conv: CallConv,
            legacy: bool,
        ) -> cranelift_codegen::Context {
            let mut context = cranelift_codegen::Context::new();
            context.func.signature = Signature::new(conv);
            context
                .func
                .signature
                .params
                .push(AbiParam::new(types::I64));
            context
                .func
                .signature
                .returns
                .push(AbiParam::new(types::I64));
            let mut frontend = FunctionBuilderContext::new();
            {
                let mut builder = FunctionBuilder::new(&mut context.func, &mut frontend);
                let entry = builder.create_block();
                builder.append_block_params_for_function_params(entry);
                builder.switch_to_block(entry);
                let raw = builder.block_params(entry)[0];
                let input = builder.ins().bitcast(types::F64, MemFlags::new(), raw);
                let pointer = builder.ins().iconst(types::I64, 0);
                let empty = BTreeSet::new();
                {
                    let mut generator = Gen {
                        b: &mut builder,
                        engine,
                        ctx: pointer,
                        conv,
                        native_floor: false,
                        slots: pointer,
                        locals: pointer,
                        boxed_slots: &empty,
                        boxed_locals: &empty,
                        values: pointer,
                        local_values: pointer,
                        none: 0,
                        returns: &[],
                        actor_numbers: vec![((0, 0), input)],
                        unboxed_slots: vec![(false, 0)],
                    };
                    let result = if legacy {
                        // Exact frozen generic arm: static Unary pointer plus the
                        // original f64 passed to the real h_unary -> Unary::apply.
                        let op = static_unary(Unary::Whole);
                        let at = generator
                            .b
                            .ins()
                            .iconst(types::I64, op as *const Unary as i64);
                        generator
                            .call_actor_readonly(
                                h_unary as *const () as usize,
                                &[types::I64, types::F64],
                                Some(types::F64),
                                &[at, input],
                            )
                            .unwrap()
                    } else {
                        generator.unary(Unary::Whole, input)
                    };
                    assert_eq!(generator.actor_numbers, [((0, 0), input)]);
                    assert_eq!(generator.unboxed_slots, [(false, 0)]);
                    let output = generator
                        .b
                        .ins()
                        .bitcast(types::I64, MemFlags::new(), result);
                    generator.b.ins().return_(&[output]);
                }
                let instructions: Vec<_> = builder
                    .func
                    .layout
                    .blocks()
                    .flat_map(|block| builder.func.layout.block_insts(block))
                    .collect();
                let count = |opcode| {
                    instructions
                        .iter()
                        .filter(|&&inst| builder.func.dfg.insts[inst].opcode() == opcode)
                        .count()
                };
                assert_eq!(count(Opcode::CallIndirect), usize::from(legacy));
                assert_eq!(count(Opcode::Call), 0);
                assert_eq!(count(Opcode::Ishl), usize::from(!legacy));
                assert_eq!(count(Opcode::Brif), if legacy { 0 } else { 2 });
                if legacy {
                    let call = instructions
                        .iter()
                        .copied()
                        .find(|&inst| builder.func.dfg.insts[inst].opcode() == Opcode::CallIndirect)
                        .unwrap();
                    let InstructionData::CallIndirect { args, .. } = &builder.func.dfg.insts[call]
                    else {
                        unreachable!()
                    };
                    let arguments = args.as_slice(&builder.func.dfg.value_lists);
                    assert_eq!(arguments.len(), 3);
                    assert_eq!(arguments[2], input, "legacy must receive original bits");
                }
                builder.seal_all_blocks();
                builder.finalize();
            }
            cranelift_codegen::verify_function(
                &context.func,
                &settings::Flags::new(settings::builder()),
            )
            .unwrap();
            context
        }

        struct WholeProgram {
            _owner: Box<Jit>,
            candidate: BitsFloor,
            legacy: BitsFloor,
        }

        impl WholeProgram {
            fn candidate(&self, bits: u64) -> u64 {
                // SAFETY: host ISA, exact raw-I64 C ABI and live owning Jit.
                unsafe { (self.candidate)(bits) }
            }
            fn legacy(&self, bits: u64) -> u64 {
                // SAFETY: same signature and owner lifetime as candidate.
                unsafe { (self.legacy)(bits) }
            }
        }

        fn compile_whole(owner: &mut Jit, e: &Engine, name: &str, legacy: bool) -> BitsFloor {
            let module = owner.module.as_mut().unwrap();
            let mut context = whole_context(e, module.isa().default_call_conv(), legacy);
            let id = module
                .declare_function(name, Linkage::Local, &context.func.signature)
                .unwrap();
            module.define_function(id, &mut context).unwrap();
            module.finalize_definitions().unwrap();
            let address = module.get_finalized_function(id);
            module.clear_context(&mut context);
            // SAFETY: signature I64->I64 with the host's C ABI; owner outlives calls.
            unsafe { std::mem::transmute::<*const u8, BitsFloor>(address) }
        }

        fn program(isa: OwnedTargetIsa) -> WholeProgram {
            let mut builder = JITBuilder::with_isa(isa, default_libcall_names());
            builder.symbol_lookup_fn(Box::new(|name| {
                panic!("Whole unexpectedly needs symbol {name}")
            }));
            let mut owner = owner(JITModule::new(builder), 0);
            let e = engine(vec![Op::Halt]);
            let candidate = compile_whole(&mut owner, &e, "whole_candidate", false);
            let legacy = compile_whole(&mut owner, &e, "whole_legacy", true);
            WholeProgram {
                _owner: owner,
                candidate,
                legacy,
            }
        }

        fn whole_inputs() -> Vec<u64> {
            let mantissas = [
                0,
                1,
                2,
                3,
                0x0000_0000_ffff_ffff,
                0x0007_ffff_ffff_ffff,
                0x0008_0000_0000_0000,
                0x000f_ffff_ffff_fffe,
                0x000f_ffff_ffff_ffff,
            ];
            let mut inputs = Vec::new();
            for exponent in 0..=2047_u64 {
                for mantissa in mantissas {
                    for sign in [0, 1_u64 << 63] {
                        inputs.push(sign | (exponent << 52) | mantissa);
                    }
                }
            }
            // Every fractional-bit boundary, including integer 3 where a
            // nonzero mantissa alone must NOT mean nonintegral.
            for exponent in 1023..1075_u64 {
                let shift = 1075 - exponent;
                for mantissa in [
                    0,
                    (1_u64 << shift) - 1,
                    1_u64 << shift,
                    (1_u64 << shift) + 1,
                ] {
                    // At exponent 1023, 1<<52 is the implicit bit, not a stored
                    // mantissa. Mask it back to the fraction field for raw inputs.
                    for sign in [0, 1_u64 << 63] {
                        inputs.push(sign | (exponent << 52) | (mantissa & 0x000f_ffff_ffff_ffff));
                    }
                }
            }
            let mut random = 0x6a09_e667_f3bc_c909_u64;
            for _ in 0..4096 {
                random ^= random << 13;
                random ^= random >> 7;
                random ^= random << 17;
                inputs.push(random);
            }
            inputs
        }

        fn check(program: &WholeProgram) {
            for bits in whole_inputs() {
                let expected = program.legacy(std::hint::black_box(bits));
                assert!(
                    expected == 0 || expected == 1.0_f64.to_bits(),
                    "old Whole returned noncanonical bool"
                );
                assert_eq!(expected, Unary::Whole.apply(f64::from_bits(bits)).to_bits());
                assert_eq!(
                    program.candidate(std::hint::black_box(bits)),
                    expected,
                    "Whole {bits:016x}"
                );
            }
        }

        #[test]
        fn whole_actual_gen_matches_old_helper_host() {
            check(&program(host_isa()));
        }

        #[cfg(target_arch = "x86_64")]
        #[test]
        fn whole_actual_gen_matches_old_helper_minimum_sse2() {
            check(&program(controlled_x64_isa(false)));
        }

        #[test]
        fn whole_actual_gen_compiles_aarch64() {
            let mut flags = settings::builder();
            flags.set("opt_level", "none").unwrap();
            let isa = cranelift_codegen::isa::lookup("aarch64-linux-android".parse().unwrap())
                .unwrap()
                .finish(settings::Flags::new(flags))
                .unwrap();
            let e = engine(vec![Op::Halt]);
            let mut context = whole_context(&e, isa.default_call_conv(), false);
            let code = context
                .compile(isa.as_ref(), &mut Default::default())
                .unwrap();
            assert!(!code.code_buffer().is_empty());
            // Formation only; never call foreign target bytes on this host.
        }

        #[test]
        fn whole_region_preserves_rawbits_and_value_whole_infinity_contract() {
            let mut e = engine(vec![Op::Set(0, Expr { end: 2 }), Op::Halt]);
            e.program.expressions = vec![ExprOp::Slot(1), ExprOp::Unary(Unary::Whole)];
            e.program.expression_starts = vec![0, 0];
            e.program.values = vec![ValueExpr::Global(1), ValueExpr::Whole(0)];
            e.jit_compile(0);
            for bits in whole_inputs() {
                let value = f64::from_bits(bits);
                e.slots[1] = value;
                e.values[1] = None;
                assert_eq!(e.jit_run(0, 0, 1, 1), Some(1));
                assert_eq!(
                    e.slots[0].to_bits(),
                    Unary::Whole.apply(value).to_bits(),
                    "region {bits:016x}"
                );
                assert_eq!(
                    e.slots[1].to_bits(),
                    bits,
                    "Whole must not mutate the input slot"
                );
            }
            for value in [f64::INFINITY, f64::NEG_INFINITY] {
                e.slots[1] = value;
                e.values[1] = None;
                assert_eq!(Unary::Whole.apply(value).to_bits(), 0);
                assert!(
                    matches!(e.eval_value(1, 1), Cell::Bool(true)),
                    "ValueExpr Whole must still accept Infinity"
                );
            }
        }

        #[test]
        fn whole_kn_public_parser_produces_real_native_unary() {
            let mut project = crate::studio::document::Document::blank().value().clone();
            let actor_key = project["actors"]["actorsDict"]
                .as_object()
                .unwrap()
                .keys()
                .next()
                .unwrap()
                .clone();
            let actor_id = project["actors"]["actorsDict"][&actor_key]["id"]
                .as_str()
                .unwrap()
                .to_owned();
            project["variables"]["variablesDict"] = serde_json::json!({
                "whole-in": { "id":"whole-in", "name":"whole-in", "value":3.5,
                    "type":"any", "isGlobal":true, "currentEntityId":actor_id,
                    "visible":false, "position":{"x":0,"y":0} },
                "whole-out": { "id":"whole-out", "name":"whole-out", "value":0,
                    "type":"any", "isGlobal":true, "currentEntityId":actor_id,
                    "visible":false, "position":{"x":0,"y":0} }
            });
            project["actors"]["actorsDict"][&actor_key]["nekoBlockJsonList"] = serde_json::json!([{
                "id":"whole-live-start", "type":"on_running_group_activated", "next":{
                    "id":"whole-live-store", "type":"variables_set", "fields":{"variable":"whole-out"},
                    "inputs":{"value":{
                        "id":"whole-live-predicate", "type":"math_number_property", "fields":{"type":"integer"},
                        "inputs":{"num":{
                            "id":"whole-live-read", "type":"variables_get", "fields":{"variable":"whole-in"}
                        }}
                    }}
                }
            }]);
            let program = Program::compile(&project).unwrap();
            assert!(matches!(program.semantics, RuntimeSemantics::KnCurrent));
            assert!(
                program
                    .expressions
                    .iter()
                    .any(|op| matches!(op, ExprOp::Unary(Unary::Whole))),
                "must reach the production Unary through the real KN parser"
            );
            assert!(
                !program
                    .values
                    .iter()
                    .any(|value| matches!(value, ValueExpr::Whole(_))),
                "this fixture must not substitute the distinct Kitten4 typed Whole"
            );
            assert_eq!(program.scripts.len(), 1);
            let entry = program.scripts[0].start;
            let input_slot = program
                .variable_names
                .iter()
                .position(|name| name == "whole-in")
                .unwrap();
            let output_slot = program
                .variable_names
                .iter()
                .position(|name| name == "whole-out")
                .unwrap();
            let mut native = Engine::new(program);
            native.use_virtual_clock();
            native.start();
            assert!(!native.tasks.is_empty());
            let actor = native.tasks[0].actor;
            native.current_task = 0;
            native.enable_jit_profile();
            assert!(matches!(native.program.ops[entry], Op::SetValue(_, _)));
            native.jit_compile(entry);
            for bits in [
                0,
                1_u64 << 63,
                1,
                0x3fe0_0000_0000_0000,
                0x3ff0_0000_0000_0000,
                0x3ff8_0000_0000_0000,
                0x4330_0000_0000_0000,
                0x7fef_ffff_ffff_ffff,
                0x7ff0_0000_0000_0000,
                0xfff0_0000_0000_0000,
                0x7ff0_0000_0000_0001,
                0xfff8_1234_5678_9abc,
            ] {
                let value = f64::from_bits(bits);
                native.slots[input_slot] = value;
                native.values[input_slot] = None;
                assert_eq!(native.jit_run(0, entry, actor, 1), Some(1));
                let Cell::Number(actual) = native.global_value(output_slot) else {
                    panic!("KN Unary output must remain a Number");
                };
                assert_eq!(
                    actual.to_bits(),
                    Unary::Whole.apply(value).to_bits(),
                    "public KN {bits:016x}"
                );
            }
            assert_eq!(native.jit_profile()["delegated_ops"], 0);
            assert_eq!(native.jit_profile()["node_calls"], 0);
        }
    }
    // UNAPPLIED: insert as a child of the existing native_tests::floor_native
    // module to reuse its verified ISA builders and quiescent Jit owner helper.
    // This module tests Positive; no Floor emitter is used as the candidate/oracle.
    mod positive_candidate {
        use super::*;

        fn positive_context(
            engine: &Engine,
            conv: CallConv,
            legacy: bool,
        ) -> cranelift_codegen::Context {
            let mut context = cranelift_codegen::Context::new();
            context.func.signature = Signature::new(conv);
            context
                .func
                .signature
                .params
                .push(AbiParam::new(types::I64));
            context
                .func
                .signature
                .returns
                .push(AbiParam::new(types::I64));
            let mut frontend = FunctionBuilderContext::new();
            {
                let mut builder = FunctionBuilder::new(&mut context.func, &mut frontend);
                let entry = builder.create_block();
                builder.append_block_params_for_function_params(entry);
                builder.switch_to_block(entry);
                let raw = builder.block_params(entry)[0];
                let input = builder.ins().bitcast(types::F64, MemFlags::new(), raw);
                let pointer = builder.ins().iconst(types::I64, 0);
                let empty = BTreeSet::new();
                {
                    let mut generator = Gen {
                        b: &mut builder,
                        engine,
                        ctx: pointer,
                        conv,
                        native_floor: false,
                        slots: pointer,
                        locals: pointer,
                        boxed_slots: &empty,
                        boxed_locals: &empty,
                        values: pointer,
                        local_values: pointer,
                        none: 0,
                        returns: &[],
                        actor_numbers: vec![((0, 0), input)],
                        unboxed_slots: vec![(false, 0)],
                    };
                    let result = if legacy {
                        // Exact frozen generic arm: static Unary pointer plus the
                        // original f64 passed to the real h_unary -> Unary::apply.
                        let op = static_unary(Unary::Positive);
                        let at = generator
                            .b
                            .ins()
                            .iconst(types::I64, op as *const Unary as i64);
                        generator
                            .call_actor_readonly(
                                h_unary as *const () as usize,
                                &[types::I64, types::F64],
                                Some(types::F64),
                                &[at, input],
                            )
                            .unwrap()
                    } else {
                        generator.unary(Unary::Positive, input)
                    };
                    assert_eq!(generator.actor_numbers, [((0, 0), input)]);
                    assert_eq!(generator.unboxed_slots, [(false, 0)]);
                    let output = generator
                        .b
                        .ins()
                        .bitcast(types::I64, MemFlags::new(), result);
                    generator.b.ins().return_(&[output]);
                }
                let instructions: Vec<_> = builder
                    .func
                    .layout
                    .blocks()
                    .flat_map(|block| builder.func.layout.block_insts(block))
                    .collect();
                let count = |opcode| {
                    instructions
                        .iter()
                        .filter(|&&inst| builder.func.dfg.insts[inst].opcode() == opcode)
                        .count()
                };
                assert_eq!(count(Opcode::CallIndirect), usize::from(legacy));
                assert_eq!(count(Opcode::Call), 0);
                assert_eq!(count(Opcode::Ishl), 0);
                assert_eq!(count(Opcode::Brif), 0);
                assert_eq!(count(Opcode::Fcmp), usize::from(!legacy));
                assert_eq!(count(Opcode::Fabs), 0);
                if legacy {
                    let call = instructions
                        .iter()
                        .copied()
                        .find(|&inst| builder.func.dfg.insts[inst].opcode() == Opcode::CallIndirect)
                        .unwrap();
                    let InstructionData::CallIndirect { args, .. } = &builder.func.dfg.insts[call]
                    else {
                        unreachable!()
                    };
                    let arguments = args.as_slice(&builder.func.dfg.value_lists);
                    assert_eq!(arguments.len(), 3);
                    assert_eq!(arguments[2], input, "legacy must receive original bits");
                }
                builder.seal_all_blocks();
                builder.finalize();
            }
            cranelift_codegen::verify_function(
                &context.func,
                &settings::Flags::new(settings::builder()),
            )
            .unwrap();
            context
        }

        struct PositiveProgram {
            _owner: Box<Jit>,
            candidate: BitsFloor,
            legacy: BitsFloor,
        }

        impl PositiveProgram {
            fn candidate(&self, bits: u64) -> u64 {
                // SAFETY: host ISA, exact raw-I64 C ABI and live owning Jit.
                unsafe { (self.candidate)(bits) }
            }
            fn legacy(&self, bits: u64) -> u64 {
                // SAFETY: same signature and owner lifetime as candidate.
                unsafe { (self.legacy)(bits) }
            }
        }

        fn compile_positive(owner: &mut Jit, e: &Engine, name: &str, legacy: bool) -> BitsFloor {
            let module = owner.module.as_mut().unwrap();
            let mut context = positive_context(e, module.isa().default_call_conv(), legacy);
            let id = module
                .declare_function(name, Linkage::Local, &context.func.signature)
                .unwrap();
            module.define_function(id, &mut context).unwrap();
            module.finalize_definitions().unwrap();
            let address = module.get_finalized_function(id);
            module.clear_context(&mut context);
            // SAFETY: signature I64->I64 with the host's C ABI; owner outlives calls.
            unsafe { std::mem::transmute::<*const u8, BitsFloor>(address) }
        }

        fn program(isa: OwnedTargetIsa) -> PositiveProgram {
            let mut builder = JITBuilder::with_isa(isa, default_libcall_names());
            builder.symbol_lookup_fn(Box::new(|name| {
                panic!("Positive unexpectedly needs symbol {name}")
            }));
            let mut owner = owner(JITModule::new(builder), 0);
            let e = engine(vec![Op::Halt]);
            let candidate = compile_positive(&mut owner, &e, "positive_candidate", false);
            let legacy = compile_positive(&mut owner, &e, "positive_legacy", true);
            PositiveProgram {
                _owner: owner,
                candidate,
                legacy,
            }
        }

        fn positive_inputs() -> Vec<u64> {
            // Parent inputs cover signed q/s NaNs, infinities, zeros,
            // subnormals, finite boundaries and deterministic raw random values.
            let mut bits = super::inputs();
            bits.extend([
                0x0000_0000_0000_0001,
                0x8000_0000_0000_0001,
                0x0010_0000_0000_0000,
                0x8010_0000_0000_0000,
                0x3ff0_0000_0000_0000,
                0xbff0_0000_0000_0000,
                0x7fef_ffff_ffff_ffff,
                0xffef_ffff_ffff_ffff,
            ]);
            bits
        }
        fn check(program: &PositiveProgram) {
            for bits in positive_inputs() {
                let expected = program.legacy(std::hint::black_box(bits));
                assert!(
                    expected == 0 || expected == 1.0_f64.to_bits(),
                    "old Positive returned noncanonical bool"
                );
                assert_eq!(
                    expected,
                    Unary::Positive.apply(f64::from_bits(bits)).to_bits()
                );
                assert_eq!(
                    program.candidate(std::hint::black_box(bits)),
                    expected,
                    "Positive {bits:016x}"
                );
            }
        }

        #[test]
        fn positive_actual_gen_matches_old_helper_host() {
            check(&program(host_isa()));
        }

        #[cfg(target_arch = "x86_64")]
        #[test]
        fn positive_actual_gen_matches_old_helper_minimum_sse2() {
            check(&program(controlled_x64_isa(false)));
        }

        #[test]
        fn positive_actual_gen_compiles_aarch64() {
            let mut flags = settings::builder();
            flags.set("opt_level", "none").unwrap();
            let isa = cranelift_codegen::isa::lookup("aarch64-linux-android".parse().unwrap())
                .unwrap()
                .finish(settings::Flags::new(flags))
                .unwrap();
            let e = engine(vec![Op::Halt]);
            let mut context = positive_context(&e, isa.default_call_conv(), false);
            let code = context
                .compile(isa.as_ref(), &mut Default::default())
                .unwrap();
            assert!(!code.code_buffer().is_empty());
            // Formation only; never call foreign target bytes on this host.
        }

        #[test]
        fn positive_region_preserves_rawbits() {
            let mut e = engine(vec![Op::Set(0, Expr { end: 2 }), Op::Halt]);
            e.program.expressions = vec![ExprOp::Slot(1), ExprOp::Unary(Unary::Positive)];
            e.program.expression_starts = vec![0, 0];
            e.jit_compile(0);
            for bits in positive_inputs() {
                let value = f64::from_bits(bits);
                e.slots[1] = value;
                e.values[1] = None;
                assert_eq!(e.jit_run(0, 0, 1, 1), Some(1));
                assert_eq!(
                    e.slots[0].to_bits(),
                    Unary::Positive.apply(value).to_bits(),
                    "region {bits:016x}"
                );
                assert_eq!(
                    e.slots[1].to_bits(),
                    bits,
                    "Positive must not mutate the input slot"
                );
            }
        }

        #[test]
        fn positive_kn_public_parser_produces_real_native_unary() {
            let mut project = crate::studio::document::Document::blank().value().clone();
            let actor_key = project["actors"]["actorsDict"]
                .as_object()
                .unwrap()
                .keys()
                .next()
                .unwrap()
                .clone();
            let actor_id = project["actors"]["actorsDict"][&actor_key]["id"]
                .as_str()
                .unwrap()
                .to_owned();
            project["variables"]["variablesDict"] = serde_json::json!({
                "positive-in": { "id":"positive-in", "name":"positive-in", "value":3.5,
                    "type":"any", "isGlobal":true, "currentEntityId":actor_id,
                    "visible":false, "position":{"x":0,"y":0} },
                "positive-out": { "id":"positive-out", "name":"positive-out", "value":0,
                    "type":"any", "isGlobal":true, "currentEntityId":actor_id,
                    "visible":false, "position":{"x":0,"y":0} }
            });
            project["actors"]["actorsDict"][&actor_key]["nekoBlockJsonList"] = serde_json::json!([{
                "id":"positive-live-start", "type":"on_running_group_activated", "next":{
                    "id":"positive-live-store", "type":"variables_set", "fields":{"variable":"positive-out"},
                    "inputs":{"value":{
                        "id":"positive-live-predicate", "type":"math_number_property", "fields":{"type":"positive"},
                        "inputs":{"num":{
                            "id":"positive-live-read", "type":"variables_get", "fields":{"variable":"positive-in"}
                        }}
                    }}
                }
            }]);
            let program = Program::compile(&project).unwrap();
            assert!(matches!(program.semantics, RuntimeSemantics::KnCurrent));
            assert!(
                program
                    .expressions
                    .iter()
                    .any(|op| matches!(op, ExprOp::Unary(Unary::Positive))),
                "must reach the production Unary through the real KN parser"
            );
            assert!(
                !program
                    .values
                    .iter()
                    .any(|value| matches!(value, ValueExpr::Whole(_))),
                "this fixture must not substitute the distinct Kitten4 typed Whole"
            );
            assert_eq!(program.scripts.len(), 1);
            let entry = program.scripts[0].start;
            let input_slot = program
                .variable_names
                .iter()
                .position(|name| name == "positive-in")
                .unwrap();
            let output_slot = program
                .variable_names
                .iter()
                .position(|name| name == "positive-out")
                .unwrap();
            let mut native = Engine::new(program);
            native.use_virtual_clock();
            native.start();
            assert!(!native.tasks.is_empty());
            let actor = native.tasks[0].actor;
            native.current_task = 0;
            native.enable_jit_profile();
            assert!(matches!(native.program.ops[entry], Op::SetValue(_, _)));
            native.jit_compile(entry);
            for bits in [
                0,
                1_u64 << 63,
                1,
                0x3fe0_0000_0000_0000,
                0x3ff0_0000_0000_0000,
                0x3ff8_0000_0000_0000,
                0x4330_0000_0000_0000,
                0x7fef_ffff_ffff_ffff,
                0x7ff0_0000_0000_0000,
                0xfff0_0000_0000_0000,
                0x7ff0_0000_0000_0001,
                0xfff8_1234_5678_9abc,
            ] {
                let value = f64::from_bits(bits);
                native.slots[input_slot] = value;
                native.values[input_slot] = None;
                assert_eq!(native.jit_run(0, entry, actor, 1), Some(1));
                let Cell::Number(actual) = native.global_value(output_slot) else {
                    panic!("KN Unary output must remain a Number");
                };
                assert_eq!(
                    actual.to_bits(),
                    Unary::Positive.apply(value).to_bits(),
                    "public KN {bits:016x}"
                );
            }
            assert_eq!(native.jit_profile()["delegated_ops"], 0);
            assert_eq!(native.jit_profile()["node_calls"], 0);
        }
    }
    // UNAPPLIED: insert as a child of the existing native_tests::floor_native
    // module to reuse its verified ISA builders and quiescent Jit owner helper.
    // This module tests Negative; no Floor emitter is used as the candidate/oracle.
    mod negative_candidate {
        use super::*;

        fn negative_context(
            engine: &Engine,
            conv: CallConv,
            legacy: bool,
        ) -> cranelift_codegen::Context {
            let mut context = cranelift_codegen::Context::new();
            context.func.signature = Signature::new(conv);
            context
                .func
                .signature
                .params
                .push(AbiParam::new(types::I64));
            context
                .func
                .signature
                .returns
                .push(AbiParam::new(types::I64));
            let mut frontend = FunctionBuilderContext::new();
            {
                let mut builder = FunctionBuilder::new(&mut context.func, &mut frontend);
                let entry = builder.create_block();
                builder.append_block_params_for_function_params(entry);
                builder.switch_to_block(entry);
                let raw = builder.block_params(entry)[0];
                let input = builder.ins().bitcast(types::F64, MemFlags::new(), raw);
                let pointer = builder.ins().iconst(types::I64, 0);
                let empty = BTreeSet::new();
                {
                    let mut generator = Gen {
                        b: &mut builder,
                        engine,
                        ctx: pointer,
                        conv,
                        native_floor: false,
                        slots: pointer,
                        locals: pointer,
                        boxed_slots: &empty,
                        boxed_locals: &empty,
                        values: pointer,
                        local_values: pointer,
                        none: 0,
                        returns: &[],
                        actor_numbers: vec![((0, 0), input)],
                        unboxed_slots: vec![(false, 0)],
                    };
                    let result = if legacy {
                        // Exact frozen generic arm: static Unary pointer plus the
                        // original f64 passed to the real h_unary -> Unary::apply.
                        let op = static_unary(Unary::Negative);
                        let at = generator
                            .b
                            .ins()
                            .iconst(types::I64, op as *const Unary as i64);
                        generator
                            .call_actor_readonly(
                                h_unary as *const () as usize,
                                &[types::I64, types::F64],
                                Some(types::F64),
                                &[at, input],
                            )
                            .unwrap()
                    } else {
                        generator.unary(Unary::Negative, input)
                    };
                    assert_eq!(generator.actor_numbers, [((0, 0), input)]);
                    assert_eq!(generator.unboxed_slots, [(false, 0)]);
                    let output = generator
                        .b
                        .ins()
                        .bitcast(types::I64, MemFlags::new(), result);
                    generator.b.ins().return_(&[output]);
                }
                let instructions: Vec<_> = builder
                    .func
                    .layout
                    .blocks()
                    .flat_map(|block| builder.func.layout.block_insts(block))
                    .collect();
                let count = |opcode| {
                    instructions
                        .iter()
                        .filter(|&&inst| builder.func.dfg.insts[inst].opcode() == opcode)
                        .count()
                };
                assert_eq!(count(Opcode::CallIndirect), usize::from(legacy));
                assert_eq!(count(Opcode::Call), 0);
                assert_eq!(count(Opcode::Ishl), 0);
                assert_eq!(count(Opcode::Brif), 0);
                assert_eq!(count(Opcode::Fcmp), usize::from(!legacy));
                assert_eq!(count(Opcode::Fabs), 0);
                if legacy {
                    let call = instructions
                        .iter()
                        .copied()
                        .find(|&inst| builder.func.dfg.insts[inst].opcode() == Opcode::CallIndirect)
                        .unwrap();
                    let InstructionData::CallIndirect { args, .. } = &builder.func.dfg.insts[call]
                    else {
                        unreachable!()
                    };
                    let arguments = args.as_slice(&builder.func.dfg.value_lists);
                    assert_eq!(arguments.len(), 3);
                    assert_eq!(arguments[2], input, "legacy must receive original bits");
                }
                builder.seal_all_blocks();
                builder.finalize();
            }
            cranelift_codegen::verify_function(
                &context.func,
                &settings::Flags::new(settings::builder()),
            )
            .unwrap();
            context
        }

        struct NegativeProgram {
            _owner: Box<Jit>,
            candidate: BitsFloor,
            legacy: BitsFloor,
        }

        impl NegativeProgram {
            fn candidate(&self, bits: u64) -> u64 {
                // SAFETY: host ISA, exact raw-I64 C ABI and live owning Jit.
                unsafe { (self.candidate)(bits) }
            }
            fn legacy(&self, bits: u64) -> u64 {
                // SAFETY: same signature and owner lifetime as candidate.
                unsafe { (self.legacy)(bits) }
            }
        }

        fn compile_negative(owner: &mut Jit, e: &Engine, name: &str, legacy: bool) -> BitsFloor {
            let module = owner.module.as_mut().unwrap();
            let mut context = negative_context(e, module.isa().default_call_conv(), legacy);
            let id = module
                .declare_function(name, Linkage::Local, &context.func.signature)
                .unwrap();
            module.define_function(id, &mut context).unwrap();
            module.finalize_definitions().unwrap();
            let address = module.get_finalized_function(id);
            module.clear_context(&mut context);
            // SAFETY: signature I64->I64 with the host's C ABI; owner outlives calls.
            unsafe { std::mem::transmute::<*const u8, BitsFloor>(address) }
        }

        fn program(isa: OwnedTargetIsa) -> NegativeProgram {
            let mut builder = JITBuilder::with_isa(isa, default_libcall_names());
            builder.symbol_lookup_fn(Box::new(|name| {
                panic!("Negative unexpectedly needs symbol {name}")
            }));
            let mut owner = owner(JITModule::new(builder), 0);
            let e = engine(vec![Op::Halt]);
            let candidate = compile_negative(&mut owner, &e, "negative_candidate", false);
            let legacy = compile_negative(&mut owner, &e, "negative_legacy", true);
            NegativeProgram {
                _owner: owner,
                candidate,
                legacy,
            }
        }

        fn negative_inputs() -> Vec<u64> {
            // Parent inputs cover signed q/s NaNs, infinities, zeros,
            // subnormals, finite boundaries and deterministic raw random values.
            let mut bits = super::inputs();
            bits.extend([
                0x0000_0000_0000_0001,
                0x8000_0000_0000_0001,
                0x0010_0000_0000_0000,
                0x8010_0000_0000_0000,
                0x3ff0_0000_0000_0000,
                0xbff0_0000_0000_0000,
                0x7fef_ffff_ffff_ffff,
                0xffef_ffff_ffff_ffff,
            ]);
            bits
        }
        fn check(program: &NegativeProgram) {
            for bits in negative_inputs() {
                let expected = program.legacy(std::hint::black_box(bits));
                assert!(
                    expected == 0 || expected == 1.0_f64.to_bits(),
                    "old Negative returned noncanonical bool"
                );
                assert_eq!(
                    expected,
                    Unary::Negative.apply(f64::from_bits(bits)).to_bits()
                );
                assert_eq!(
                    program.candidate(std::hint::black_box(bits)),
                    expected,
                    "Negative {bits:016x}"
                );
            }
        }

        #[test]
        fn negative_actual_gen_matches_old_helper_host() {
            check(&program(host_isa()));
        }

        #[cfg(target_arch = "x86_64")]
        #[test]
        fn negative_actual_gen_matches_old_helper_minimum_sse2() {
            check(&program(controlled_x64_isa(false)));
        }

        #[test]
        fn negative_actual_gen_compiles_aarch64() {
            let mut flags = settings::builder();
            flags.set("opt_level", "none").unwrap();
            let isa = cranelift_codegen::isa::lookup("aarch64-linux-android".parse().unwrap())
                .unwrap()
                .finish(settings::Flags::new(flags))
                .unwrap();
            let e = engine(vec![Op::Halt]);
            let mut context = negative_context(&e, isa.default_call_conv(), false);
            let code = context
                .compile(isa.as_ref(), &mut Default::default())
                .unwrap();
            assert!(!code.code_buffer().is_empty());
            // Formation only; never call foreign target bytes on this host.
        }

        #[test]
        fn negative_region_preserves_rawbits() {
            let mut e = engine(vec![Op::Set(0, Expr { end: 2 }), Op::Halt]);
            e.program.expressions = vec![ExprOp::Slot(1), ExprOp::Unary(Unary::Negative)];
            e.program.expression_starts = vec![0, 0];
            e.jit_compile(0);
            for bits in negative_inputs() {
                let value = f64::from_bits(bits);
                e.slots[1] = value;
                e.values[1] = None;
                assert_eq!(e.jit_run(0, 0, 1, 1), Some(1));
                assert_eq!(
                    e.slots[0].to_bits(),
                    Unary::Negative.apply(value).to_bits(),
                    "region {bits:016x}"
                );
                assert_eq!(
                    e.slots[1].to_bits(),
                    bits,
                    "Negative must not mutate the input slot"
                );
            }
        }

        #[test]
        fn negative_kn_public_parser_produces_real_native_unary() {
            let mut project = crate::studio::document::Document::blank().value().clone();
            let actor_key = project["actors"]["actorsDict"]
                .as_object()
                .unwrap()
                .keys()
                .next()
                .unwrap()
                .clone();
            let actor_id = project["actors"]["actorsDict"][&actor_key]["id"]
                .as_str()
                .unwrap()
                .to_owned();
            project["variables"]["variablesDict"] = serde_json::json!({
                "negative-in": { "id":"negative-in", "name":"negative-in", "value":3.5,
                    "type":"any", "isGlobal":true, "currentEntityId":actor_id,
                    "visible":false, "position":{"x":0,"y":0} },
                "negative-out": { "id":"negative-out", "name":"negative-out", "value":0,
                    "type":"any", "isGlobal":true, "currentEntityId":actor_id,
                    "visible":false, "position":{"x":0,"y":0} }
            });
            project["actors"]["actorsDict"][&actor_key]["nekoBlockJsonList"] = serde_json::json!([{
                "id":"negative-live-start", "type":"on_running_group_activated", "next":{
                    "id":"negative-live-store", "type":"variables_set", "fields":{"variable":"negative-out"},
                    "inputs":{"value":{
                        "id":"negative-live-predicate", "type":"math_number_property", "fields":{"type":"negative"},
                        "inputs":{"num":{
                            "id":"negative-live-read", "type":"variables_get", "fields":{"variable":"negative-in"}
                        }}
                    }}
                }
            }]);
            let program = Program::compile(&project).unwrap();
            assert!(matches!(program.semantics, RuntimeSemantics::KnCurrent));
            assert!(
                program
                    .expressions
                    .iter()
                    .any(|op| matches!(op, ExprOp::Unary(Unary::Negative))),
                "must reach the production Unary through the real KN parser"
            );
            assert!(
                !program
                    .values
                    .iter()
                    .any(|value| matches!(value, ValueExpr::Whole(_))),
                "this fixture must not substitute the distinct Kitten4 typed Whole"
            );
            assert_eq!(program.scripts.len(), 1);
            let entry = program.scripts[0].start;
            let input_slot = program
                .variable_names
                .iter()
                .position(|name| name == "negative-in")
                .unwrap();
            let output_slot = program
                .variable_names
                .iter()
                .position(|name| name == "negative-out")
                .unwrap();
            let mut native = Engine::new(program);
            native.use_virtual_clock();
            native.start();
            assert!(!native.tasks.is_empty());
            let actor = native.tasks[0].actor;
            native.current_task = 0;
            native.enable_jit_profile();
            assert!(matches!(native.program.ops[entry], Op::SetValue(_, _)));
            native.jit_compile(entry);
            for bits in [
                0,
                1_u64 << 63,
                1,
                0x3fe0_0000_0000_0000,
                0x3ff0_0000_0000_0000,
                0x3ff8_0000_0000_0000,
                0x4330_0000_0000_0000,
                0x7fef_ffff_ffff_ffff,
                0x7ff0_0000_0000_0000,
                0xfff0_0000_0000_0000,
                0x7ff0_0000_0000_0001,
                0xfff8_1234_5678_9abc,
            ] {
                let value = f64::from_bits(bits);
                native.slots[input_slot] = value;
                native.values[input_slot] = None;
                assert_eq!(native.jit_run(0, entry, actor, 1), Some(1));
                let Cell::Number(actual) = native.global_value(output_slot) else {
                    panic!("KN Unary output must remain a Number");
                };
                assert_eq!(
                    actual.to_bits(),
                    Unary::Negative.apply(value).to_bits(),
                    "public KN {bits:016x}"
                );
            }
            assert_eq!(native.jit_profile()["delegated_ops"], 0);
            assert_eq!(native.jit_profile()["node_calls"], 0);
        }
    }
}
