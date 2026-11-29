use zeroize::{Zeroize, Zeroizing};

#[derive(Default)]
pub struct Password(Zeroizing<String>);

impl Password {
    pub fn push(&mut self, c: char) {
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
    fn clear_wipes_bytes() {
        let mut p = Password::default();
        for c in "secret".chars() {
            p.push(c)
        }
        let ptr = p.0.as_ptr();
        p.clear();
        assert!(p.is_empty());
        // SAFETY: the buffer is still allocated and was initialised; zeroize only truncates.
        let bytes = unsafe { std::slice::from_raw_parts(ptr, 6) };
        assert!(bytes.iter().all(|&b| b == 0));
    }
}
