//! `update_todos`: the model's todo list, shown by the terminal in the agent
//! view (tools §3.3).
//!
//! The terminal has no todo tool. The server writes `Message.update_todos`
//! into the task, and the terminal keeps a stack of lists from those
//! messages: `create_todo_list` pushes a new list, `update_pending_todos`
//! replaces the last list's pending items, `mark_todos_completed` moves
//! pending items to its completed ones; the first pending item is "in
//! progress". Nothing comes back, so the server answers the call itself.
//!
//! The model always sends the whole list with a status per item. The server
//! keeps no state between requests: it replays the history's `update_todos`
//! messages exactly as the terminal does ([`TodoLists::apply`]), and turns
//! the model's list into the operations that lead from the current list to
//! it ([`TodoLists::update`]). Item ids are the model's when it gives them;
//! otherwise an item with the same title in the current list keeps its id,
//! and a new item gets the next free `t<n>`.

use std::collections::HashSet;

use serde::Deserialize;
use serde_json::{json, Value};
use warp_multi_agent_api::message::update_todos::Operation;
use warp_multi_agent_api::{CreateTodoList, MarkTodosCompleted, TodoItem, UpdatePendingTodos};

use super::{object, read_arguments, CallError, RepairKind};
use crate::agent::attachments::{cut, line};
use crate::provider::ToolSpec;

pub const UPDATE_TODOS: &str = "update_todos";
/// Most items in one list.
pub const MAX_TODOS: usize = 50;
/// Longest item title, in characters; one line.
pub const TODO_TITLE_CHARS: usize = 200;
/// Longest item description, in characters.
pub const TODO_DESCRIPTION_CHARS: usize = 1_000;
/// Longest id the model may give an item.
const TODO_ID_CHARS: usize = 64;
/// Most characters of [`TodoLists::listing`], the cut marked.
pub const LISTING_CHARS: usize = 4_000;

pub fn spec() -> ToolSpec {
    ToolSpec {
        name: UPDATE_TODOS.to_owned(),
        description: "Keep a todo list for a task of three or more steps; the user sees it \
                      in the conversation. Send the whole list every time, each item with \
                      its status: mark one item in_progress when you start it and completed \
                      as soon as it is done. Keep the ids the result gives you; items without \
                      an id are matched by title. A completed item cannot be reopened: add a \
                      new one instead. The call returns at once; carry on with the work."
            .to_owned(),
        parameters: object(
            json!({
                "todos": {
                    "type": "array",
                    "maxItems": MAX_TODOS,
                    "items": object(
                        json!({
                            "id": {
                                "type": "string",
                                "description": "The item's id from an earlier result; omit for a new item."
                            },
                            "title": {"type": "string", "maxLength": TODO_TITLE_CHARS},
                            "description": {
                                "type": "string",
                                "maxLength": TODO_DESCRIPTION_CHARS
                            },
                            "status": {
                                "type": "string",
                                "enum": ["pending", "in_progress", "completed"]
                            }
                        }),
                        &["title", "status"],
                    )
                }
            }),
            &["todos"],
        ),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Pending,
    InProgress,
    Completed,
}

/// One item as the model sent it, checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Todo {
    pub id: Option<String>,
    pub title: String,
    pub description: String,
    pub status: Status,
}

#[derive(Deserialize)]
struct Arguments {
    todos: Vec<ItemArgument>,
}

#[derive(Deserialize)]
struct ItemArgument {
    id: Option<String>,
    title: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    status: Option<String>,
}

