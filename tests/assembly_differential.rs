//! The assembly tier must preserve each interpreter instruction boundary, not
//! merely the final result. Keep these deterministic and independent of timing.
use nekoc::engine::{Engine, ExecutionBackend, Program};

#[cfg(not(all(
    target_arch = "x86_64",
    target_pointer_width = "64",
    any(target_os = "windows", target_os = "linux")
)))]
#[test]
fn unavailable_assembly_is_reported_instead_of_silently_selecting_another_tier() {
    let project = nekoc::bcmkn_compiler::default_template();
    let mut engine = Engine::new(Program::compile(&project).unwrap());
    engine
        .set_execution_backend(ExecutionBackend::Interpreter)
        .unwrap();
    assert!(
        engine
            .set_execution_backend(ExecutionBackend::Assembly)
            .is_err()
    );
    assert_eq!(engine.execution_backend(), ExecutionBackend::Interpreter);
    assert_eq!(engine.assembly_profile()["available"], false);
}

#[cfg(all(
    target_arch = "x86_64",
    target_pointer_width = "64",
    any(target_os = "windows", target_os = "linux")
))]
mod supported {
    use super::*;
    use nekoc::engine::encode_frame;
    use serde_json::{Value, json};
    use std::time::Duration;

    const BUDGETS: [usize; 4] = [1, 2, 17, 997];
    const ACTOR: &str = "nekoc-default-actor";

    fn num(n: f64) -> Value {
        json!({"type":"math_number","fields":{"NUM":n}})
    }
    fn text(s: &str) -> Value {
        json!({"type":"text","fields":{"TEXT":s}})
    }
    fn get(id: &str) -> Value {
        json!({"type":"variables_get","fields":{"variable":id}})
    }
    fn set(id: &str, value: Value) -> Value {
        json!({"type":"variables_set","fields":{"variable":id},"inputs":{"value":value}})
    }
    fn change(id: &str, value: Value) -> Value {
        json!({"type":"change_variables","fields":{"variable":id,"method":"increase"},"inputs":{"value":value}})
    }
    fn arithmetic(op: &str, a: Value, b: Value) -> Value {
        json!({"type":"math_arithmetic","fields":{"type":op},"inputs":{"A":a,"B":b}})
    }
    fn compare(op: &str, a: Value, b: Value) -> Value {
        json!({"type":"logic_compare","fields":{"OP":op},"inputs":{"A":a,"B":b}})
    }
    fn chain(ops: Vec<Value>) -> Value {
        ops.into_iter()
            .rev()
            .reduce(|next, mut op| {
                op["next"] = next;
                op
            })
            .unwrap()
    }
    fn project(body: Value, variables: &[&str]) -> Value {
        let mut p = nekoc::studio::document::Document::blank().value().clone();
        for id in variables {
            p["variables"]["variablesDict"][id] =
                json!({"id":id,"name":id,"value":0,"isGlobal":true});
        }
        p["actors"]["actorsDict"][ACTOR]["nekoBlockJsonList"] =
            json!([{"type":"on_running_group_activated","next":body}]);
        p
    }
    fn add_hat(p: &mut Value, hat: Value) {
        p["actors"]["actorsDict"][ACTOR]["nekoBlockJsonList"]
            .as_array_mut()
            .unwrap()
            .push(hat);
    }
    fn declare(id: &str) -> Value {
        json!({"type":"script_variables","inputs":{"PARAMS0":{"type":"script_variables_param","fields":{"TEXT":id}}}})
    }
    fn local(id: &str) -> Value {
        json!({"type":"script_variables_value","fields":{"TEXT":id}})
    }
    fn local_field(id: &str) -> String {
        json!({"name":id,"type":"NEKO_SCRIPT_VARIABLE_TYPE-test"}).to_string()
    }
    fn set_local(id: &str, value: Value) -> Value {
        set(&local_field(id), value)
    }
    fn list(id: &str) -> Value {
        json!({"type":"pure_list_get","fields":{"list":id}})
    }
    fn append(target: Value, value: Value) -> Value {
        json!({"type":"list_append","inputs":{"list":target,"list_item_value":value}})
    }
    fn wait() -> Value {
        json!({"type":"wait","inputs":{"time":num(0.0)}})
    }
    fn call(id: &str, reporter: bool) -> Value {
        json!({"type":if reporter {"procedures_2_callreturn"} else {"procedures_2_callnoreturn"},
            "mutation":format!("<mutation def_id=\"{id}\"/>")})
    }
    fn procedure(p: &mut Value, id: &str, body: Value) {
        p["procedures"]["proceduresDict"][id] = json!({"params":[],
            "nekoBlockJsonList":[{"type":"procedures_2_defnoreturn","statements":{"STACK":body}}]});
    }

