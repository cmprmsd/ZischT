//! Plain data types of the Drive store.

use super::clock::Timestamp;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectKind {
    Notebook,
    Workflow,
    Folder,
    GenericStringObject,
}

impl ObjectKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ObjectKind::Notebook => "notebook",
            ObjectKind::Workflow => "workflow",
            ObjectKind::Folder => "folder",
            ObjectKind::GenericStringObject => "generic_string_object",
        }
    }

    pub fn parse(text: &str) -> Option<ObjectKind> {
        Some(match text {
            "notebook" => ObjectKind::Notebook,
            "workflow" => ObjectKind::Workflow,
            "folder" => ObjectKind::Folder,
            "generic_string_object" => ObjectKind::GenericStringObject,
            _ => return None,
        })
    }
}

/// Content is opaque to the server and must never be logged; hence the manual Debug.
#[derive(Clone, PartialEq, Eq)]
pub struct StoredObject {
    pub uid: String,
    pub kind: ObjectKind,
    pub format: Option<String>,
    /// A notebook's title or a folder's name.
    pub title: Option<String>,
    /// Notebook text, workflow JSON or serialized model.
    pub data: String,
    pub ai_document_id: Option<String>,
    pub uniqueness_key: Option<String>,
    pub client_id: Option<String>,
    /// A folder uid; `None` is the drive root.
    pub parent: Option<String>,
    pub revision: Timestamp,
    pub metadata_ts: Timestamp,
    pub trashed_ts: Option<Timestamp>,
    pub current_editor: bool,
    pub actions_ts: Option<Timestamp>,
}

impl std::fmt::Debug for StoredObject {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoredObject")
            .field("uid", &self.uid)
            .field("kind", &self.kind)
            .field("revision", &self.revision)
            .field("content", &"<omitted>")
            .finish()
    }
}

#[derive(Clone)]
pub struct NewObject {
    pub kind: ObjectKind,
    pub format: Option<String>,
    pub title: Option<String>,
    pub data: String,
    pub ai_document_id: Option<String>,
    pub uniqueness_key: Option<String>,
    pub client_id: Option<String>,
    pub parent: Option<String>,
}

impl NewObject {
    pub fn new(kind: ObjectKind, data: impl Into<String>) -> NewObject {
        NewObject {
            kind,
            format: None,
            title: None,
            data: data.into(),
            ai_document_id: None,
            uniqueness_key: None,
            client_id: None,
            parent: None,
        }
    }
}

/// One processed action of an object's history (`SingleAction` on the wire).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionRecord {
    pub action_type: String,
    pub ts: Timestamp,
    pub processed_ts: Timestamp,
}

/// The processed actions of one object, oldest first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionHistory {
    pub uid: String,
    pub kind: ObjectKind,
    pub actions: Vec<ActionRecord>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum UpdateOutcome {
    Updated(StoredObject),
    Rejected(StoredObject),
    NotFound,
}

#[derive(Debug, thiserror::Error)]
pub enum DriveError {
    #[error("object not found")]
    NotFound,
    #[error("uniqueness key or client id already in use")]
    UniqueKeyConflict,
    #[error("parent is missing or not a folder")]
    InvalidParent,
    #[error("drive storage error: {0}")]
    Storage(String),
}

impl From<rusqlite::Error> for DriveError {
    fn from(err: rusqlite::Error) -> DriveError {
        DriveError::Storage(err.to_string())
    }
}
