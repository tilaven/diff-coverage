/// Buffer size for diffs, reports and long output. They can be tens of megabytes, and the
/// 8 KB that the standard library uses would need eight times as many system calls.
pub(crate) const BUFFER_SIZE: usize = 64 * 1024;
