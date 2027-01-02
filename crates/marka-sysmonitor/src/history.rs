use std::collections::VecDeque;

use crate::Sample;

/// 60 one-second steps need a point at both ends.
pub const POINTS: usize = 61;

#[derive(Debug, Clone, Default)]
pub struct History {
    samples: VecDeque<Sample>,
}

impl History {
    pub fn push(&mut self, sample: Sample) {
        if self.samples.len() == POINTS {
            self.samples.pop_front();
        }
        self.samples.push_back(sample);
    }

    pub fn latest(&self) -> Option<&Sample> {
        self.samples.back()
    }

    /// Oldest first.
    pub fn series(&self, f: impl Fn(&Sample) -> f32) -> Vec<f32> {
        self.samples.iter().map(f).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_last_61_samples() {
        let mut history = History::default();
        for n in 0..70 {
            history.push(Sample {
                cpu: n as f32,
                ..Sample::default()
            });
        }
        let expected: Vec<f32> = (9..70).map(|n| n as f32).collect();
        assert_eq!(expected.len(), POINTS);
        assert_eq!(history.series(|s| s.cpu), expected);
        assert_eq!(history.latest().map(|s| s.cpu), Some(69.));
    }
}
