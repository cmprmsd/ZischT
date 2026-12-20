use super::*;

fn todos(arguments: Value) -> Vec<Todo> {
    parse(&arguments.to_string()).unwrap()
}

fn ids(operation: &Operation) -> Vec<String> {
    match operation {
        Operation::CreateTodoList(create) => create.initial_todos.iter().map(|t| t.id.clone()).collect(),
        Operation::UpdatePendingTodos(update) => {
            update.updated_pending_todos.iter().map(|t| t.id.clone()).collect()
        }
        Operation::MarkTodosCompleted(marked) => marked.todo_ids.clone(),
    }
}

#[test]
fn bounds_are_repaired() {
    let item = |title: &str| json!({"title": title, "status": "pending"});
    let many: Vec<Value> = (0..51).map(|n| item(&format!("step {n}"))).collect();
    assert!(parse(&json!({"todos": many}).to_string()).unwrap_err().contains("50"));
    let fifty: Vec<Value> = (0..50).map(|n| item(&format!("step {n}"))).collect();
    assert_eq!(todos(json!({ "todos": fifty })).len(), 50);

    let long = parse(&json!({"todos": [item(&"t".repeat(201))]}).to_string());
    assert!(long.unwrap_err().contains("200"));
    assert!(parse(&json!({"todos": [item(&"t".repeat(200))]}).to_string()).is_ok());
    let two_lines = parse(&json!({"todos": [item("a\nb")]}).to_string());
    assert!(two_lines.unwrap_err().contains("one line"));
    let described = json!({"todos": [{"title": "a", "status": "pending", "description": "d".repeat(1_001)}]});
    assert!(parse(&described.to_string()).unwrap_err().contains("1000"));
    let status = json!({"todos": [{"title": "a", "status": "done"}]});
    assert!(parse(&status.to_string()).unwrap_err().contains("in_progress"));
    let twice = json!({"todos": [{"id": "x", "title": "a"}, {"id": "x", "title": "b"}]});
    assert!(parse(&twice.to_string()).unwrap_err().contains("two todos"));
    assert!(parse("{}").is_err());
}

#[test]
fn a_first_list_is_created_with_fresh_ids() {
    let mut lists = TodoLists::default();
    let operations = lists.update(todos(json!({"todos": [
        {"title": "b", "status": "pending"},
        {"title": "a", "status": "in_progress"},
        {"id": "own", "title": "c", "status": "completed"},
    ]})));
    assert_eq!(operations.len(), 2, "{operations:?}");
    // Completed first (marked next), then the in-progress item, then the rest.
    assert_eq!(ids(&operations[0]), ["own", "t2", "t1"]);
    assert_eq!(ids(&operations[1]), ["own"]);
    let current = lists.current().unwrap();
    assert_eq!(current.completed.len(), 1);
    assert_eq!(current.pending[0].title, "a");
    assert!(lists.result_text().contains("- t2 [in_progress] a"));
    assert_eq!(lists.arguments()["todos"][0]["status"], "completed");
}

#[test]
fn marking_done_only_marks() {
    let mut lists = TodoLists::default();
    lists.update(todos(json!({"todos": [
        {"title": "a", "status": "in_progress"},
        {"title": "b", "status": "pending"},
    ]})));
    // By title, without ids.
    let operations = lists.update(todos(json!({"todos": [
        {"title": "a", "status": "completed"},
        {"title": "b", "status": "in_progress"},
    ]})));
    assert_eq!(operations.len(), 1, "{operations:?}");
    assert!(matches!(operations[0], Operation::MarkTodosCompleted(_)));
    assert_eq!(ids(&operations[0]), ["t1"]);

    // Nothing changed: one empty mark, which the terminal ignores.
    let operations = lists.update(todos(json!({"todos": [
        {"id": "t1", "title": "a", "status": "completed"},
        {"id": "t2", "title": "b", "status": "in_progress"},
    ]})));
    assert_eq!(operations.len(), 1);
    assert!(ids(&operations[0]).is_empty());
}

#[test]
fn changed_pending_items_replace_the_pending_list() {
    let mut lists = TodoLists::default();
    lists.update(todos(json!({"todos": [
        {"title": "a", "status": "in_progress"},
        {"title": "b", "status": "pending"},
    ]})));
    let operations = lists.update(todos(json!({"todos": [
        {"id": "t1", "title": "a", "status": "in_progress"},
        {"title": "new", "status": "pending"},
    ]})));
    assert_eq!(operations.len(), 1);
    assert!(matches!(operations[0], Operation::UpdatePendingTodos(_)));
    assert_eq!(ids(&operations[0]), ["t1", "t3"]);
}

#[test]
fn reopening_or_a_new_list_starts_a_new_list() {
    let mut lists = TodoLists::default();
    lists.update(todos(json!({"todos": [{"title": "a", "status": "completed"}]})));
    let operations = lists.update(todos(json!({"todos": [{"id": "t1", "title": "a", "status": "pending"}]})));
    assert!(matches!(operations[0], Operation::CreateTodoList(_)), "{operations:?}");
    let operations = lists.update(todos(json!({"todos": [{"title": "other", "status": "pending"}]})));
    assert!(matches!(operations[0], Operation::CreateTodoList(_)), "{operations:?}");
    assert_eq!(ids(&operations[0]), ["t2"]);
}

#[test]
fn replay_matches_the_terminal() {
    let mut lists = TodoLists::default();
    // An update before any list makes one; a mark without a list is ignored.
    lists.apply(&Operation::MarkTodosCompleted(MarkTodosCompleted {
        todo_ids: vec!["x".into()],
    }));
    assert!(lists.current().is_none());
    lists.apply(&Operation::UpdatePendingTodos(UpdatePendingTodos {
        updated_pending_todos: vec![TodoItem {
            id: "x".into(),
            title: "x".into(),
            description: String::new(),
        }],
    }));
    lists.apply(&Operation::MarkTodosCompleted(MarkTodosCompleted {
        todo_ids: vec!["x".into(), "unknown".into()],
    }));
    let current = lists.current().unwrap();
    assert_eq!(current.completed.len(), 1);
    assert!(current.pending.is_empty());
}
