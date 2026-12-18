//! Cancellable path list and check-ignore reads.
pub(super) use crate::git::read_process::read_bounded as read;

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{process::Command, time::Duration};
    #[test]
    fn file_search_stops_at_byte_limit_without_waiting_for_the_writer_to_exit() {
        let mut command = Command::new("sh");
        command.args(["-c", "printf '0123456789'; sleep 10"]);
        let start = std::time::Instant::now();
        let out = read(command, None, 6, &|| {
            start.elapsed() < Duration::from_secs(3)
        })
        .unwrap();
        assert_eq!(out, b"0123456");
    }
}
