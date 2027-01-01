use log::{Level, LevelFilter, Log, Metadata, Record};

/// Holds back what `ureq` and `ureq_proto` say at `trace`: whole requests, tokens included.
/// A filter in `RUST_LOG` can't bring it back.
pub struct Quiet<L>(pub L);

impl<L: Log> Log for Quiet<L> {
    fn enabled(&self, metadata: &Metadata) -> bool {
        let leaks = metadata.level() == Level::Trace && metadata.target().starts_with("ureq");
        !leaks && self.0.enabled(metadata)
    }

    fn log(&self, record: &Record) {
        if self.enabled(record.metadata()) {
            self.0.log(record);
        }
    }

    fn flush(&self) {
        self.0.flush();
    }
}

/// Logs to stderr as `RUST_LOG` says, `info` by default.
pub fn init() {
    let default = env_logger::Env::default().default_filter_or("info");
    let logger = env_logger::Builder::from_env(default).build();
    let level: LevelFilter = logger.filter();
    if log::set_boxed_logger(Box::new(Quiet(logger))).is_ok() {
        log::set_max_level(level);
    }
}