    fn normalized(bytes: &[u8]) -> (Value, Vec<u8>) {
        let length = u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize;
        let mut metadata: Value = serde_json::from_slice(&bytes[4..4 + length]).unwrap();
        // Compare budget_yield separately; only elapsed wall time is unobservable.
        metadata.as_object_mut().unwrap().remove("execute_us");
        (metadata, bytes[4 + length..].to_vec())
    }

    fn engine(p: &Value, backend: ExecutionBackend) -> Engine {
        let mut vm = Engine::new(Program::compile(p).unwrap());
        vm.set_execution_backend(backend).unwrap();
        assert_eq!(vm.execution_backend(), backend);
        if backend == ExecutionBackend::Assembly {
            vm.enable_assembly_profile();
        }
        vm.set_random_seed(42);
        vm.use_virtual_clock();
        vm
    }

    /// Return the assembly VM from the second run for independent expected-value
    /// assertions. Matching two wrong outcomes is insufficient on its own.
    fn differential(p: &Value, budget: usize, error: Option<&str>, input: bool) -> Engine {
        let mut reference = engine(p, ExecutionBackend::Interpreter);
        let mut assembly = engine(p, ExecutionBackend::Assembly);
        for restart in 0..2 {
            reference.start();
            assembly.start();
            let mut finished = false;
            let mut failed = false;
            for frame in 0..4096 {
                // Exercise held-state and event delivery identically, including
                // a key release before completion under small instruction slices.
                if input && matches!(frame, 3 | 6) {
                    for vm in [&mut reference, &mut assembly] {
                        if frame == 3 {
                            vm.set_pressed_keys(["32".to_owned()]);
                        } else {
                            vm.set_pressed_keys(Vec::<String>::new());
                        }
                    }
                }
                let a = reference.advance(1.0 / 60.0, budget, Duration::from_secs(5));
                let b = assembly.advance(1.0 / 60.0, budget, Duration::from_secs(5));
                let context = format!("budget={budget}, restart={restart}, frame={frame}");
                assert_eq!(
                    reference.debug_snapshot(),
                    assembly.debug_snapshot(),
                    "{context}"
                );
                assert_eq!(
                    reference.jit_debug_snapshot(),
                    assembly.jit_debug_snapshot(),
                    "{context}"
                );
                assert_eq!(
                    reference.active_tasks(),
                    assembly.active_tasks(),
                    "{context}"
                );
                match (a, b) {
                    (Ok(a), Ok(b)) => {
                        assert_eq!(a.instructions, b.instructions, "fuel: {context}");
                        assert_eq!(a.budget_yield, b.budget_yield, "yield: {context}");
                        assert_eq!(
                            normalized(&encode_frame(&a).unwrap()),
                            normalized(&encode_frame(&b).unwrap()),
                            "wire: {context}"
                        );
                        reference.recycle_lines(a.lines);
                        assembly.recycle_lines(b.lines);
                        // Flush deferred removals/frame pulses and scheduled input.
                        if reference.active_tasks() == 0 && frame >= 12 {
                            finished = true;
                            break;
                        }
                    }
                    (Err(a), Err(b)) => {
                        assert_eq!(format!("{a:#}"), format!("{b:#}"), "{context}");
                        assert!(
                            format!("{a:#}").contains(error.expect("unexpected error")),
                            "{a:#}: {context}"
                        );
                        failed = true;
                        break;
                    }
                    (a, b) => panic!(
                        "different outcomes: {:?} <> {:?}; {context}",
                        a.err(),
                        b.err()
                    ),
                }
            }
            assert_eq!(
                failed,
                error.is_some(),
                "budget={budget}, restart={restart}"
            );
            assert!(
                failed || finished,
                "fixture failed to finish: budget={budget}, restart={restart}"
            );
            assert_eq!(assembly.execution_backend(), ExecutionBackend::Assembly);
        }
        let profile = assembly.assembly_profile();
        assert_eq!(profile["available"], true, "{profile}");
        assert!(profile["entries"].as_u64().unwrap() > 0, "{profile}");
        assert!(
            profile["direct_ops"].as_u64().unwrap() > 0,
            "all-slow-path assembly: {profile}"
        );
        assembly
    }