/// The model's arguments -> the list it wants. Err text is for the model.
pub fn parse(arguments: &str) -> Result<Vec<Todo>, CallError> {
    let arguments: Value = serde_json::from_str(arguments).map_err(CallError::bad_json)?;
    let arguments: Arguments = read_arguments(UPDATE_TODOS, arguments)?;
    if arguments.todos.len() > MAX_TODOS {
        return Err(CallError::too_large(format!(
            "todos has {} items; at most {MAX_TODOS} are accepted. Group small steps together.",
            arguments.todos.len()
        )));
    }
    let mut ids = HashSet::new();
    let mut todos = Vec::with_capacity(arguments.todos.len());
    for item in arguments.todos {
        let title = item.title.trim().to_owned();
        if title.is_empty() {
            return Err(CallError::new(
                RepairKind::MissingField,
                "A todo has an empty title.",
            ));
        }
        if title.contains(['\n', '\r']) {
            return Err(
                "A todo title must be one line: put details into description."
                    .to_owned()
                    .into(),
            );
        }
        let count = title.chars().count();
        if count > TODO_TITLE_CHARS {
            return Err(CallError::too_large(format!(
                "A todo title is {count} characters; at most {TODO_TITLE_CHARS} are accepted."
            )));
        }
        let description = item.description.unwrap_or_default().trim().to_owned();
        let count = description.chars().count();
        if count > TODO_DESCRIPTION_CHARS {
            return Err(CallError::too_large(format!(
                "A todo description is {count} characters; at most {TODO_DESCRIPTION_CHARS} \
                 are accepted."
            )));
        }
        let status = match item.status.as_deref().map(str::trim) {
            None | Some("pending") => Status::Pending,
            Some("in_progress") => Status::InProgress,
            Some("completed") => Status::Completed,
            Some(other) => {
                return Err(format!(
                    "status {:?} is not known: use pending, in_progress or completed.",
                    line(other)
                )
                .into())
            }
        };
        let id = match item.id.map(|id| id.trim().to_owned()) {
            None => None,
            Some(id) if id.is_empty() => None,
            Some(id) => {
                if id.chars().count() > TODO_ID_CHARS || id.chars().any(char::is_control) {
                    return Err(CallError::too_large(format!(
                        "A todo id must be one line of at most {TODO_ID_CHARS} characters; \
                         use the ids the update_todos result gave, or omit id for a new item."
                    )));
                }
                if !ids.insert(id.clone()) {
                    return Err(format!("The id {id:?} is given to two todos.").into());
                }
                Some(id)
            }
        };
        todos.push(Todo {
            id,
            title,
            description,
            status,
        });
    }
    Ok(todos)
}

/// One list as the terminal keeps it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TodoList {
    pub completed: Vec<TodoItem>,
    pub pending: Vec<TodoItem>,
}

/// The conversation's lists, newest last, as the terminal derives them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TodoLists {
    lists: Vec<TodoList>,
}

impl TodoLists {
    /// Applies one operation the way the terminal does
    /// (`update_todo_list_from_todo_op`).
    pub fn apply(&mut self, operation: &Operation) {
        match operation {
            Operation::CreateTodoList(create) => self.lists.push(TodoList {
                completed: Vec::new(),
                pending: create.initial_todos.clone(),
            }),
            Operation::UpdatePendingTodos(update) => {
                let mut list = self.lists.pop().unwrap_or_default();
                list.pending = update.updated_pending_todos.clone();
                self.lists.push(list);
            }
            Operation::MarkTodosCompleted(marked) => {
                if let Some(list) = self.lists.last_mut() {
                    for id in &marked.todo_ids {
                        if let Some(index) = list.pending.iter().position(|item| &item.id == id) {
                            let item = list.pending.remove(index);
                            list.completed.push(item);
                        }
                    }
                }
            }
        }
    }

    pub fn current(&self) -> Option<&TodoList> {
        self.lists.last()
    }

    /// Every id any list holds.
    fn used_ids(&self) -> HashSet<String> {
        self.lists
            .iter()
            .flat_map(|list| list.completed.iter().chain(&list.pending))
            .map(|item| item.id.clone())
            .collect()
    }

    /// The operations that turn the current list into `todos`, applied to
    /// `self`. Never empty: a call that changes nothing still gets one
    /// operation, `mark_todos_completed` with no ids, which the terminal
    /// neither shows nor applies, so the call stays in the history.
    pub fn update(&mut self, todos: Vec<Todo>) -> Vec<Operation> {
        let items = self.assign_ids(todos);
        let current = self.current().cloned();
        let ids: HashSet<&str> = items.iter().map(|(item, _)| item.id.as_str()).collect();
        let operations = match &current {
            Some(current)
                if (items.is_empty()
                    || current
                        .completed
                        .iter()
                        .chain(&current.pending)
                        .any(|item| ids.contains(item.id.as_str())))
                    && !reopens(current, &items) =>
            {
                update_operations(current, &items)
            }
            // An empty list with none to update: no list is created (the
            // terminal would show an empty card); the no-op below keeps the
            // call in the history.
            None if items.is_empty() => Vec::new(),
            _ => create_operations(&items),
        };
        let operations = if operations.is_empty() {
            vec![Operation::MarkTodosCompleted(MarkTodosCompleted {
                todo_ids: Vec::new(),
            })]
        } else {
            operations
        };
        for operation in &operations {
            self.apply(operation);
        }
        operations
    }

