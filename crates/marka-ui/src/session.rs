use marka_i18n::{Msg, tr, trf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Lock,
    Shutdown,
    Restart,
    Suspend,
    Hibernate,
    Logout,
}

impl Action {
    pub fn needs_confirm(self) -> bool {
        matches!(self, Action::Shutdown | Action::Restart | Action::Logout)
    }

    pub fn label(self) -> &'static str {
        tr(match self {
            Action::Lock => Msg::SessionLock,
            Action::Shutdown => Msg::SessionShutdown,
            Action::Restart => Msg::SessionRestart,
            Action::Suspend => Msg::SessionSuspend,
            Action::Hibernate => Msg::SessionHibernate,
            Action::Logout => Msg::SessionLogOut,
        })
    }

    pub fn icon(self) -> &'static str {
        match self {
            Action::Lock => "icons/lock.svg",
            Action::Shutdown => "icons/power.svg",
            Action::Restart => "icons/reboot.svg",
            Action::Suspend => "icons/suspend.svg",
            Action::Hibernate => "icons/hibernate.svg",
            Action::Logout => "icons/logout.svg",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Action::Lock => "l",
            Action::Shutdown => "s",
            Action::Restart => "r",
            Action::Suspend => "u",
            Action::Hibernate => "h",
            Action::Logout => "o",
        }
    }

    pub fn confirm_prompt(self) -> String {
        trf(Msg::SessionConfirm, &[("action", &self.label())])
    }
}

pub fn menu_actions(can_hibernate: bool) -> Vec<Action> {
    use Action::*;
    let mut actions = vec![Lock, Shutdown, Restart, Suspend];
    if can_hibernate {
        actions.push(Hibernate);
    }
    actions.push(Logout);
    actions
}

pub fn row_actions() -> [Action; 4] {
    [
        Action::Lock,
        Action::Logout,
        Action::Restart,
        Action::Shutdown,
    ]
}

/// A repeat click on ✓ is the tail of the click that armed the confirm (it can sit where
/// the arming button was), so only single clicks count. Keyboard activation reports 1.
pub fn confirm_accepts(click_count: usize) -> bool {
    click_count <= 1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirm_rules() {
        use Action::*;
        assert!(Shutdown.needs_confirm() && Restart.needs_confirm() && Logout.needs_confirm());
        assert!(!Lock.needs_confirm() && !Suspend.needs_confirm() && !Hibernate.needs_confirm());
    }

    #[test]
    fn menu_order() {
        use Action::*;
        assert_eq!(
            menu_actions(false),
            vec![Lock, Shutdown, Restart, Suspend, Logout]
        );
        assert_eq!(
            menu_actions(true),
            vec![Lock, Shutdown, Restart, Suspend, Hibernate, Logout]
        );
    }

    #[test]
    fn labels_follow_language() {
        use marka_i18n::{Lang, with_lang};
        assert_eq!(Action::Logout.label(), "Log out");
        assert_eq!(Action::Logout.confirm_prompt(), "Log out?");
        with_lang(Lang::Es, || {
            assert_eq!(Action::Logout.label(), "Cerrar sesión");
            assert_eq!(Action::Logout.confirm_prompt(), "¿Cerrar sesión?");
        });
    }

    #[test]
    fn confirm_ignores_repeat_clicks() {
        assert!(confirm_accepts(1));
        assert!(!confirm_accepts(2));
        assert!(!confirm_accepts(3));
    }
}
