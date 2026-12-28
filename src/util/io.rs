use std::io::{self, BufRead, Write};

use memchr::memchr;

/// Buffer size for diffs, reports and long output. They can be tens of megabytes, and the
/// 8 KB that the standard library uses would need eight times as many system calls.
pub(crate) const BUFFER_SIZE: usize = 64 * 1024;

/// Reads lines without copying them out of the buffer of the reader.
pub(crate) struct Lines<R> {
    reader: R,
    /// Length of the last line, if it is still in the buffer of the reader.
    used: usize,
    /// The last line, if it did not fit in that buffer.
    long: Vec<u8>,
}

impl<R: BufRead> Lines<R> {
    pub(crate) fn new(reader: R) -> Self {
        Lines {
            reader,
            used: 0,
            long: Vec::new(),
        }
    }

    /// The next line with its line end, or `None` at the end of the input.
    pub(crate) fn next(&mut self) -> io::Result<Option<&[u8]>> {
        self.reader.consume(self.used);
        self.used = 0;

        let newline = match self.reader.fill_buf() {
            Ok([]) => return Ok(None),
            Ok(buffer) => memchr(b'\n', buffer),
            // `read_until` tries again.
            Err(err) if err.kind() == io::ErrorKind::Interrupted => None,
            Err(err) => return Err(err),
        };
        if let Some(newline) = newline {
            self.used = newline + 1;
            // Not a new read: the buffer still has the line.
            return Ok(Some(&self.reader.fill_buf()?[..=newline]));
        }

        self.long.clear();
        let length = self.reader.read_until(b'\n', &mut self.long)?;
        Ok((length > 0).then_some(&self.long[..]))
    }
}

/// A `BufWriter` that is quick for output made of many short pieces.
///
/// `BufWriter` calls `memcpy` for every piece. The one in musl, which our Docker images and
/// static programs use, takes about 40 ns for even a single byte on x86-64, so a report of
/// a few megabytes spent most of its time there. Short pieces are copied here instead.
///
/// Unlike a `BufWriter` it does not write the rest when it is dropped: call `flush`.
pub(crate) struct PieceWriter<W: Write> {
    out: W,
    buffer: Box<[u8]>,
    used: usize,
}

impl<W: Write> PieceWriter<W> {
    pub(crate) fn new(out: W) -> Self {
        Self {
            out,
            buffer: vec![0; BUFFER_SIZE].into_boxed_slice(),
            used: 0,
        }
    }

    fn write_buffer(&mut self) -> io::Result<()> {
        let used = std::mem::take(&mut self.used);
        self.out.write_all(&self.buffer[..used])
    }
}

impl<W: Write> Write for PieceWriter<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.write_all(bytes)?;
        Ok(bytes.len())
    }

    #[inline]
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        if bytes.len() > self.buffer.len() - self.used {
            self.write_buffer()?;
            if bytes.len() >= self.buffer.len() {
                return self.out.write_all(bytes);
            }
        }
        let end = self.used + bytes.len();
        copy_piece(&mut self.buffer[self.used..end], bytes);
        self.used = end;
        Ok(())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.write_buffer()?;
        self.out.flush()
    }
}

/// `to.copy_from_slice(from)`, without a call to `memcpy` for up to 64 bytes.
#[inline]
fn copy_piece(to: &mut [u8], from: &[u8]) {
    let copied = match from.len() {
        0 => true,
        1 => copy_ends::<1>(to, from),
        2..=3 => copy_ends::<2>(to, from),
        4..=7 => copy_ends::<4>(to, from),
        8..=15 => copy_ends::<8>(to, from),
        16..=32 => copy_ends::<16>(to, from),
        33..=64 => copy_ends::<32>(to, from),
        _ => false,
    };
    if !copied {
        to.copy_from_slice(from);
    }
}

/// Copies the first and the last `N` bytes, which overlap if there are fewer than `2 * N`.
/// The compiler turns a copy of a fixed size into one or two instructions.
#[inline]
fn copy_ends<const N: usize>(to: &mut [u8], from: &[u8]) -> bool {
    let (Some(first), Some(last)) = (from.first_chunk::<N>(), from.last_chunk::<N>()) else {
        return false;
    };
    if let Some(to) = to.first_chunk_mut::<N>() {
        *to = *first;
    }
    if let Some(to) = to.last_chunk_mut::<N>() {
        *to = *last;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::{PieceWriter, BUFFER_SIZE};
    use std::io::Write;

    #[test]
    fn writes_pieces_of_every_length() {
        let text: Vec<u8> = (0..2 * BUFFER_SIZE).map(|i| (i % 251) as u8).collect();
        let lengths = (0..200)
            .chain(BUFFER_SIZE - 2..BUFFER_SIZE + 3)
            .chain(0..999);
        let mut expected = Vec::new();
        let mut written = Vec::new();
        let mut out = PieceWriter::new(&mut written);
        for length in lengths {
            out.write_all(&text[length % 251..][..length])
                .expect("write");
            expected.extend_from_slice(&text[length % 251..][..length]);
        }
        out.flush().expect("flush");
        assert!(written == expected);
    }
}
