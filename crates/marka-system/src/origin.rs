/// Who caused a level change: Marka's own UI, a command (CLI, bar click or scroll), or anything else.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Origin {
    Ui,
    Command,
    External,
}
