use marka_ui::session::Action;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Left,
    Right,
    Enter,
    Escape,
    Char(char),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    None,
    Close,
    Run(Action),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfirmChoice {
    Cancel,
    Confirm,
}

pub struct MenuState {
    pub actions: Vec<Action>,
    pub highlight: usize,
    pub confirming: Option<Action>,
}

impl MenuState {
    pub fn new(actions: Vec<Action>) -> Self {
        Self {
            actions,
            highlight: 0,
            confirming: None,
        }
    }

    pub fn confirm_buttons() -> [ConfirmChoice; 2] {
        [ConfirmChoice::Cancel, ConfirmChoice::Confirm]
    }

    pub fn key(&mut self, k: Key) -> Outcome {
        match self.confirming {
            Some(action) => match k {
                Key::Left | Key::Right => {
                    self.highlight ^= 1;
                    Outcome::None
                }
                Key::Enter => match Self::confirm_buttons()[self.highlight] {
                    ConfirmChoice::Cancel => self.back_out(action),
                    ConfirmChoice::Confirm => {
                        self.back_out(action);
                        Outcome::Run(action)
                    }
                },
                Key::Escape => self.back_out(action),
                Key::Char(_) => Outcome::None,
            },
            None => {
                let n = self.actions.len();
                match k {
                    Key::Left if n > 0 => {
                        self.highlight = (self.highlight + n - 1) % n;
                        Outcome::None
                    }
                    Key::Right if n > 0 => {
                        self.highlight = (self.highlight + 1) % n;
                        Outcome::None
                    }
                    Key::Enter => match self.actions.get(self.highlight) {
                        Some(&a) => self.activate(a),
                        None => Outcome::None,
                    },
                    Key::Escape => Outcome::Close,
                    Key::Char(c) => {
                        let c = c.to_ascii_lowercase();
                        match self.actions.iter().find(|a| a.key().starts_with(c)) {
                            Some(&a) => self.activate(a),
                            None => Outcome::None,
                        }
                    }
                    _ => Outcome::None,
                }
            }
        }
    }

    pub fn click(&mut self, a: Action) -> Outcome {
        if self.confirming.is_some() || !self.actions.contains(&a) {
            return Outcome::None;
        }
        self.activate(a)
    }

    fn activate(&mut self, a: Action) -> Outcome {
        if a.needs_confirm() {
            self.confirming = Some(a);
            self.highlight = 0;
            Outcome::None
        } else {
            Outcome::Run(a)
        }
    }

    fn back_out(&mut self, action: Action) -> Outcome {
        self.confirming = None;
        self.highlight = self.actions.iter().position(|&a| a == action).unwrap_or(0);
        Outcome::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Action::*;

    fn m() -> MenuState {
        MenuState::new(vec![Lock, Shutdown, Restart, Suspend, Logout])
    }

    #[test]
    fn arrows_wrap() {
        let mut s = m();
        assert_eq!(s.key(Key::Left), Outcome::None);
        assert_eq!(s.highlight, 4);
        assert_eq!(s.key(Key::Right), Outcome::None);
        assert_eq!(s.highlight, 0);
    }

    #[test]
    fn enter_on_lock_runs_now() {
        assert_eq!(m().key(Key::Enter), Outcome::Run(Lock));
    }

    #[test]
    fn letter_suspend_runs_now() {
        assert_eq!(m().key(Key::Char('u')), Outcome::Run(Suspend));
    }

    #[test]
    fn shutdown_asks_then_runs() {
        let mut s = m();
        assert_eq!(s.key(Key::Char('s')), Outcome::None);
        assert_eq!(s.confirming, Some(Shutdown));
        assert_eq!(s.highlight, 0);
        // Enter on Cancel backs out.
        assert_eq!(s.key(Key::Enter), Outcome::None);
        assert_eq!(s.confirming, None);
        s.key(Key::Char('s'));
        s.key(Key::Right);
        assert_eq!(s.key(Key::Enter), Outcome::Run(Shutdown));
    }

    #[test]
    fn escape_backs_out_then_closes() {
        let mut s = m();
        s.key(Key::Char('r'));
        assert_eq!(s.key(Key::Escape), Outcome::None);
        assert_eq!(s.confirming, None);
        assert_eq!(s.key(Key::Escape), Outcome::Close);
    }

    #[test]
    fn letters_ignored_while_confirming() {
        let mut s = m();
        s.key(Key::Char('o'));
        assert_eq!(s.key(Key::Char('l')), Outcome::None);
        assert_eq!(s.confirming, Some(Logout));
    }

    #[test]
    fn hibernate_letter_only_when_listed() {
        assert_eq!(m().key(Key::Char('h')), Outcome::None);
    }

    #[test]
    fn backing_out_restores_highlight() {
        let mut s = m();
        s.key(Key::Right);
        s.key(Key::Right);
        s.key(Key::Enter); // Restart
        s.key(Key::Escape);
        assert_eq!(s.highlight, 2);
    }
}
