//! Bounded stream and line readers to enforce INV-4 (reject/drop oversized frames without OOM).

use futures::io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt};
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

/// Maximum allowed line/frame size before rejection (8 MiB).
pub const MAX_FRAME_SIZE: usize = 8 * 1024 * 1024;

/// An [`AsyncRead`] wrapper that tracks line length and fails closed if any single line
/// exceeds `max_bytes` without a newline.
pub struct BoundedLineReader<R> {
    inner: R,
    current_line_bytes: usize,
    max_bytes: usize,
    poisoned: bool,
}

impl<R> BoundedLineReader<R> {
    pub fn new(inner: R) -> Self {
        Self::with_max_bytes(inner, MAX_FRAME_SIZE)
    }

    pub fn with_max_bytes(inner: R, max_bytes: usize) -> Self {
        Self {
            inner,
            current_line_bytes: 0,
            max_bytes,
            poisoned: false,
        }
    }

    pub fn into_inner(self) -> R {
        self.inner
    }
}

impl<R: AsyncRead + Unpin> AsyncRead for BoundedLineReader<R> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        if self.poisoned {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "frame exceeded maximum size limit of {} bytes",
                    self.max_bytes
                ),
            )));
        }

        let max_bytes = self.max_bytes;
        let n = match Pin::new(&mut self.inner).poll_read(cx, buf) {
            Poll::Ready(Ok(n)) => n,
            other => return other,
        };

        if n == 0 {
            return Poll::Ready(Ok(0));
        }

        for &byte in &buf[..n] {
            if byte == b'\n' {
                self.current_line_bytes = 0;
            } else {
                self.current_line_bytes += 1;
                if self.current_line_bytes > max_bytes {
                    self.poisoned = true;
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("frame exceeded maximum size limit of {} bytes", max_bytes),
                    )));
                }
            }
        }

        Poll::Ready(Ok(n))
    }
}

/// One line from a bounded line stream.
#[derive(Debug, PartialEq, Eq)]
pub enum Line {
    Text(String),
    /// The line exceeded the maximum byte cap; it was consumed to its newline and dropped.
    TooLong,
}

/// Read one line without its trailing newline from an [`AsyncBufRead`].
/// Bytes that are not valid UTF-8 become U+FFFD (lossy), and lines exceeding `max` bytes
/// are safely discarded without unbounded memory allocation.
pub async fn next_bounded_line<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    max: usize,
) -> io::Result<Option<Line>> {
    let mut line = Vec::new();
    let mut too_long = false;
    let mut any = false;

    loop {
        let chunk = reader.fill_buf().await?;
        if chunk.is_empty() {
            return Ok(any.then(|| finish_line(line, too_long)));
        }
        any = true;
        let newline = chunk.iter().position(|b| *b == b'\n');
        let (body, used) = match newline {
            Some(i) => (&chunk[..i], i + 1),
            None => (chunk, chunk.len()),
        };

        if !too_long {
            if line.len() + body.len() > max {
                too_long = true;
                line = Vec::new(); // Drop memory immediately
            } else {
                line.extend_from_slice(body);
            }
        }

        reader.consume_unpin(used);
        if newline.is_some() {
            return Ok(Some(finish_line(line, too_long)));
        }
    }
}

fn finish_line(line: Vec<u8>, too_long: bool) -> Line {
    if too_long {
        Line::TooLong
    } else {
        Line::Text(String::from_utf8_lossy(&line).into_owned())
    }
}

/// Create a stream of lines from an [`AsyncRead`] source, discarding oversized lines (> `max_line`).
pub fn bounded_incoming_lines<R: AsyncRead + Unpin + Send + 'static>(
    reader: R,
    max_line: usize,
) -> impl futures::Stream<Item = io::Result<String>> + Send + 'static {
    bounded_incoming_lines_with_eof(reader, max_line, None)
}

/// Like [`bounded_incoming_lines`], signaling `on_eof` once when the reader reaches EOF (`None`) or
/// hits an I/O error (`Some(description)`).
pub fn bounded_incoming_lines_with_eof<R: AsyncRead + Unpin + Send + 'static>(
    reader: R,
    max_line: usize,
    on_eof: Option<tokio::sync::oneshot::Sender<Option<String>>>,
) -> impl futures::Stream<Item = io::Result<String>> + Send + 'static {
    futures::stream::unfold(
        (futures::io::BufReader::new(reader), max_line, on_eof),
        move |(mut reader, max, mut on_eof)| async move {
            loop {
                match next_bounded_line(&mut reader, max).await {
                    Ok(Some(Line::Text(line))) => {
                        return Some((Ok(line), (reader, max, on_eof)));
                    }
                    Ok(Some(Line::TooLong)) => {
                        // Drop oversized line and continue reading
                        continue;
                    }
                    Ok(None) => {
                        if let Some(tx) = on_eof.take() {
                            let _ = tx.send(None);
                        }
                        return None;
                    }
                    Err(e) => {
                        if let Some(tx) = on_eof.take() {
                            let _ = tx.send(Some(e.to_string()));
                        }
                        return Some((Err(e), (reader, max, on_eof)));
                    }
                }
            }
        },
    )
}

/// Create a sink that formats strings with trailing newlines to an [`AsyncWrite`].
pub fn outgoing_lines_sink<W: AsyncWrite + Unpin + Send + 'static>(
    writer: W,
) -> impl futures::Sink<String, Error = io::Error> + Send + 'static {
    futures::sink::unfold(writer, async move |mut w, line: String| {
        let mut bytes = line.into_bytes();
        bytes.push(b'\n');
        w.write_all(&bytes).await?;
        w.flush().await?;
        Ok::<_, io::Error>(w)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::io::AsyncReadExt;

    #[tokio::test]
    async fn bounded_reader_allows_short_lines() {
        let data = b"line 1\nline 2\nline 3\n";
        let mut reader = BoundedLineReader::with_max_bytes(&data[..], 10);
        let mut out = String::new();
        reader.read_to_string(&mut out).await.unwrap();
        assert_eq!(out, "line 1\nline 2\nline 3\n");
    }

    #[tokio::test]
    async fn bounded_reader_rejects_oversized_line() {
        let data = b"this line is definitely too long\n";
        let mut reader = BoundedLineReader::with_max_bytes(&data[..], 10);
        let mut out = String::new();
        let err = reader.read_to_string(&mut out).await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[tokio::test]
    async fn next_bounded_line_skips_oversized_lines_without_oom() {
        let long_line = "x".repeat(100);
        let input = format!("{long_line}\nshort line\n");
        let mut reader = futures::io::Cursor::new(input.into_bytes());

        let line1 = next_bounded_line(&mut reader, 20).await.unwrap();
        assert_eq!(line1, Some(Line::TooLong));

        let line2 = next_bounded_line(&mut reader, 20).await.unwrap();
        assert_eq!(line2, Some(Line::Text("short line".to_string())));

        let line3 = next_bounded_line(&mut reader, 20).await.unwrap();
        assert_eq!(line3, None);
    }
}
