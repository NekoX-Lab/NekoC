//! Trace gates keep diagnostics out of ordinary execution without changing events.
use super::*;

fn engine() -> Engine {
    let document = crate::studio::document::Document::blank();
    let mut program = Program::compile(document.value()).unwrap();
    program.ops = vec![Op::Halt];
    program.sources = vec!["trace-pc".into()];
    program.scripts = vec![Script {
        hat: "trace-hat".into(),
        actor: 1,
        event: ScriptEvent::Start,
        start: 0,
    }];
    program.initial_lists = vec![vec![Cell::Number(1.0)], vec![]];
    program.list_names = vec!["first".into(), "second".into()];
    let mut engine = Engine::new(program);
    engine.start();
    engine
}

#[test]
fn disabled_trace_does_not_observe_tasks_or_borrow_list_storage() {
    let mut engine = engine();
    let list = engine.lists[0].clone();
    // Any attempt to build the length snapshot would panic on this live borrow.
    let _exclusive = list.borrow_mut();
    assert!(engine.trace_list_lengths().is_none());
    // Invalid indices are deliberately safe only because disabled trace does
    // not inspect task/source state or enter its snapshot-producing worker.
    engine.trace_task("block", usize::MAX, Some(usize::MAX));
    engine.trace_list_changes(usize::MAX, usize::MAX, None);
    assert!(engine.oracle_events.is_none());
    assert!(!engine.oracle_trace_truncated());
}

#[test]
fn enabled_trace_keeps_complete_ordered_events_and_list_before_after_lengths() {
    let mut engine = engine();
    engine.trace_blocks();
    engine.trace_task("resume", 0, None);
    engine.trace_task("block", 0, Some(0));
    let lengths = engine.trace_list_lengths();
    assert_eq!(lengths, Some(vec![1, 0]));
    engine.lists[0].borrow_mut().push(Cell::Number(2.0));
    engine.lists[1].borrow_mut().push(Cell::Null);
    engine.trace_list_changes(0, 0, lengths);
    let common = serde_json::json!({"frame":1,"entity":engine.sprites[1].id,
        "hat":"trace-hat","pc":0});
    let expected: Vec<_> = [
        serde_json::json!({"event":"resume","block":null}),
        serde_json::json!({"event":"block","block":"trace-pc"}),
        serde_json::json!({"event":"list","block":"trace-pc","list":"first","before":1,"length":2}),
        serde_json::json!({"event":"list","block":"trace-pc","list":"second","before":0,"length":1}),
    ].into_iter().map(|mut event| {
        event.as_object_mut().unwrap().extend(common.as_object().unwrap().clone());
        event
    }).collect();
    assert_eq!(engine.take_oracle_events(), expected);
    assert!(engine.take_oracle_events().is_empty());

    engine.trace_block_filter(["other-pc".into()]);
    let lengths = engine.trace_list_lengths();
    engine.trace_task("block", 0, Some(0));
    engine.lists[0].borrow_mut().push(Cell::Null);
    engine.trace_list_changes(0, 0, lengths);
    assert!(engine.take_oracle_events().is_empty());
    // The block filter does not suppress scheduling observations.
    engine.trace_task("resume", 0, None);
    assert_eq!(engine.take_oracle_events().len(), 1);

    engine.trace_block_filter(["trace-pc".into()]);
    engine.trace_task("block", 0, Some(0));
    let events = engine.take_oracle_events();
    assert_eq!(events[0]["entityScalars"], serde_json::json!({}));
}

#[test]
fn trace_cap_stops_before_observing_task_or_updating_a_list_event() {
    let mut engine = engine();
    engine.trace_blocks();
    engine.oracle_events = Some(vec![Value::Null; 500_000]);
    let lengths = engine.trace_list_lengths();
    engine.lists[0].borrow_mut().push(Cell::Null);
    engine.trace_list_changes(usize::MAX, 0, lengths);
    assert!(engine.oracle_trace_truncated());
    let events = engine.take_oracle_events();
    assert_eq!(events.len(), 500_000);
    assert!(events.iter().all(Value::is_null));
}