    /// Gives every item its id: the model's, else that of an item with the
    /// same title in the current list, else the next free `t<n>`.
    fn assign_ids(&self, todos: Vec<Todo>) -> Vec<(TodoItem, Status)> {
        let mut used = self.used_ids();
        let given: HashSet<String> = todos.iter().filter_map(|todo| todo.id.clone()).collect();
        let mut claimed: HashSet<String> = given.clone();
        used.extend(given);
        let current: Vec<TodoItem> = self
            .current()
            .map(|list| {
                list.completed
                    .iter()
                    .chain(&list.pending)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let mut next = 1usize;
        todos
            .into_iter()
            .map(|todo| {
                let id = todo.id.unwrap_or_else(|| {
                    if let Some(same) = current
                        .iter()
                        .find(|item| item.title == todo.title && !claimed.contains(&item.id))
                    {
                        claimed.insert(same.id.clone());
                        return same.id.clone();
                    }
                    loop {
                        let id = format!("t{next}");
                        next += 1;
                        if used.insert(id.clone()) {
                            claimed.insert(id.clone());
                            return id;
                        }
                    }
                });
                (
                    TodoItem {
                        id,
                        title: todo.title,
                        description: todo.description,
                    },
                    todo.status,
                )
            })
            .collect()
    }

    /// The current list for the model, an item a line with its id and
    /// status, within the limits of a list the model makes (items, id and
    /// title lengths, each cut marked) and at most [`LISTING_CHARS`]
    /// characters, the cut's marker included; None when there is none.
    pub fn listing(&self) -> Option<String> {
        let items = self.items_with_status();
        if items.is_empty() {
            return None;
        }
        let mut lines: Vec<String> = items
            .iter()
            .take(MAX_TODOS)
            .map(|(item, status)| {
                format!(
                    "- {} [{status}] {}",
                    line(&cut(&item.id, TODO_ID_CHARS)),
                    line(&cut(&item.title, TODO_TITLE_CHARS))
                )
            })
            .collect();
        if items.len() > MAX_TODOS {
            lines.push(format!(
                "{} {} more items left out",
                crate::agent::attachments::TRUNCATED,
                items.len() - MAX_TODOS
            ));
        }
        Some(cut_within(&lines.join("\n"), LISTING_CHARS))
    }

    /// The current list in the form the model sends it, for the history's
    /// form of an `update_todos` call.
    pub fn arguments(&self) -> Value {
        json!({ "todos": self.items_with_status().iter().map(|(item, status)| {
            let mut entry = json!({"id": item.id, "title": item.title, "status": status});
            if !item.description.is_empty() {
                entry["description"] = json!(item.description);
            }
            entry
        }).collect::<Vec<_>>() })
    }

    fn items_with_status(&self) -> Vec<(&TodoItem, &'static str)> {
        let Some(list) = self.current() else {
            return Vec::new();
        };
        list.completed
            .iter()
            .map(|item| (item, "completed"))
            .chain(
                list.pending.iter().enumerate().map(|(index, item)| {
                    (item, if index == 0 { "in_progress" } else { "pending" })
                }),
            )
            .collect()
    }

    /// What the model is told after an update: the list with ids.
    pub fn result_text(&self) -> String {
        result_text_of(
            self.items_with_status()
                .into_iter()
                .map(|(item, status)| (item.id.as_str(), status, item.title.as_str())),
        )
    }
}

/// The result text for a list of (id, status, title).
fn result_text_of<'a>(items: impl Iterator<Item = (&'a str, &'a str, &'a str)>) -> String {
    let lines: Vec<String> = items
        .map(|(id, status, title)| format!("- {id} [{status}] {}", line(title)))
        .collect();
    if lines.is_empty() {
        return "The todo list is empty.".to_owned();
    }
    format!(
        "The todo list is updated and shown to the user. Items by id:\n{}",
        lines.join("\n")
    )
}

