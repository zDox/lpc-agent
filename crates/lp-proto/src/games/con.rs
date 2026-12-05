//! Conflict of Nations: placeholder until its API exists.

events! {
    /// CoN events.
    ConEvent {
        /// Untyped data from the future connector.
        Raw = "raw" { data: serde_json::Value },
    }
}
