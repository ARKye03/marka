pub const WORKSPACE_COUNT: usize = 9;

#[derive(Debug, Clone, PartialEq)]
pub struct Window {
    pub id: String,
    pub order: u64,
    pub class: String,
    pub initial_class: String,
    pub title: String,
    pub workspace: i32,
    pub at: (i32, i32),
    pub size: (i32, i32),
    pub floating: bool,
    pub fullscreen: bool,
    pub hidden: bool,
    pub focus_history: i32,
    pub identifier: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Output {
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub scale: f32,
    pub focused: bool,
    pub active_workspace: i32,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    Connected,
    Workspace(i32),
    ActiveWindow(Option<String>),
    ActiveClass(Option<String>),
    WindowTitle { id: String, title: String },
    Windows,
    Layout { keyboard: String, layout: String },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    FocusWorkspace(i32),
    FocusRelative { up: bool },
    MoveFocused { slot: i32, follow: bool },
    MoveWindow { id: String, slot: i32 },
    FocusWindow(String),
    CloseWindow(String),
    SetFullscreen { id: String, on: bool },
    SetFloating { id: String, on: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Hyprland,
    Fht,
}
