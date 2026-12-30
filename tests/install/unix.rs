pub fn after_update() -> [&'static str; 3] {
    ["agents", "legatus", "legatus-before"]
}

// An unlinked executable can keep running without a third directory entry.
pub use after_update as during_update;
