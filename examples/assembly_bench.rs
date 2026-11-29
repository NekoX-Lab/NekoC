//! Local three-backend benchmark. Timing is diagnostic, never a CI assertion.
use anyhow::{Context, Result, ensure};
use clap::Parser;
use nekoc::engine::{Engine, ExecutionBackend, Program};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

#[derive(Parser)]
#[command(about = "Compare interpreter, JIT, and assembly with equal deterministic work")]
struct Args {
    /// Optional owned .bcmkn/.bcm; otherwise use an original numeric-loop fixture.
    input: Option<PathBuf>,
    #[arg(long, default_value_t = 120)]
    frames: usize,
    #[arg(long, default_value_t = 30)]
    warmup: usize,
    #[arg(long, default_value_t = 5)]
    repeats: usize,
    #[arg(long, default_value_t = 100_000)]
    instructions: usize,
    #[arg(long, default_value_t = 42)]
    seed: u64,
    /// Write the verified JSON report to this path as well as stdout.
    #[arg(long)]
    out: Option<PathBuf>,
}

fn numeric_project() -> nekoc::json::Json {
    let mut project = nekoc::bcmkn_compiler::default_template();
    let num = |n| json!({"type":"math_number","fields":{"NUM":n}});
    let get = |id| json!({"type":"variables_get","fields":{"variable":id}});
    let set = |id, value| json!({"type":"variables_set","fields":{"variable":id},"inputs":{"value":value}});
    let change = |id, value| json!({"type":"change_variables","fields":{"variable":id,"method":"increase"},"inputs":{"value":value}});
    for id in ["tick", "sum"] {
        project["variables"]["variablesDict"][id] =
            json!({"id":id,"name":id,"value":0,"isGlobal":true});
    }
    // The bundled template's first actor is used rather than depending on its id.
    let actor = project["actors"]["actorsDict"]
        .as_object_mut()
        .expect("bundled actors")
        .values_mut()
        .next()
        .expect("bundled actor");
    let mut reset = set("tick", num(0.0));
    reset["next"] = change("sum", num(2.0));
    let branch = json!({"type":"controls_if","inputs":{"IF0":{
        "type":"logic_compare","fields":{"OP":"GTE"},"inputs":{"A":get("tick"),"B":num(64.0)}
    }},"statements":{"DO0":reset,"ELSE":change("sum",get("tick"))}});
    let mut increment = change("tick", num(1.0));
    increment["next"] = branch;
    actor["nekoBlockJsonList"] = json!([{"type":"on_running_group_activated","next":{
        "type":"warp","statements":{"DO":{"type":"repeat_forever","statements":{"DO":increment}}}
    }}]);
    project
}

fn checksum(value: &Value) -> Result<String> {
    Ok(format!("{:x}", Sha256::digest(nekoc::json::to_vec(value)?)))
}

fn name(backend: ExecutionBackend) -> &'static str {
    match backend {
        ExecutionBackend::Interpreter => "interpreter",
        ExecutionBackend::Jit => "jit",
        ExecutionBackend::Assembly => "assembly",
    }
}

#[derive(Default)]
struct Work {
    instructions: usize,
    ticks: usize,
    budget_yields: usize,
    active_frames: usize,
    line_values: usize,
}

impl Work {
    fn json(&self) -> Value {
        json!({"instructions":self.instructions,"ticks":self.ticks,
            "budget_yields":self.budget_yields,"active_frames":self.active_frames,
            "line_values":self.line_values})
    }
}

fn advance(vm: &mut Engine, fuel: usize) -> Result<nekoc::engine::Frame> {
    // Virtual clock disables the wall-time cutoff; fuel still limits every frame.
    vm.advance(1.0 / 60.0, fuel, Duration::from_secs(5))
}

fn run(project: &Value, backend: ExecutionBackend, args: &Args) -> Result<(Value, Value)> {
    // Compilation, backend setup, start, and warmup are deliberately outside timing.
    let mut vm = Engine::new(Program::compile(project)?);
    vm.set_execution_backend(backend)?;
    ensure!(
        vm.execution_backend() == backend,
        "requested {} backend was not selected",
        name(backend)
    );
    vm.use_virtual_clock();
    vm.set_random_seed(args.seed);
    vm.start();
    for frame in 0..args.warmup {
        let result = advance(&mut vm, args.instructions)
            .with_context(|| format!("{} warmup frame {frame}", name(backend)))?;
        vm.recycle_lines(result.lines);
    }
    // Direct counters remain enabled; optional per-reason profiling stays off.
    let before = vm.assembly_profile();
    let mut elapsed = Duration::ZERO;
    let mut work = Work::default();
    for frame in 0..args.frames {
        let started = Instant::now();
        let result = advance(&mut vm, args.instructions);
        elapsed += started.elapsed();
        let result = result.with_context(|| format!("{} measured frame {frame}", name(backend)))?;
        work.instructions += result.instructions;
        work.ticks += result.ticks;
        work.budget_yields += usize::from(result.budget_yield);
        work.active_frames += usize::from(result.active != 0);
        work.line_values += result.lines.len();
        vm.recycle_lines(result.lines);
    }
    let after = vm.assembly_profile();
    let counter =
        |field: &str| after[field].as_u64().unwrap_or(0) - before[field].as_u64().unwrap_or(0);
    let assembly = json!({"entries":counter("entries"),"direct_ops":counter("direct_ops"),
        "expression_ops":counter("expression_ops"),"slow_ops":counter("slow_ops")});
    let state =
        json!({"debug":vm.debug_snapshot(),"precise":vm.jit_debug_snapshot(),"work":work.json()});
    let sample = json!({"backend":name(backend),"advance_us":elapsed.as_secs_f64()*1_000_000.0,
        "work":work.json(),"state_sha256":checksum(&state)?,"assembly":assembly});
    Ok((sample, state))
}

