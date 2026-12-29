use zeroize::{Zeroize, Zeroizing};

#[derive(Default)]
pub struct Password(Zeroizing<String>);

impl Password {
    pub fn push(&mut self, c: char) {
        // String's own growth would free the old buffer without wiping it.
        if self.0.capacity() - self.0.len() < c.len_utf8() {
            let mut grown = Zeroizing::new(String::with_capacity((self.0.capacity() * 2).max(64)));
            grown.push_str(&self.0);
            self.0 = grown;
        }
        self.0.push(c);
    }

    pub fn pop(&mut self) {
        self.0.pop();
    }

    pub fn clear(&mut self) {
        self.0.zeroize();
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn take(&mut self) -> Zeroizing<String> {
        std::mem::take(&mut self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_ops() {
        let mut p = Password::default();
        for c in "ab€".chars() {
            p.push(c)
        }
        p.pop();
        assert_eq!(p.take().as_str(), "ab");
        assert!(p.is_empty());
    }

    #[test]
    fn push_keeps_text_across_growth() {
        let mut p = Password::default();
        let text = "a€".repeat(100);
        text.chars().for_each(|c| p.push(c));
        assert_eq!(p.take().as_str(), text);
    }

    #[test]
    fn clear_empties() {
        let mut p = Password::default();
        for c in "secret".chars() {
            p.push(c)
        }
        p.clear();
        assert!(p.is_empty());
    }
}
