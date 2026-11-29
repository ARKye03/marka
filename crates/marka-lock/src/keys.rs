use crate::password::Password;
use crate::ring::Ring;
use std::time::Instant;
use zeroize::Zeroizing;

pub enum Action {
    None,
    Submit(Zeroizing<String>),
}

pub enum Key<'a> {
    Enter,
    Backspace,
    Escape,
    ClearLine,
    Text(&'a str),
}

pub fn handle(key: Key, pw: &mut Password, ring: &mut Ring, now: Instant) -> Action {
    if ring.checking() {
        return Action::None;
    }
    match key {
        Key::Enter => {
            if pw.is_empty() {
                return Action::None;
            }
            ring.submit();
            return Action::Submit(pw.take());
        }
        Key::Backspace => pw.pop(),
        Key::Escape | Key::ClearLine => pw.clear(),
        Key::Text(s) => s
            .chars()
            .filter(|c| !c.is_control())
            .for_each(|c| pw.push(c)),
    }
    ring.key(now);
    Action::None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(pw: &mut Password, ring: &mut Ring, s: &str) {
        handle(Key::Text(s), pw, ring, Instant::now());
    }

    #[test]
    fn enter_with_empty_password_does_nothing() {
        let (mut pw, mut ring) = (Password::default(), Ring::new());
        assert!(matches!(
            handle(Key::Enter, &mut pw, &mut ring, Instant::now()),
            Action::None
        ));
        assert!(!ring.checking());
    }

    #[test]
    fn enter_submits_and_clears() {
        let (mut pw, mut ring) = (Password::default(), Ring::new());
        typed(&mut pw, &mut ring, "pw");
        let Action::Submit(p) = handle(Key::Enter, &mut pw, &mut ring, Instant::now()) else {
            panic!("expected submit");
        };
        assert_eq!(p.as_str(), "pw");
        assert!(pw.is_empty());
        assert!(ring.checking());
    }

    #[test]
    fn escape_and_ctrl_u_clear() {
        let (mut pw, mut ring) = (Password::default(), Ring::new());
        typed(&mut pw, &mut ring, "x");
        handle(Key::Escape, &mut pw, &mut ring, Instant::now());
        assert!(pw.is_empty());
        typed(&mut pw, &mut ring, "y");
        handle(Key::ClearLine, &mut pw, &mut ring, Instant::now());
        assert!(pw.is_empty());
    }

    #[test]
    fn nothing_changes_while_checking() {
        let (mut pw, mut ring) = (Password::default(), Ring::new());
        typed(&mut pw, &mut ring, "pw");
        handle(Key::Enter, &mut pw, &mut ring, Instant::now());
        typed(&mut pw, &mut ring, "z");
        assert!(pw.is_empty());
    }

    #[test]
    fn every_key_ignored_while_checking() {
        let (mut pw, mut ring) = (Password::default(), Ring::new());
        assert!(ring.submit());
        pw.push('a');
        for key in [
            Key::Enter,
            Key::Backspace,
            Key::Escape,
            Key::ClearLine,
            Key::Text("z"),
        ] {
            assert!(matches!(
                handle(key, &mut pw, &mut ring, Instant::now()),
                Action::None
            ));
            assert!(ring.checking());
        }
        assert_eq!(pw.take().as_str(), "a");
    }

    #[test]
    fn text_drops_control_chars() {
        let (mut pw, mut ring) = (Password::default(), Ring::new());
        typed(&mut pw, &mut ring, "a\x07b");
        assert_eq!(pw.take().as_str(), "ab");
    }

    #[test]
    fn backspace_removes_one_char() {
        let (mut pw, mut ring) = (Password::default(), Ring::new());
        typed(&mut pw, &mut ring, "ab");
        handle(Key::Backspace, &mut pw, &mut ring, Instant::now());
        assert_eq!(pw.take().as_str(), "a");
    }
}
