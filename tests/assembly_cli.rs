//! Exercise executor selection through the installed CLI argument/parser path.
use assert_cmd::Command;
use predicates::prelude::*;
use serde_json::{Value, json};
use std::{fs, path::Path};
use tempfile::{TempDir, tempdir};

fn fixture() -> TempDir {
    let dir = tempdir().unwrap();
    let mut project = nekoc::bcmkn_compiler::default_template();
    let num = |n| json!({"type":"math_number","fields":{"NUM":n}});
    let get = |id| json!({"type":"variables_get","fields":{"variable":id}});
    let set = |id, value| json!({"type":"variables_set","fields":{"variable":id},"inputs":{"value":value}});
    for id in ["sum", "answer"] {
        project["variables"]["variablesDict"][id] =
            json!({"id":id,"name":id,"value":0,"isGlobal":true});
    }
    let mut first = set("sum", num(2.0));
    first["next"] = json!({"type":"repeat_n_times","inputs":{"times":num(4.0)},"statements":{"DO":{
        "type":"change_variables","fields":{"variable":"sum","method":"increase"},"inputs":{"value":num(3.0)}
    }},"next":{"type":"controls_if","inputs":{"IF0":{
        "type":"logic_compare","fields":{"OP":"GT"},"inputs":{"A":get("sum"),"B":num(10.0)}
    }},"statements":{"DO0":set("answer",json!({"type":"math_arithmetic","fields":{"type":"multiply"},"inputs":{"A":get("sum"),"B":num(3.0)}})),
        "ELSE":set("answer",num(-1.0))}}});
    project["actors"]["actorsDict"]["nekoc-default-actor"]["nekoBlockJsonList"] =
        json!([{"type":"on_running_group_activated","next":first}]);
    fs::write(
        dir.path().join("numeric.json"),
        nekoc::json::to_vec(&project).unwrap(),
    )
    .unwrap();
    dir
}

fn command(dir: &Path) -> Command {
    let mut command = Command::cargo_bin("nekoc").unwrap();
    command.args(["run"]).arg(dir.join("numeric.json"));
    command.args(["--frames", "12", "--seed", "42"]);
    command
}

fn report(dir: &Path, args: &[&str]) -> Value {
    let result = command(dir).args(args).assert().success();
    serde_json::from_slice(&result.get_output().stdout).unwrap()
}

fn strip_executor(mut report: Value) -> Value {
    let object = report.as_object_mut().unwrap();
    object.remove("execution_backend");
    object.remove("assembly_profile");
    report
}

#[test]
fn default_report_shape_stays_unchanged_and_explicit_interpreter_is_reported() {
    let dir = fixture();
    let default = report(dir.path(), &[]);
    assert_eq!(default["schema"], "nekoc-engine-run-v1");
    assert!(default.get("execution_backend").is_none());
    assert!(default.get("assembly_profile").is_none());
    assert_eq!(default["variables"]["sum"], 14.0);
    assert_eq!(default["variables"]["answer"], 42.0);
    let interpreter = report(dir.path(), &["--executor", "interpreter"]);
    assert_eq!(interpreter["execution_backend"], "interpreter");
    assert!(interpreter.get("assembly_profile").is_none());
    assert_eq!(strip_executor(interpreter), default);
}

#[cfg(all(
    target_arch = "x86_64",
    target_pointer_width = "64",
    any(target_os = "windows", target_os = "linux")
))]
#[test]
fn assembly_cli_really_executes_numeric_handlers_and_preserves_the_report() {
    let dir = fixture();
    let interpreter = report(dir.path(), &["--executor", "interpreter"]);
    let assembly = report(dir.path(), &["--executor", "assembly"]);
    assert_eq!(assembly["execution_backend"], "assembly");
    let profile = &assembly["assembly_profile"];
    assert_eq!(profile["available"], true);
    assert!(profile["direct_ops"].as_u64().unwrap() > 0, "{profile}");
    assert!(profile["expression_ops"].as_u64().unwrap() > 0, "{profile}");
    for op in ["set_global", "change_global", "branch"] {
        assert!(
            profile["opcodes"][op].as_u64().unwrap_or(0) > 0,
            "{op}: {profile}"
        );
    }
    assert_eq!(strip_executor(assembly), strip_executor(interpreter));
}

#[cfg(not(all(
    target_arch = "x86_64",
    target_pointer_width = "64",
    any(target_os = "windows", target_os = "linux")
)))]
#[test]
fn unsupported_platform_rejects_assembly_without_publishing_a_different_executor() {
    let dir = fixture();
    command(dir.path())
        .args(["--executor", "assembly"])
        .assert()
        .code(1)
        .stdout("")
        .stderr(predicate::str::contains("assembly execution requires"));
}

#[test]
fn invalid_executor_and_legacy_conflict_fail_argument_validation() {
    let dir = fixture();
    command(dir.path())
        .args(["--executor", "not-a-backend"])
        .assert()
        .code(2)
        .stdout("")
        .stderr(predicate::str::contains("invalid value"));
    for backend in ["interpreter", "jit", "assembly"] {
        // Omit --seed/--frames here so only the executor/legacy conflict can
        // make this fail; unrelated legacy restrictions must not satisfy it.
        Command::cargo_bin("nekoc")
            .unwrap()
            .arg("run")
            .arg(dir.path().join("numeric.json"))
            .args(["--executor", backend, "--legacy-runtime"])
            .assert()
            .code(2)
            .stdout("")
            .stderr(predicate::str::contains("--executor"));
    }
}