/// The result the server wrote for an `update_todos` call, from the call's
/// arguments as the history rebuilds them ([`TodoLists::arguments`] of the
/// list the call left): for a call whose result the terminal did not send
/// back. Arguments that do not read as such a list give the empty list's
/// text.
pub fn result_text_of_arguments(arguments: &str) -> String {
    let value: Value = serde_json::from_str(arguments).unwrap_or(Value::Null);
    let items: Vec<(&str, &str, &str)> = value["todos"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .map(|item| {
                    (
                        item["id"].as_str().unwrap_or_default(),
                        item["status"].as_str().unwrap_or_default(),
                        item["title"].as_str().unwrap_or_default(),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    result_text_of(items.into_iter())
}

/// True when the model sets an item the current list has completed back to
/// pending: the terminal cannot reopen items, so a new list is started.
fn reopens(current: &TodoList, items: &[(TodoItem, Status)]) -> bool {
    items.iter().any(|(item, status)| {
        *status != Status::Completed && current.completed.iter().any(|done| done.id == item.id)
    })
}

/// In-progress items first, then pending ones, each in the model's order.
fn pending_in_order(items: &[(TodoItem, Status)]) -> Vec<TodoItem> {
    let started = items
        .iter()
        .filter(|(_, status)| *status == Status::InProgress);
    let waiting = items
        .iter()
        .filter(|(_, status)| *status == Status::Pending);
    started
        .chain(waiting)
        .map(|(item, _)| item.clone())
        .collect()
}

fn create_operations(items: &[(TodoItem, Status)]) -> Vec<Operation> {
    let completed: Vec<TodoItem> = items
        .iter()
        .filter(|(_, status)| *status == Status::Completed)
        .map(|(item, _)| item.clone())
        .collect();
    let mut operations = vec![Operation::CreateTodoList(CreateTodoList {
        initial_todos: completed
            .iter()
            .cloned()
            .chain(pending_in_order(items))
            .collect(),
    })];
    if !completed.is_empty() {
        operations.push(mark(&completed));
    }
    operations
}

fn update_operations(current: &TodoList, items: &[(TodoItem, Status)]) -> Vec<Operation> {
    let newly_completed: Vec<TodoItem> = items
        .iter()
        .filter(|(item, status)| {
            *status == Status::Completed && !current.completed.iter().any(|done| done.id == item.id)
        })
        .map(|(item, _)| item.clone())
        .collect();
    let pending = pending_in_order(items);
    let all_were_pending = newly_completed
        .iter()
        .all(|done| current.pending.iter().any(|item| item == done));
    let left_after_marking: Vec<TodoItem> = current
        .pending
        .iter()
        .filter(|item| !newly_completed.iter().any(|done| done.id == item.id))
        .cloned()
        .collect();
    let mut operations = Vec::new();
    if !(all_were_pending && left_after_marking == pending) {
        // Items to complete must be pending before they can be marked.
        operations.push(Operation::UpdatePendingTodos(UpdatePendingTodos {
            updated_pending_todos: newly_completed.iter().cloned().chain(pending).collect(),
        }));
    }
    if !newly_completed.is_empty() {
        operations.push(mark(&newly_completed));
    }
    operations
}

fn mark(items: &[TodoItem]) -> Operation {
    Operation::MarkTodosCompleted(MarkTodosCompleted {
        todo_ids: items.iter().map(|item| item.id.clone()).collect(),
    })
}

/// The log name of an operation.
pub fn operation_name(operation: &Operation) -> &'static str {
    match operation {
        Operation::CreateTodoList(_) => "create_todo_list",
        Operation::UpdatePendingTodos(_) => "update_pending_todos",
        Operation::MarkTodosCompleted(_) => "mark_todos_completed",
    }
}

/// `text` cut as [`cut`] does, keeping less so that the result, its
/// `[truncated]` line included, is at most `limit` characters.
fn cut_within(text: &str, limit: usize) -> String {
    let mut keep = limit;
    loop {
        let cut_text = cut(text, keep);
        let count = cut_text.chars().count();
        if count <= limit || keep == 0 {
            return cut_text;
        }
        keep = keep.saturating_sub(count - limit);
    }
}

#[cfg(test)]
#[path = "todos_tests.rs"]
mod tests;