fn main() -> Result<()> {
    let args = Args::parse();
    ensure!(
        args.frames > 0 && args.repeats > 0 && args.instructions > 0,
        "frames, repeats, and instructions must be positive"
    );
    ensure!(
        args.frames.checked_add(args.warmup).is_some(),
        "frame count overflow"
    );
    let project = if let Some(path) = &args.input {
        let loaded = nekoc::project::load_project(path)?;
        if nekoc::kitten4::is_kitten4(&loaded.value) {
            nekoc::kitten4::to_neko(&loaded.value)?
        } else {
            loaded.value
        }
    } else {
        numeric_project()
    };
    let orders = [
        [
            ExecutionBackend::Interpreter,
            ExecutionBackend::Jit,
            ExecutionBackend::Assembly,
        ],
        [
            ExecutionBackend::Assembly,
            ExecutionBackend::Jit,
            ExecutionBackend::Interpreter,
        ],
        [
            ExecutionBackend::Jit,
            ExecutionBackend::Assembly,
            ExecutionBackend::Interpreter,
        ],
        [
            ExecutionBackend::Interpreter,
            ExecutionBackend::Assembly,
            ExecutionBackend::Jit,
        ],
        [
            ExecutionBackend::Assembly,
            ExecutionBackend::Interpreter,
            ExecutionBackend::Jit,
        ],
        [
            ExecutionBackend::Jit,
            ExecutionBackend::Interpreter,
            ExecutionBackend::Assembly,
        ],
    ];
    let mut reference: Option<Value> = None;
    let mut samples = Vec::new();
    for repeat in 0..args.repeats {
        for (position, backend) in orders[repeat % orders.len()].into_iter().enumerate() {
            eprintln!("repeat {}/{}, {}", repeat + 1, args.repeats, name(backend));
            let (mut sample, state) = run(&project, backend, &args)?;
            if let Some(expected) = &reference {
                ensure!(
                    expected == &state,
                    "{} repeat {} differs from reference state/work ({} vs {}); no benchmark report published",
                    name(backend),
                    repeat + 1,
                    checksum(expected)?,
                    checksum(&state)?
                );
            } else {
                reference = Some(state);
            }
            if args.input.is_none() && backend == ExecutionBackend::Assembly {
                ensure!(
                    sample["assembly"]["direct_ops"].as_u64().unwrap_or(0) > 0,
                    "default numeric fixture did not execute assembly directly"
                );
            }
            sample["repeat"] = json!(repeat + 1);
            sample["order"] = json!(position + 1);
            samples.push(sample);
        }
    }
    let medians: serde_json::Map<String, Value> = ["interpreter", "jit", "assembly"]
        .into_iter()
        .map(|backend| {
            let mut times: Vec<_> = samples
                .iter()
                .filter(|sample| sample["backend"] == backend)
                .map(|sample| sample["advance_us"].as_f64().unwrap())
                .collect();
            times.sort_by(f64::total_cmp);
            let middle = times.len() / 2;
            let median = if times.len().is_multiple_of(2) {
                (times[middle - 1] + times[middle]) / 2.0
            } else {
                times[middle]
            };
            (backend.to_owned(), json!(median))
        })
        .collect();
    let report = json!({
        "benchmark":"assembly-three-backend-v1","verified_final_state_and_work":true,
        "input":args.input.as_ref().map(|path|path.display().to_string()),
        "fixture":if args.input.is_none(){Some("owned-numeric-branch-loop-v1")}else{None},
        "project_sha256":checksum(&project)?,"arch":std::env::consts::ARCH,"os":std::env::consts::OS,
        "debug_assertions":cfg!(debug_assertions),"profile":if cfg!(debug_assertions){"debug"}else{"release"},
        "frames":args.frames,"warmup":args.warmup,"repeats":args.repeats,
        "seed":args.seed,"dt":1.0/60.0,"instructions_per_frame":args.instructions,
        "median_advance_us":medians,"samples":samples,
        "scope":"Only advance() wall time; compilation, setup, warmup, frame recycling, snapshots and hashing excluded. Final state/work equality is not per-frame renderer parity. No timed optional fallback profiling."
    });
    let output = serde_json::to_string_pretty(&report)?;
    if let Some(path) = args.out {
        std::fs::write(&path, &output).with_context(|| format!("write {}", path.display()))?;
    }
    println!("{output}");
    Ok(())
}