    #[test]
    fn scalar_control_flow_executes_every_direct_opcode_across_instruction_slices() {
        let p = project(
            chain(vec![
                set("sum", num(0.0)),
                declare("n"),
                set_local("n", num(0.0)),
                json!({"type":"repeat_n_times","inputs":{"times":num(12.0)},"statements":{"DO":chain(vec![
                    change(&local_field("n"), num(1.0)),
                    json!({"type":"controls_if","inputs":{"IF0":compare("GT",local("n"),num(6.0))},"statements":{
                        "DO0":change("sum",arithmetic("multiply",local("n"),num(2.0))),
                        "ELSE":change("sum",local("n"))}}),
                    set("last", arithmetic("minus", local("n"), num(1.0))),
                ])}}),
            ]),
            &["sum", "last"],
        );
        for budget in BUDGETS {
            let vm = differential(&p, budget, None, false);
            assert_eq!(vm.variable_text("sum"), "135");
            assert_eq!(vm.variable_text("last"), "11");
            let profile = vm.assembly_profile();
            assert!(profile["expression_ops"].as_u64().unwrap() > 0, "{profile}");
            for opcode in [
                "set_global",
                "change_global",
                "set_local",
                "change_local",
                "jump",
                "branch",
            ] {
                assert!(
                    profile["opcodes"][opcode].as_u64().unwrap_or(0) > 0,
                    "missing {opcode}: {profile}"
                );
            }
        }
    }

    #[test]
    fn nonfinite_values_and_negative_zero_keep_their_exact_cells() {
        let p = project(
            chain(vec![
                set("zero", num(0.0)),
                set(
                    "negative_zero",
                    arithmetic("multiply", get("zero"), num(-1.0)),
                ),
                set("nan", arithmetic("divide", get("zero"), get("zero"))),
                set("inf", arithmetic("divide", num(1.0), get("zero"))),
                set("negative_inf", arithmetic("divide", num(-1.0), get("zero"))),
                set("overflow", arithmetic("multiply", num(1e308), num(1e308))),
                set("after", num(7.0)),
            ]),
            &[
                "zero",
                "negative_zero",
                "nan",
                "inf",
                "negative_inf",
                "overflow",
                "after",
            ],
        );
        for budget in BUDGETS {
            let vm = differential(&p, budget, None, false);
            assert_eq!(vm.variable_text("nan"), "NaN");
            assert_eq!(vm.variable_text("inf"), "Infinity");
            assert_eq!(vm.variable_text("negative_inf"), "-Infinity");
            assert_eq!(vm.variable_text("overflow"), "Infinity");
            let zero_slot = vm
                .program
                .variable_names
                .iter()
                .position(|id| id == "negative_zero")
                .unwrap();
            assert_eq!(
                vm.numeric_variables()[zero_slot].to_bits(),
                (-0.0f64).to_bits()
            );
            assert_eq!(vm.variable_text("after"), "7");
        }
    }

    #[test]
    fn typed_cells_and_list_aliases_survive_slow_paths_and_restart() {
        let mut p = project(
            chain(vec![
                set("out", num(5.0)),
                declare("alias"),
                set_local("alias", list("items")),
                append(list("outer"), local("alias")),
                append(local("alias"), text("猫😀")),
                set("out", text("boxed")),
                set("out", num(9.0)),
                append(list("items"), get("out")),
            ]),
            &["out"],
        );
        for id in ["items", "outer"] {
            p["variables"]["variablesDict"][id] =
                json!({"id":id,"name":id,"type":"list","value":[],"isGlobal":true});
        }
        for budget in BUDGETS {
            let vm = differential(&p, budget, None, false);
            assert_eq!(vm.variable_text("out"), "9");
            assert!(vm.assembly_profile()["slow_ops"].as_u64().unwrap() > 0);
            assert_eq!(vm.debug_snapshot()["lists"]["items"], json!(["猫😀", 9.0]));
            assert_eq!(
                vm.debug_snapshot()["lists"]["outer"],
                json!([["猫😀", 9.0]])
            );
        }
    }

