use std::sync::Mutex;

enum State<T> {
    Idle,
    Busy(Option<T>),
}

pub struct Coalescer<T>(Mutex<State<T>>);

impl<T> Default for Coalescer<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> Coalescer<T> {
    pub fn new() -> Self {
        Self(Mutex::new(State::Idle))
    }

    pub fn offer(&self, v: T) -> Option<T> {
        let mut s = self.0.lock().unwrap_or_else(|e| e.into_inner());
        match &mut *s {
            State::Idle => {
                *s = State::Busy(None);
                Some(v)
            }
            State::Busy(pending) => {
                *pending = Some(v);
                None
            }
        }
    }

    pub fn done(&self) -> Option<T> {
        let mut s = self.0.lock().unwrap_or_else(|e| e.into_inner());
        match &mut *s {
            State::Busy(pending) => {
                let next = pending.take();
                if next.is_none() {
                    *s = State::Idle;
                }
                next
            }
            State::Idle => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesces_to_latest() {
        let c = Coalescer::new();
        assert_eq!(c.offer(1), Some(1));
        assert_eq!(c.offer(2), None);
        assert_eq!(c.offer(3), None);
        assert_eq!(c.done(), Some(3));
        assert_eq!(c.done(), None);
        assert_eq!(c.offer(4), Some(4));
    }
}
