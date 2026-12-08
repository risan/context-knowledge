use crate::api::ProcessStatus;

/// The server's own resident and peak resident memory, in bytes.
pub fn process_memory() -> Option<ProcessStatus> {
    let text = std::fs::read_to_string("/proc/self/status").ok()?;
    let mut rss = None;
    let mut peak = None;
    for line in text.lines() {
        if let Some(value) = line.strip_prefix("VmRSS:") {
            rss = parse_kb(value);
        } else if let Some(value) = line.strip_prefix("VmHWM:") {
            peak = parse_kb(value);
        }
    }

    Some(ProcessStatus {
        rss_bytes: rss?,
        peak_rss_bytes: peak?,
    })
}

fn parse_kb(text: &str) -> Option<u64> {
    let number = text.split_whitespace().next()?.parse::<u64>().ok()?;

    Some(number * 1024)
}