    #[test]
    fn calls_broadcast_wait_clones_and_input_preserve_scheduler_state() {
        let mut p = project(
            chain(vec![
                set("sum", num(1.0)),
                call("work", false),
                json!({"type":"self_broadcast_and_wait","inputs":{"message":text("work")}}),
                json!({"type":"mirror","fields":{"sprite":"__self"}}),
                wait(),
                change("sum", num(1.0)),
            ]),
            &["sum", "keys", "clones"],
        );
        procedure(
            &mut p,
            "work",
            chain(vec![
                change("sum", num(2.0)),
                wait(),
                change("sum", num(3.0)),
            ]),
        );
        add_hat(
            &mut p,
            json!({"type":"self_listen","inputs":{"message":{"type":"broadcast_input","fields":{"message":"work"}}},
            "statements":{"DO":chain(vec![wait(),change("sum",num(4.0))])}}),
        );
        add_hat(
            &mut p,
            json!({"type":"start_as_a_mirror","statements":{"DO":chain(vec![
            change("clones",num(1.0)),wait(),json!({"type":"dispose_clone"})])}}),
        );
        add_hat(
            &mut p,
            json!({"type":"on_keydown","fields":{"key":"32","type":"down"},"next":change("keys",num(1.0))}),
        );
        for budget in BUDGETS {
            let vm = differential(&p, budget, None, true);
            assert_eq!(vm.variable_text("sum"), "11");
            assert_eq!(vm.variable_text("clones"), "1");
            assert!(vm.assembly_profile()["slow_ops"].as_u64().unwrap() > 0);
        }
    }

    #[test]
    fn side_effecting_reporter_rhs_is_evaluated_once_across_task_growth() {
        let mut p = project(
            chain(vec![
                set("calls", num(0.0)),
                set("out", arithmetic("add", call("value", true), num(2.0))),
                set("after", arithmetic("multiply", get("out"), num(2.0))),
            ]),
            &["calls", "out", "after"],
        );
        procedure(
            &mut p,
            "value",
            chain(vec![
                change("calls", num(1.0)),
                json!({"type":"mirror","fields":{"sprite":"__self"}}),
                json!({"type":"procedures_2_return_value","inputs":{"VALUE":num(5.0)}}),
            ]),
        );
        for budget in BUDGETS {
            let vm = differential(&p, budget, None, false);
            assert_eq!(vm.variable_text("calls"), "1");
            assert_eq!(vm.variable_text("out"), "7");
            assert_eq!(vm.variable_text("after"), "14");
            assert!(vm.assembly_profile()["slow_ops"].as_u64().unwrap() > 0);
        }
    }

    #[test]
    fn failed_k4_rhs_preserves_target_source_error_and_unexecuted_successor() {
        let source: Value =
            serde_json::from_str(include_str!("fixtures/kitten4/actor-variables.bcm")).unwrap();
        let provenance = nekoc::kitten4::to_neko(&source).unwrap()["_nekocKitten4"].clone();
        for operation in ["set", "change"] {
            let bad = json!({"id":"assembly-bad-index","type":"list_item","fields":{"item":"any"},"inputs":{
                "list":list("items"),"list_index":call("bad_index",true)}});
            let mut failing = if operation == "set" {
                set("out", bad)
            } else {
                change("out", bad)
            };
            failing["id"] = json!("assembly-failed-write");
            let mut p = project(
                chain(vec![
                    set("out", num(7.0)),
                    set("before", num(1.0)),
                    failing,
                    set("after", num(1.0)),
                ]),
                &["out", "before", "after", "effects"],
            );
            p["_nekocKitten4"] = provenance.clone();
            p["variables"]["variablesDict"]["items"] =
                json!({"id":"items","type":"list","isGlobal":true,"value":[2]});
            procedure(
                &mut p,
                "bad_index",
                chain(vec![
                    set("effects", num(1.0)),
                    json!({"type":"procedures_2_return_value","inputs":{"VALUE":arithmetic("divide",num(0.0),num(0.0))}}),
                ]),
            );
            for budget in BUDGETS {
                let vm = differential(&p, budget, Some("invalid non-finite list index"), false);
                assert_eq!(vm.variable_text("out"), "7");
                assert_eq!(vm.variable_text("before"), "1");
                assert_eq!(vm.variable_text("after"), "0");
                assert_eq!(vm.variable_text("effects"), "1");
                assert!(vm.assembly_profile()["slow_ops"].as_u64().unwrap() > 0);
            }
        }
    }
}
